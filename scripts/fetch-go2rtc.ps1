# PowerShell version del fetch para Windows
# Ejecutar: .\scripts\fetch-go2rtc.ps1

$ErrorActionPreference = "Stop"
$Version = "1.9.4"
$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$SidecarDir = Join-Path $ScriptDir "..\src-tauri\sidecar"
New-Item -ItemType Directory -Force -Path $SidecarDir | Out-Null

$TargetTriple = (rustc -Vv | Select-String "host:").ToString().Replace("host: ", "").Trim()
if (-not $TargetTriple) {
  Write-Error "Rust no instalado"
  exit 1
}

$ReleaseName = switch -Wildcard ($TargetTriple) {
  "x86_64-pc-windows-*"   { "go2rtc_win64.zip" }
  "aarch64-pc-windows-*"  { "go2rtc_win_arm64.zip" }
  default { Write-Error "Target no soportado: $TargetTriple"; exit 1 }
}

$Url = "https://github.com/AlexxIT/go2rtc/releases/download/v$Version/$ReleaseName"
$TargetFile = Join-Path $SidecarDir "go2rtc-$TargetTriple.exe"

if (Test-Path $TargetFile) {
  Write-Host "✓ go2rtc ya existe en $TargetFile"
  exit 0
}

Write-Host "Descargando go2rtc v$Version para $TargetTriple..."
$Tmp = New-TemporaryFile
$ZipPath = "$Tmp.zip"
Invoke-WebRequest -Uri $Url -OutFile $ZipPath

$ExtractDir = "$Tmp.extract"
New-Item -ItemType Directory -Force -Path $ExtractDir | Out-Null
Expand-Archive -Path $ZipPath -DestinationPath $ExtractDir -Force
Move-Item -Path (Join-Path $ExtractDir "go2rtc.exe") -Destination $TargetFile -Force

Remove-Item $ZipPath, $Tmp, $ExtractDir -Recurse -Force -ErrorAction SilentlyContinue
Write-Host "✓ go2rtc descargado en $TargetFile"
