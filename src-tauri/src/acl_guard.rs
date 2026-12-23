//! The empty-bezel regression was twice invisible to a green build: the
//! app shipped with zero capabilities, and every core-plugin permission
//! the frontend needs (events, clipboard, …) silently denied — the
//! pipeline stayed green because no test read the capability file. This
//! guard parses the shipped capability file directly and fails on
//! removal, rename, or permission drift.

use serde_json::Value;

fn capability_json() -> Value {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("capabilities")
        .join("default.json");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| {
        panic!(
            "capabilities/default.json is missing ({e}) — the empty-bezel class returns: every core event permission denies and the frontend never renders a view"
        )
    });
    serde_json::from_str(&text)
        .unwrap_or_else(|e| panic!("capabilities/default.json does not parse: {e}"))
}

#[test]
fn capability_entry_is_default_and_reaches_both_windows() {
    let doc = capability_json();
    assert_eq!(
        doc["identifier"].as_str(),
        Some("default"),
        "the capability entry lost its identifier; the runtime ACL resolves nothing"
    );
    for window in ["main", "settings"] {
        assert!(
            doc["windows"]
                .as_array()
                .map(|w| w.iter().any(|v| v.as_str() == Some(window)))
                .unwrap_or(false),
            "the capability file no longer targets the '{window}' window — that window's frontend gets denied"
        );
    }
}

#[test]
fn capability_grants_every_core_permission_the_frontend_touches() {
    let doc = capability_json();
    let permissions: Vec<&str> = doc["permissions"]
        .as_array()
        .map(|p| p.iter().filter_map(|v| v.as_str()).collect())
        .unwrap_or_default();
    let required = "core:default"; // events (view-updated listen), window, app, path
    assert!(
        permissions.contains(&required),
        "permission '{required}' missing from capabilities/default.json (found {permissions:?}) — the frontend wiring dies before the view loads"
    );
}
