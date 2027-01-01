; NSIS installer hooks: stop every RipCut process before files are copied so
; a running app or hook daemon can never hold an .exe open and trigger the
; Abort/Retry/Ignore "error opening file for writing" dialog during an
; update. Wired in via bundle.windows.nsis.installerHooks.
!macro NSIS_HOOK_PREINSTALL
  ; /T includes child processes; nsExec runs window-less and ignores a
  ; not-found failure, which is the normal case on a clean machine.
  nsExec::ExecToLog 'taskkill /F /T /IM hookdaemon.exe'
  nsExec::ExecToLog 'taskkill /F /T /IM RipCut.exe'
  ; Give Windows a beat to release the file handles.
  Sleep 500

  ; Desktop-icon preference, stored as "DesktopIcon" ("0" or "1") under the
  ; uninstall key. Set a fresh value at the next update with the desired
  ; state; updates are silent, so the stored value is the only knob.
  StrCpy $R9 ""
  ReadRegStr $R9 SHCTX "${UNINSTKEY}" "DesktopIcon"
  ${If} $UpdateMode = 1
  ${OrIf} $NoShortcutMode = 1
    ${If} $R9 != "1"
      ; Upstream skips shortcut creation in update mode, except when it
      ; detects a WiX/MSI migration — veto that too.
      StrCpy $NoShortcutMode 1
    ${EndIf}
  ${EndIf}
!macroend

!macro NSIS_HOOK_POSTINSTALL
  StrCpy $R9 ""
  ReadRegStr $R9 SHCTX "${UNINSTKEY}" "DesktopIcon"
  ${If} $UpdateMode = 1
    ${If} $R9 == "1"
      ; Honor a "keep the icon" choice: upstream's update-mode path skips
      ; creation, so a deleted icon only comes back through us.
      ${IfNot} ${FileExists} "$DESKTOP\${PRODUCTNAME}.lnk"
        CreateShortcut "$DESKTOP\${PRODUCTNAME}.lnk" "$INSTDIR\${MAINBINARYNAME}.exe"
        !insertmacro SetLnkAppUserModelId "$DESKTOP\${PRODUCTNAME}.lnk"
      ${EndIf}
    ${Else}
      ; No recorded choice on an update removes the icon once and records
      ; "0", so the machine settles without a prompt on any update path.
      !insertmacro IsShortcutTarget "$DESKTOP\${PRODUCTNAME}.lnk" "$INSTDIR\${MAINBINARYNAME}.exe"
      Pop $R8
      ${If} $R8 = 1
        !insertmacro UnpinShortcut "$DESKTOP\${PRODUCTNAME}.lnk"
        Delete "$DESKTOP\${PRODUCTNAME}.lnk"
      ${EndIf}
      ${If} $R9 == ""
        WriteRegStr SHCTX "${UNINSTKEY}" "DesktopIcon" "0"
      ${EndIf}
    ${EndIf}
  ${EndIf}
!macroend
