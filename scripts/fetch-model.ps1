# PowerShell version de fetch-model.sh para Windows
# Ejecutar: .\scripts\fetch-model.ps1

$ErrorActionPreference = "Stop"
$Url = "https://github.com/ultralytics/assets/releases/download/v8.3.0/yolov8n.pt"
$Sha256 = "f59b3d833e2ff32e194b5bb8e08d211dc7c5bdf144b90d2c8412c47ccfc83b36"

$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$SidecarDir = Join-Path $ScriptDir "..\src-tauri\sidecar"
New-Item -ItemType Directory -Force -Path $SidecarDir | Out-Null
$TargetFile = Join-Path $SidecarDir "yolov8n.pt"

if ((Test-Path $TargetFile) -and ((Get-FileHash $TargetFile -Algorithm SHA256).Hash -eq $Sha256)) {
  Write-Host "✓ El modelo ya existe en $TargetFile"
  exit 0
}

Write-Host "Descargando el modelo YOLOv8n (~6 MB)..."
$Tmp = Join-Path ([System.IO.Path]::GetTempPath()) "yolov8n-$([System.Guid]::NewGuid()).pt"
try {
  Invoke-WebRequest -Uri $Url -OutFile $Tmp -UseBasicParsing
  $Got = (Get-FileHash $Tmp -Algorithm SHA256).Hash
  if ($Got -ne $Sha256) {
    Write-Error "El archivo descargado no coincide con el esperado (recibido: $Got)"
    exit 1
  }
  Move-Item -Force $Tmp $TargetFile
} finally {
  if (Test-Path $Tmp) { Remove-Item -Force $Tmp }
}

Write-Host "✓ Modelo descargado en $TargetFile"
