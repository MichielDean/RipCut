// Names crossing the Tauri IPC boundary, one definition per name: every
// invoke/listen call resolves its identifier here, so a rename is one edit
// and a typo is caught before the runtime string mismatch fails silently.
// Command names must match the #[tauri::command] functions registered in
// lib.rs; event names must match the strings the backend emits (currently
// the one in src-tauri/src/events.rs).

export const commands = {
  getView: "get_view",
  reportView: "report_view",
  axPanelStatus: "ax_panel_status",
  axOpenPane: "ax_open_pane",
  axRequestTrust: "ax_request_trust",
  bezelKey: "bezel_key",
  platformStatus: "platform_status",
  encryptionNotice: "encryption_notice",
  getSettings: "get_settings",
  appVersion: "app_version",
  updateSettings: "update_settings",
  suspendGlobalHotkeys: "suspend_global_hotkeys",
  resumeGlobalHotkeys: "resume_global_hotkeys",
  checkUpdate: "check_update",
  installUpdate: "install_update",
  getAutostart: "get_autostart",
  setAutostart: "set_autostart",
} as const;

export const events = {
  viewUpdated: "view-updated",
  updateStatus: "update-status",
  dictationState: "dictation-state",
} as const;
