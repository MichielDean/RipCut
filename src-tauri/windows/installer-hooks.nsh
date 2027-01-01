; NSIS installer hooks: stop every RipCut process before files are copied so
; a running app or hook daemon can never hold an .exe open and trigger the
; Abort/Retry/Ignore "error opening file for writing" dialog during an
; update. Wired in via bundle.windows.nsis.installerHooks.
;
; Desktop-icon preference: "DesktopIcon" ("0" or "1") under the uninstall
; key. Updates are silent, so the stored value is the only knob:
;   - fresh interactive installs record the finish-page checkbox state
;   - passive/silent installs record the shortcut they created
;   - updates honor the stored value; an unrecorded value settles to "0"
;     (removed once, recorded, so no prompt and no churn). To opt in
;     without reinstalling, write 1 to the value; the next update
;     re-creates a missing, correctly-targeted icon.
Var DesktopIconPref

; Read the preference into $DesktopIconPref. ReadRegStr leaves the target
; untouched on a missing value, so clear it first.
!macro ReadDesktopIconPref
  StrCpy $DesktopIconPref ""
  ReadRegStr $DesktopIconPref SHCTX "${UNINSTKEY}" "DesktopIcon"
!macroend

!macro NSIS_HOOK_PREINSTALL
  ; /T includes child processes; nsExec runs window-less and ignores a
  ; not-found failure, which is the normal case on a clean machine.
  nsExec::ExecToLog 'taskkill /F /T /IM hookdaemon.exe'
  nsExec::ExecToLog 'taskkill /F /T /IM RipCut.exe'
  ; Give Windows a beat to release the file handles.
  Sleep 500

  ; Veto shortcut creation on updates unless the user opted in. Upstream
  ; already skips creation in update mode; this also covers the section's
  ; passive/silent path. Caveat: the WiX-migration branch bypasses both
  ; flags, so it stays unvetoable — POSTINSTALL cleans it up instead.
  !insertmacro ReadDesktopIconPref
  ${If} $UpdateMode = 1
    ${If} $DesktopIconPref != "1"
      StrCpy $NoShortcutMode 1
    ${EndIf}
  ${EndIf}
!macroend

!macro NSIS_HOOK_POSTINSTALL
  !insertmacro ReadDesktopIconPref
  ${If} $UpdateMode = 1
    ${If} $DesktopIconPref == "1"
    ${AndIf} $NoShortcutMode <> 1
      ; Keep the icon: migrate an old-target one, or create when deleted
      ; by an install path (not by the user — honor "1" means recreate).
      ${If} ${FileExists} "$DESKTOP\${PRODUCTNAME}.lnk"
        !insertmacro SetShortcutTarget "$DESKTOP\${PRODUCTNAME}.lnk" "$INSTDIR\${MAINBINARYNAME}.exe"
      ${Else}
        CreateShortcut "$DESKTOP\${PRODUCTNAME}.lnk" "$INSTDIR\${MAINBINARYNAME}.exe"
        !insertmacro SetLnkAppUserModelId "$DESKTOP\${PRODUCTNAME}.lnk"
      ${EndIf}
    ${Else}
      ; Not opted in: any desktop icon this installer family left behind
      ; (stale targets and the unvetoable WiX-migration path included)
      ; goes away.
      ${If} ${FileExists} "$DESKTOP\${PRODUCTNAME}.lnk"
        !insertmacro UnpinShortcut "$DESKTOP\${PRODUCTNAME}.lnk"
        Delete "$DESKTOP\${PRODUCTNAME}.lnk"
      ${EndIf}
      ${If} $DesktopIconPref == ""
        WriteRegStr SHCTX "${UNINSTKEY}" "DesktopIcon" "0"
      ${EndIf}
    ${EndIf}
  ${Else}
    ${If} ${FileExists} "$DESKTOP\${PRODUCTNAME}.lnk"
      ; Fresh install whose section path created the icon (passive/silent,
      ; or a manual reinstall beside an existing one): record the outcome
      ; so future silent updates honor it. Interactive installs record at
      ; the finish page instead, because that runs after this hook.
      ${If} $DesktopIconPref == ""
        WriteRegStr SHCTX "${UNINSTKEY}" "DesktopIcon" "1"
      ${EndIf}
    ${EndIf}
  ${EndIf}
!macroend

; The finish-page checkbox is the only user-facing choice surface for
; interactive installs. Upstream fires MUI_FINISHPAGE_SHOWREADME_FUNCTION
; only when the checkbox is checked, so this records "1" on check; an
; unchecked install writes nothing and settles to "0" at the first update.
!macro NSIS_HOOK_PREFINISHPAGE
  !undef MUI_FINISHPAGE_SHOWREADME_FUNCTION
  !define MUI_FINISHPAGE_SHOWREADME_FUNCTION PersistDesktopIconChoice
!macroend

Function PersistDesktopIconChoice
  Call CreateOrUpdateDesktopShortcut
  WriteRegStr SHCTX "${UNINSTKEY}" "DesktopIcon" "1"
FunctionEnd
