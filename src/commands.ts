// Names crossing the Tauri IPC boundary, one definition per name: every
// invoke/listen call resolves its identifier here, so a rename is one edit
// and a typo is caught before the runtime string mismatch fails silently.
// Names must match the #[tauri::command] functions registered in lib.rs and
// the event names emitted from src-tauri/src/events.rs.

export const commands = {
  getView: "get_view",
  bezelKey: "bezel_key",
  platformStatus: "platform_status",
  getSettings: "get_settings",
  updateSettings: "update_settings",
  suspendGlobalHotkeys: "suspend_global_hotkeys",
  resumeGlobalHotkeys: "resume_global_hotkeys",
  checkUpdate: "check_update",
  installUpdate: "install_update",
} as const;

export const events = {
  viewUpdated: "view-updated",
  platformChanged: "platform-changed",
} as const;
