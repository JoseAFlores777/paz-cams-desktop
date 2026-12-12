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
# GPU: el torch de PyPI para Windows solo usa el procesador. Con una tarjeta
# NVIDIA se puede pedir el de CUDA, con el índice de PyTorch que corresponda
# a la versión fijada en requirements.txt, por ejemplo:
#   .\build.ps1 -TorchIndexUrl https://download.pytorch.org/whl/cu128
param(
  [string]$Python = "python",
  [string]$TorchIndexUrl = ""
)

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
  if ($TorchIndexUrl) {
    # torch y torchvision de CUDA primero; el resto ya los encuentra instalados.
    Invoke-Checked $Py @("-m", "pip", "install", (Get-Pin "torch"), (Get-Pin "torchvision"),
      "--index-url", $TorchIndexUrl)
  }
  Invoke-Checked $Py @("-m", "pip", "install", "-r", "requirements.txt")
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
