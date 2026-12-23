// NSIS installer hooks: stop every RipCut process before files are copied so
// a running app or hook daemon can never hold an .exe open and trigger the
// Abort/Retry/Ignore "error opening file for writing" dialog during an
// update. Wired in via bundle.windows.nsis.installerHooks.
!macro NSIS_HOOK_PREINSTALL
  ; /T includes child processes; nsExec runs window-less and ignores a
  ; not-found failure, which is the normal case on a clean machine.
  nsExec::ExecToLog 'taskkill /F /T /IM hookdaemon.exe'
  nsExec::ExecToLog 'taskkill /F /T /IM RipCut.exe'
  ; Give Windows a beat to release the file handles.
  Sleep 500
!macroend
