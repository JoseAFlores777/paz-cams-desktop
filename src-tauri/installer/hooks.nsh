; Ganchos del instalador NSIS de El Calvario Studio (tauri.conf.json,
; bundle.windows.nsis.installerHooks).
;
; Antes de copiar los archivos, y antes de desinstalar, liberar.ps1 cierra lo
; que use la carpeta de la app y aparta lo que siga en uso: así el instalador
; no se detiene con "Error abriendo archivo para escritura" y nadie tiene que
; cerrar procesos a mano (José, 2026-12-13). Corre antes de que Tauri revise
; si la app está abierta, así que tampoco pregunta por ella.

; La carpeta de este archivo, para encontrar liberar.ps1 al compilar.
!define EL_CALVARIO_HOOKS_DIR "${__FILEDIR__}"

!macro EL_CALVARIO_FREE_INSTDIR
  DetailPrint "Cerrando El Calvario Studio y liberando sus archivos..."
  Push $0
  Push $1
  InitPluginsDir
  File "/oname=$PLUGINSDIR\liberar.ps1" "${EL_CALVARIO_HOOKS_DIR}\liberar.ps1"
  ; El instalador es de 32 bits: el PowerShell de 32 bits no ve qué DLL tienen
  ; cargadas los procesos de 64 bits (la app, el detector). Se usa el de 64.
  StrCpy $1 "$WINDIR\System32\WindowsPowerShell\v1.0\powershell.exe"
  ${If} ${FileExists} "$WINDIR\Sysnative\WindowsPowerShell\v1.0\powershell.exe"
    StrCpy $1 "$WINDIR\Sysnative\WindowsPowerShell\v1.0\powershell.exe"
  ${EndIf}
  nsExec::ExecToLog `"$1" -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$PLUGINSDIR\liberar.ps1" -Dir "$INSTDIR"`
  Pop $0
  Pop $1
  Pop $0
!macroend

!macro NSIS_HOOK_PREINSTALL
  !insertmacro EL_CALVARIO_FREE_INSTDIR
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  !insertmacro EL_CALVARIO_FREE_INSTDIR
!macroend
