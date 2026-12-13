# Deja libre la carpeta de El Calvario Studio antes de instalar o desinstalar.
# Lo corre el instalador (hooks.nsh), también cuando la app se actualiza sola.
#
# Pedido de José (2026-12-13): que instalar nunca se detenga con "Error
# abriendo archivo para escritura: ...\detector\_internal\MSVCP140_ATOMIC_WAIT.dll"
# y que nadie tenga que cerrar procesos a mano. Para eso:
#   1. Cierra todo proceso que corra desde la carpeta o tenga cargado un
#      archivo de ella (la app, el detector, go2rtc, u otro que haya cargado
#      una DLL del detector), y espera a que terminen.
#   2. Si aun así un archivo sigue en uso (un proceso de otra sesión de
#      Windows, el antivirus revisándolo...), lo mueve a la carpeta _viejo:
#      Windows deja mover una DLL cargada aunque no deje sobrescribirla, y el
#      instalador copia la nueva en su lugar. _viejo se borra la próxima vez.
#   3. Borra la carpeta del detector, para que no queden archivos de otra
#      versión (por ejemplo, al pasar del instalador con GPU al normal).
# Reintenta unas veces y nunca termina con error: lo peor que puede pasar es
# que el instalador muestre el aviso de siempre.
param(
  [Parameter(Mandatory = $true)][string]$Dir,
  # Solo para las pruebas: no cierra procesos, para probar el paso 2.
  [switch]$NoKill
)

$ErrorActionPreference = "Continue"
$Ordinal = [StringComparison]::OrdinalIgnoreCase

function Say([string]$Text) { Write-Output "[liberar] $Text" }

try {
  $Dir = [IO.Path]::GetFullPath($Dir).TrimEnd("\") + "\"
} catch {
  Say "Carpeta inválida: $Dir"
  exit 0
}
if (-not (Test-Path -LiteralPath $Dir)) { exit 0 }
$Viejo = Join-Path $Dir "_viejo"
$Detector = Join-Path $Dir "detector"

# Restos de la vez anterior.
if (Test-Path -LiteralPath $Viejo) {
  Remove-Item -LiteralPath $Viejo -Recurse -Force -ErrorAction SilentlyContinue
}

# Este proceso y los que lo lanzaron (el instalador, o la app que se está
# actualizando: esa ya se cierra sola) no se tocan.
$Skip = @{}
$Cur = [int]$PID
for ($i = 0; $i -lt 10 -and $Cur -gt 0 -and -not $Skip.ContainsKey($Cur); $i++) {
  $Skip[$Cur] = $true
  $P = Get-CimInstance Win32_Process -Filter "ProcessId=$Cur" -ErrorAction SilentlyContinue
  if (-not $P) { break }
  $Cur = [int]$P.ParentProcessId
}

function Get-Users {
  $Paths = @{}
  foreach ($P in (Get-CimInstance Win32_Process -ErrorAction SilentlyContinue)) {
    if ($P.ExecutablePath) { $Paths[[int]$P.ProcessId] = $P.ExecutablePath }
  }
  foreach ($Proc in (Get-Process -ErrorAction SilentlyContinue)) {
    if ($Skip.ContainsKey($Proc.Id)) { continue }
    $Exe = $Paths[$Proc.Id]
    if ($Exe -and $Exe.StartsWith($Dir, $Ordinal)) { $Proc; continue }
    try {
      foreach ($M in $Proc.Modules) {
        if ($M.FileName -and $M.FileName.StartsWith($Dir, $Ordinal)) { $Proc; break }
      }
    } catch {}
  }
}

function Stop-Users {
  $Users = @(Get-Users)
  foreach ($U in $Users) {
    Say "Cerrando $($U.ProcessName) ($($U.Id))"
    try { Stop-Process -Id $U.Id -Force -ErrorAction Stop }
    catch { & taskkill.exe /PID $U.Id /T /F 2>&1 | Out-Null }
  }
  foreach ($U in $Users) {
    try { Wait-Process -Id $U.Id -Timeout 10 -ErrorAction SilentlyContinue } catch {}
  }
}

function Test-Busy([IO.FileInfo]$File) {
  try {
    if ($File.IsReadOnly) { $File.IsReadOnly = $false }
    $S = [IO.File]::Open($File.FullName, "Open", "ReadWrite", "None")
    $S.Close()
    return $false
  } catch {
    return $true
  }
}

function Move-Busy {
  $Left = 0
  $Stamp = [DateTime]::Now.ToString("yyyyMMddHHmmss")
  $Files = Get-ChildItem -LiteralPath $Dir -Recurse -File -Force -ErrorAction SilentlyContinue
  foreach ($F in $Files) {
    if ($F.FullName.StartsWith($Viejo + "\", $Ordinal)) { continue }
    if (-not (Test-Busy $F)) { continue }
    $Rel = $F.FullName.Substring($Dir.Length)
    $Dest = Join-Path (Join-Path $Viejo $Stamp) $Rel
    try {
      New-Item -ItemType Directory -Force -Path (Split-Path -Parent $Dest) | Out-Null
      [IO.File]::Move($F.FullName, $Dest)
      Say "En uso, lo aparté: $Rel"
    } catch {
      Say "En uso y no se pudo apartar: $Rel"
      $Left++
    }
  }
  return $Left
}

for ($Round = 1; $Round -le 5; $Round++) {
  if (-not $NoKill) { Stop-Users }
  $Left = Move-Busy
  if ($Left -eq 0) { break }
  Start-Sleep -Seconds 2
}

if (Test-Path -LiteralPath $Detector) {
  Remove-Item -LiteralPath $Detector -Recurse -Force -ErrorAction SilentlyContinue
  if (Test-Path -LiteralPath $Detector) { Say "Quedaron archivos en detector" }
}
exit 0
