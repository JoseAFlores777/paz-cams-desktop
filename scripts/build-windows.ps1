# Compila El Calvario Studio para Windows de punta a punta: go2rtc, el modelo, el
# detector y los instaladores. Lo mismo corre en GitHub Actions
# (.github/workflows/windows.yml).
#
# Requisitos y pasos: README, sección "Compilar en Windows".
#
# Uso, desde PowerShell en la carpeta del proyecto:
#   powershell -ExecutionPolicy Bypass -File scripts\build-windows.ps1
#
# Instaladores al terminar: src-tauri\target\release\bundle\nsis\*.exe (el de
# siempre: Siguiente, Siguiente) y bundle\msi\*.msi (para instalar en varias
# computadoras a la vez).
param(
  [string]$Python = "python",
  [string]$TorchIndexUrl = "",
  [string]$Bundles = "nsis,msi",
  # El instalador con GPU (tarjetas NVIDIA): ver sidecar\tracker\build.ps1.
  [switch]$Gpu
)

$ErrorActionPreference = "Stop"
$Root = Split-Path -Parent $PSScriptRoot
Set-Location $Root

function Assert-Command([string]$Name, [string]$Hint) {
  $cmd = Get-Command $Name -ErrorAction SilentlyContinue
  # Sin Python instalado, Windows trae un "python.exe" que solo abre la
  # Microsoft Store.
  if (-not $cmd -or $cmd.Source -like "*\WindowsApps\*") {
    throw "Falta $Name. $Hint"
  }
}

function Invoke-Checked([scriptblock]$Block, [string]$What) {
  # Un .ps1 que termina sin "exit" no toca el código: se parte de 0.
  $global:LASTEXITCODE = 0
  & $Block
  if ($LASTEXITCODE -ne 0) { throw "Falló: $What (código $LASTEXITCODE)" }
}

Assert-Command "node" "Instale Node.js 20 o más nuevo: https://nodejs.org"
Assert-Command "cargo" "Instale Rust desde https://rustup.rs y acepte las herramientas de compilación de Visual Studio."
Assert-Command $Python "Instale Python 3.12 desde https://www.python.org/downloads/ y marque 'Add python.exe to PATH'."

Write-Host "==> go2rtc y el modelo"
Invoke-Checked { & (Join-Path $PSScriptRoot "fetch-go2rtc.ps1") } "fetch-go2rtc.ps1"
Invoke-Checked { & (Join-Path $PSScriptRoot "fetch-model.ps1") } "fetch-model.ps1"

Write-Host "==> Detector"
& (Join-Path $Root "src-tauri\sidecar\tracker\build.ps1") -Python $Python -TorchIndexUrl $TorchIndexUrl -Gpu:$Gpu
if (-not $?) { throw "Falló el detector" }

# La app con GPU se actualiza con latest-gpu.json (update.rs): así sigue en
# la versión con GPU.
if ($Gpu) { $env:EL_CALVARIO_UPDATE_MANIFEST = "latest-gpu.json" } else { Remove-Item Env:EL_CALVARIO_UPDATE_MANIFEST -ErrorAction SilentlyContinue }

# El instalador con GPU usa otra plantilla (installer\installer-gpu.nsi):
# pesa más de 2 GB sin comprimir.
$GpuConfig = @()
if ($Gpu) { $GpuConfig = @("--config", (Join-Path $Root "src-tauri\tauri.gpu.conf.json")) }

Write-Host "==> Interfaz y app"
Invoke-Checked { npm ci } "npm ci"
# Con la clave privada de firma, además el instalador firmado para que la app
# se actualice sola (`.exe.sig` al lado del `.exe`; ver README,
# «Actualizaciones»). Sin ella, el instalador de siempre.
if ($env:TAURI_SIGNING_PRIVATE_KEY) {
  Write-Host "    (firmando el instalador para las actualizaciones)"
  # Tauri revisa la firma contra `plugins.updater.pubkey`, que en
  # tauri.conf.json queda vacía: sin ponerla aquí falla con "Missing comment in
  # public key" después de armar el instalador.
  if (-not $env:EL_CALVARIO_UPDATER_PUBKEY) {
    throw "Está la clave privada de firma pero falta EL_CALVARIO_UPDATER_PUBKEY (el contenido de el-calvario-studio.key.pub)."
  }
  $UpdaterConfig = Join-Path $env:TEMP "el-calvario-updater.json"
  @{
    bundle  = @{ createUpdaterArtifacts = $true }
    plugins = @{ updater = @{ pubkey = $env:EL_CALVARIO_UPDATER_PUBKEY.Trim() } }
  } | ConvertTo-Json -Depth 4 | Set-Content -Encoding ascii $UpdaterConfig
  Invoke-Checked { npx tauri build --bundles $Bundles --config $UpdaterConfig @GpuConfig } "tauri build"
} else {
  Invoke-Checked { npx tauri build --bundles $Bundles @GpuConfig } "tauri build"
}

Write-Host ""
Write-Host "Listo. Instaladores en src-tauri\target\release\bundle\"
