; Tauri's installer closes a running DJ.exe. The host is a program of its own,
; and Windows does not replace or delete a program that runs. The window goes
; first, because it stops its host. What is left is a host whose window
; crashed.

!macro CLOSE_DJ
  !insertmacro CheckIfAppIsRunning "$INSTDIR\${MAINBINARYNAME}.exe" "${PRODUCTNAME}"
  !insertmacro CheckIfAppIsRunning "$INSTDIR\dj-host.exe" "${PRODUCTNAME}"
!macroend

!macro NSIS_HOOK_PREINSTALL
  !insertmacro CLOSE_DJ
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  !insertmacro CLOSE_DJ
!macroend
