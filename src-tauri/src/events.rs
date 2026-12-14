//! Canonical event names for every emit/listen pair. The frontend listens
//! on these exact strings, so emitting under a different constant would be
//! silent drift; both sides resolve one definition.

pub const VIEW_EVENT: &str = "view-updated";
