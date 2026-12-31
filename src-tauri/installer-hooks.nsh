; Extra steps for the SPECTRE installer and uninstaller.

; The watcher runs in the background from sign-in. It has to stop before its
; file can be replaced by an update.
!macro NSIS_HOOK_PREINSTALL
  nsExec::Exec 'taskkill /F /IM spectre-watcher.exe'
!macroend

; Uninstalling leaves nothing running and nothing set to start at sign-in:
; the watcher, the knowledge-base tool, SPECTRE's own copy of Ollama (never
; one the user installed themselves) and the sign-in entry all go.
!macro NSIS_HOOK_PREUNINSTALL
  nsExec::Exec 'taskkill /F /IM spectre-watcher.exe'
  nsExec::Exec 'taskkill /F /IM spectre-kb.exe'
  nsExec::Exec `powershell -NoProfile -NonInteractive -WindowStyle Hidden -Command "Get-Process ollama* -ErrorAction SilentlyContinue | Where-Object { $$_.Path -like '$APPDATA\spectre\*' } | Stop-Process -Force"`
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "SPECTRE Watcher"
!macroend
