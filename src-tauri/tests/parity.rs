//! Build-mode parity: debug-profile builds use the same embedded-frontend
//! mode as release builds. The `dev` cfg (set by tauri-build from the
//! tauri crate's `custom-protocol` feature) is the switch: when it's on,
//! debug builds load the dev server instead of the embedded frontend,
//! showing a "localhost refused to connect" page at runtime.

#[cfg(test)]
mod parity {
    // Compile-time guard: a non-tauri-CLI build must not carry dev cfg,
    // which would point webviews at localhost:1420.
    const _: () = assert!(
        !cfg!(dev),
        "dev cfg is on for a non-tauri-CLI build: debug builds would point at localhost:1420"
    );
}
