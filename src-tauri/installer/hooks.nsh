; Ganchos del instalador NSIS de El Calvario Studio (tauri.conf.json,
; bundle.windows.nsis.installerHooks).

; Antes de copiar los archivos: cierra el detector (tracker.exe) y go2rtc.exe
; que corran desde la carpeta de la app, y cualquier otro proceso que tenga
; abierta una DLL de la carpeta del detector (la app misma ya la cierra Tauri). Si quedó abierto, por
; ejemplo porque la versión anterior se cerró de golpe sin cerrarlos, Windows
; no deja reemplazar sus archivos y el instalador se detenía con "Error
; abriendo archivo para escritura: ...\detector\_internal\MSVCP140_ATOMIC_WAIT.dll"
; (José, 2026-12-13, al pasar a la 0.3.1). Solo procesos de esta carpeta:
; otro programa que se llame igual no se toca, y el desinstalador, que a veces
; corre desde esta carpeta pero no carga nada del detector, tampoco.
!macro EL_CALVARIO_CLOSE_RUNNING
  DetailPrint "Cerrando el detector y el video de la versión anterior..."
  Push $0
  nsExec::Exec `powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -Command "$$d = '$INSTDIR\'; Get-Process | Where-Object { ($$_.ProcessName -in 'tracker','go2rtc' -and $$_.Path -and $$_.Path.StartsWith($$d, [System.StringComparison]::OrdinalIgnoreCase)) -or ($$_.Modules | Where-Object { $$_.FileName -and $$_.FileName.StartsWith($$d + 'detector\', [System.StringComparison]::OrdinalIgnoreCase) }) } | Stop-Process -Force -ErrorAction SilentlyContinue"`
  Pop $0
  Pop $0
  ; Windows tarda un momento en soltar los archivos de un proceso cerrado.
  Sleep 1500
!macroend

!macro NSIS_HOOK_PREINSTALL
  !insertmacro EL_CALVARIO_CLOSE_RUNNING
!macroend

; Al desinstalar, lo mismo: si no, quedan archivos sin borrar.
!macro NSIS_HOOK_PREUNINSTALL
  !insertmacro EL_CALVARIO_CLOSE_RUNNING
!macroend
