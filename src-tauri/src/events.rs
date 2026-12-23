//! Canonical event names for every emit/listen pair. The frontend listens
//! on these exact strings, so emitting under a different constant would be
//! silent drift; both sides resolve one definition.

pub const VIEW_EVENT: &str = "view-updated";

/// Progress and result text for update checks the tray menu starts. The
/// Settings page renders the payload in its update status line.
pub const UPDATE_STATUS_EVENT: &str = "update-status";
