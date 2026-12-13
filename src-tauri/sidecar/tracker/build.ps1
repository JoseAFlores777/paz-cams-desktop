# Empaqueta el detector para Windows con PyInstaller, en carpeta (--onedir).
# Es la versión de build.sh para Windows: el porqué de cada paso está allá.
#
# Uso, desde PowerShell (en cualquier carpeta):
#   .\src-tauri\sidecar\tracker\build.ps1
#   .\src-tauri\sidecar\tracker\build.ps1 -Python "C:\Python312\python.exe"
#
# Salida: ..\tracker-dist\ con tracker.exe y su carpeta _internal. Tauri la
# copia como recurso "detector" (bundle.resources en tauri.conf.json).
#
# GPU: el torch de PyPI para Windows solo usa el procesador. Con -Gpu se
# empaqueta el torch con CUDA de abajo (instalador aparte, "-gpu"): si no hay
# tarjeta NVIDIA que sirva, el detector sigue con el procesador.
#   .\build.ps1 -Gpu
# Con -TorchIndexUrl se pide otro índice de PyTorch para la versión fijada en
# requirements.txt, por ejemplo:
#   .\build.ps1 -TorchIndexUrl https://download.pytorch.org/whl/cu128
param(
  [string]$Python = "python",
  [string]$TorchIndexUrl = "",
  [switch]$Gpu
)

# El torch con CUDA del instalador con GPU. CUDA 12.6 porque es el último que
# trae código para las tarjetas Pascal (sm_61), como la GTX 1050 de la PC de
# José: los de CUDA 12.8 en adelante ya no. Y torch 2.14.1 porque es el más
# nuevo que PyTorch publica con CUDA 12.6 (el 2.15.0 de requirements.txt no
# está). Driver de NVIDIA: 528 o más nuevo.
$GpuIndex = "https://download.pytorch.org/whl/cu126"
$GpuTorch = "torch==2.14.1"
$GpuTorchvision = "torchvision==0.29.1"
$GpuArch = "sm_61"

$ErrorActionPreference = "Stop"

# Los programas de consola no detienen el script cuando fallan: hay que mirar
# el código de salida de cada uno.
function Invoke-Checked([string]$Exe, [string[]]$Arguments) {
  & $Exe @Arguments
  if ($LASTEXITCODE -ne 0) {
    throw "Falló: $Exe $($Arguments -join ' ') (código $LASTEXITCODE)"
  }
}

function Get-Pin([string]$Package) {
  $line = Select-String -Path requirements.txt -Pattern "^$([regex]::Escape($Package))==" |
    Select-Object -First 1
  if (-not $line) { throw "No encontré $Package fijado en requirements.txt" }
  return $line.Line.Trim()
}

# Trabaja en su carpeta y al terminar deja la consola donde estaba.
Push-Location $PSScriptRoot
try {
  Write-Host "==> Creando virtualenv limpio"
  if (Test-Path .venv) { Remove-Item -Recurse -Force .venv }
  Invoke-Checked $Python @("-m", "venv", ".venv")
  $Py = Join-Path $PSScriptRoot ".venv\Scripts\python.exe"

  Write-Host "==> Instalando dependencias"
  Invoke-Checked $Py @("-m", "pip", "install", "--upgrade", "pip")
  $Requirements = "requirements.txt"
  if ($Gpu) {
    # torch y torchvision de CUDA primero, y el resto sin los dos: si no, pip
    # cambiaría este torch por el 2.15.0 de PyPI, que solo usa el procesador.
    Invoke-Checked $Py @("-m", "pip", "install", $GpuTorch, $GpuTorchvision, "--index-url", $GpuIndex)
    $Requirements = Join-Path $env:TEMP "el-calvario-requirements-gpu.txt"
    Get-Content requirements.txt |
      Where-Object { $_ -notmatch '^(torch|torchvision)==' } |
      Set-Content -Encoding utf8 $Requirements
    $Arch = & $Py -c "import torch; print(torch.version.cuda, ' '.join(torch.cuda.get_arch_list()))"
    if ($LASTEXITCODE -ne 0) { throw "No pude importar torch con CUDA" }
    Write-Host "    torch con CUDA: $Arch"
    if ($Arch -notmatch "\b$GpuArch\b") { throw "Este torch no trae código para $GpuArch (GTX 1050): $Arch" }
  } elseif ($TorchIndexUrl) {
    # torch y torchvision de CUDA primero; el resto ya los encuentra instalados.
    Invoke-Checked $Py @("-m", "pip", "install", (Get-Pin "torch"), (Get-Pin "torchvision"),
      "--index-url", $TorchIndexUrl)
  }
  Invoke-Checked $Py @("-m", "pip", "install", "-r", $Requirements)
  # ultralytics instala además opencv-python, y los dos escriben en la misma
  # carpeta cv2: queda una mezcla. Se quita opencv-python y se reinstala el
  # headless fijado.
  Invoke-Checked $Py @("-m", "pip", "uninstall", "-y", "opencv-python")
  Invoke-Checked $Py @("-m", "pip", "install", "--force-reinstall", "--no-deps",
    (Get-Pin "opencv-python-headless"))
  Invoke-Checked $Py @("-m", "pip", "install", "pyinstaller")

  Write-Host "==> Empaquetando con PyInstaller"
  # Las bibliotecas nativas de torchvision (el operador nms que usa YOLO) se
  # cargan por ruta y el hook de PyInstaller no las recoge: van a mano.
  $TvDir = & $Py -c "import os, torchvision; print(os.path.dirname(torchvision.__file__))"
  if ($LASTEXITCODE -ne 0) { throw "No pude importar torchvision" }
  $Natives = Get-ChildItem -Path $TvDir.Trim() -File |
    Where-Object { $_.Extension -in @(".pyd", ".dll") }
  if (-not $Natives) { throw "No encontré las bibliotecas nativas de torchvision en $TvDir" }
  $AddBinary = foreach ($n in $Natives) { "--add-binary"; "$($n.FullName);torchvision" }

  Invoke-Checked $Py (@(
      "-m", "PyInstaller",
      "--onedir", "--noconfirm", "--clean",
      "--name", "tracker",
      "--collect-all", "ultralytics",
      "--collect-all", "cv2",
      "--collect-all", "cyndilib",
      "--hidden-import", "numpy",
      "--hidden-import", "lap"
    ) + $AddBinary + @("tracker.py"))

  $Dist = Join-Path $PSScriptRoot "..\tracker-dist"
  if (Test-Path $Dist) { Remove-Item -Recurse -Force $Dist }
  Move-Item -Path (Join-Path $PSScriptRoot "dist\tracker") -Destination $Dist

  if ($Gpu) {
    # Con todo torch+CUDA el instalador pasa de 2 GB, el máximo de NSIS. Se
    # quita lo que el detector no usa: cuDNN para convoluciones (tracker.py
    # lo apaga si falta; las convoluciones van por CUDA sin cuDNN), la
    # versión multi-GPU de cusolver y las .lib para compilar. Se dejan
    # cudnn64_9 (lo pide torch_cuda), cudnn_graph, cupti y nvperf: sin
    # alguno de ellos torch no carga.
    $Lib = Join-Path $Dist "_internal\torch\lib"
    $Quitar = @("cudnn_engines_precompiled64_9.dll", "cudnn_adv64_9.dll", "cudnn_ops64_9.dll",
                "cudnn_heuristic64_9.dll", "cudnn_cnn64_9.dll", "cusolverMg64_11.dll")
    foreach ($f in $Quitar) { Remove-Item -Force -ErrorAction SilentlyContinue (Join-Path $Lib $f) }
    Get-ChildItem $Lib -Filter *.lib | Remove-Item -Force
    $Archivos = Get-ChildItem $Dist -Recurse -File
    $Total = ($Archivos | Measure-Object Length -Sum).Sum
    Write-Host ("    detector con GPU: {0:N0} MB" -f ($Total / 1MB))
    $Archivos | Sort-Object Length -Descending | Select-Object -First 12 |
      ForEach-Object { Write-Host ("      {0,6:N0} MB  {1}" -f ($_.Length / 1MB), $_.Name) }
  }

  Write-Host "==> Probando el detector empaquetado"
  $Model = Join-Path $PSScriptRoot "..\yolov8n.pt"
  if (Test-Path $Model) {
    $Out = & (Join-Path $Dist "tracker.exe") --check --model $Model
    if ($LASTEXITCODE -ne 0) { throw "El detector empaquetado no pasó la prueba: $Out" }
    Write-Host $Out
    if ($Out -match '"ndi": false') {
      Write-Warning "El detector no carga NDI: la cámara fija solo podrá conectarse por RTSP."
    }
  } else {
    Write-Warning "No se probó el detector: falta el modelo (scripts\fetch-model.ps1)."
  }

  Write-Host "==> Listo: ..\tracker-dist\"
} finally {
  Pop-Location
}
