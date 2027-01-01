; Extra steps for the SPECTRE installer and uninstaller.

!define SPECTRE_RUN_KEY "Software\Microsoft\Windows\CurrentVersion\Run"
!define SPECTRE_RUN_VALUE "SPECTRE Watcher"

; The watcher runs in the background from sign-in. It has to stop before its
; file can be replaced by an update.
!macro NSIS_HOOK_PREINSTALL
  nsExec::Exec 'taskkill /F /IM spectre-watcher.exe'
!macroend

; An update stopped the watcher above. When SPECTRE is set to start with the
; game, point the sign-in entry at this install and start the watcher again,
; so the player does not have to sign out first. The program does the same
; repair from the saved setting each time it starts.
!macro NSIS_HOOK_POSTINSTALL
  Push $0
  ReadRegStr $0 HKCU "${SPECTRE_RUN_KEY}" "${SPECTRE_RUN_VALUE}"
  ${If} $0 != ""
  ${AndIf} ${FileExists} "$INSTDIR\spectre-watcher.exe"
    WriteRegStr HKCU "${SPECTRE_RUN_KEY}" "${SPECTRE_RUN_VALUE}" '"$INSTDIR\spectre-watcher.exe"'
    Exec '"$INSTDIR\spectre-watcher.exe"'
  ${EndIf}
  Pop $0
!macroend

; Uninstalling leaves nothing running and nothing set to start at sign-in:
; the watcher, the knowledge-base tool, SPECTRE's own copy of Ollama (never
; one the user installed themselves) and the sign-in entry all go.
;
; The data folder is read by PowerShell from its own environment. Pasting
; $APPDATA into the command breaks it for a user name with an apostrophe,
; and -like would misread one with square brackets.
!macro NSIS_HOOK_PREUNINSTALL
  nsExec::Exec 'taskkill /F /IM spectre-watcher.exe'
  nsExec::Exec 'taskkill /F /IM spectre-kb.exe'
  nsExec::Exec `powershell -NoProfile -NonInteractive -WindowStyle Hidden -Command "$$root = Join-Path $$env:APPDATA 'spectre\'; Get-Process ollama* -ErrorAction SilentlyContinue | Where-Object { $$_.Path -and $$_.Path.StartsWith($$root, [StringComparison]::OrdinalIgnoreCase) } | Stop-Process -Force"`
  ; An update runs the old version's uninstaller first. That is not the
  ; player turning "start with the game" off, so the entry stays.
  ${If} $UpdateMode <> 1
    DeleteRegValue HKCU "${SPECTRE_RUN_KEY}" "${SPECTRE_RUN_VALUE}"
  ${EndIf}
!macroend
