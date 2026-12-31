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
  // Pill gesture receipts: one line per dispatched gesture, so the e2e
  // drivers can tell "the webview got the click" from "the click never
  // crossed the OS layer".
  pillLog: "pill_log",
  // Settings-seam dictation commands (slice #201): the device picker's
  // list, the route pre-warm on selection, and the test-connection probe.
  dictationListDevices: "dictation_list_devices",
  dictationPrewarm: "dictation_prewarm",
  dictationTest: "dictation_test_connection",
  // Cleanup pass (dictation settings): the OpenAI-compatible cleanup
  // server's model probe, its own button.
  dictationCleanupTest: "dictation_cleanup_test_connection",
  // Dictation pill (ticket #197): stop/cancel route the same paths the
  // hotkey uses (executor.rs); report_pill is the pill's render receipt,
  // remember_position persists the drag destination.
  dictateStop: "dictate_pill_stop",
  dictateCancel: "dictate_cancel",
  reportPill: "report_pill",
  rememberPillPosition: "remember_position",
  // the terminal states' dismiss gesture: their take is gone, only the
  // pill hides (pill.rs dismiss_pill)
  dismissPill: "dismiss_pill",
  // Dictation history panel (ticket #200): list, mutations, re-transcribe,
  // and the render receipt command. Mutations ride the store's own
  // surfaces; the tray resend item re-syncs Rust-side on every mutation.
  dictationHistory: "dictation_history",
  dictationPanelDelete: "dictation_panel_delete",
  dictationPanelClear: "dictation_panel_clear",
  dictationPanelRedo: "dictation_panel_retranscribe",
  panelReport: "dictation_panel_report",
  panelLog: "panel_log",
} as const;

export const events = {
  viewUpdated: "view-updated",
  updateStatus: "update-status",
  dictationState: "dictation-state",
  // throttled RMS mic level (0..1) while a take records
  dictationLevel: "dictation-level",
} as const;
