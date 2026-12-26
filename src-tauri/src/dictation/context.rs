//! The dictation context payload (decision #190): what the platform
//! already surfaces free about where the take was spoken, attached to the
//! multipart /audio/transcriptions request as the optional `context`
//! field. The server (local-llm-dictation, v2 contract) folds it into the
//! cleanup system prompt; absent the field the pipeline behaves exactly as
//! before — the builder returns None and the transport omits the part.
//!
//! Honesty floor: only data collected with no new harvesting. RipCut
//! already collects the frontmost process (`capture::frontmost_process`);
//! window title / selection would need fresh AX/X11 selection work, which
//! decision #190 deliberately defers, so they are structurally None today
//! and the module stays a pure builder over optional strings.

use crate::capture::frontmost_process;

/// Bounded payload: the client cap the server contract also re-enforces.
const MAX_CONTEXT_CHARS: usize = 512;

/// Builds the multipart `context` value: `app=X; window=Y; selection=Z`,
/// with the parts the platform could not give simply omitted (a missing
/// part is never an empty hole). A take whose app is unknown — bare
/// Wayland, an unreadable window peer, a capture-race miss — sends NO
/// field at all: absent context must be the old byte-identical behavior,
/// never a half-formed hint.
pub fn build_context(
    app: Option<String>,
    window: Option<String>,
    selection: Option<String>,
) -> Option<String> {
    let app = app?;
    let mut parts = vec![format!("app={}", sanitize(&app)?)];
    for (label, value) in [("window", window), ("selection", selection)] {
        if let Some(value) = value.and_then(|v| sanitize(&v)) {
            parts.push(format!("{label}={value}"));
        }
    }
    let mut joined = parts.join("; ");
    if joined.chars().count() > MAX_CONTEXT_CHARS {
        joined = joined.chars().take(MAX_CONTEXT_CHARS).collect();
    }
    Some(joined)
}

/// What the free surface yields at transcription time: the frontmost app
/// name only, exactly as `capture::frontmost_process` already produces it
/// for exclusions (None on Wayland and anywhere else the platform cannot
/// tell → the context field is omitted entirely).
pub fn transcription_context() -> Option<String> {
    build_context(frontmost_process(), None, None)
}

/// The store-chain receipt for the context a take sent (#230): the app
/// name — `ctx=Code` — or `ctx=none` when the field was omitted (the
/// panel's audit trail then reads what the cleanup actually knew).
pub fn ctx_receipt(ctx: Option<&str>) -> String {
    let app = ctx
        .and_then(|c| c.strip_prefix("app="))
        .and_then(|rest| rest.split("; ").next())
        .unwrap_or("none");
    format!("ctx={app}")
}

/// The wire context a redo (#200) sends, recovered from the entry's
/// stored chain receipt: the take is re-cleaned for the app it was
/// spoken in, not for whatever holds focus at the click. `ctx=none` and
/// receipts without a ctx record replay the honest None — no field.
pub fn wire_from_receipt(chain: Option<&str>) -> Option<String> {
    let receipt = chain?;
    let app = receipt.split(';').find_map(|part| {
        let part = part.trim();
        part.starts_with("ctx=")
            .then(|| part.trim_start_matches("ctx="))
    })?;
    if app == "none" || app.is_empty() {
        None
    } else {
        Some(format!("app={app}"))
    }
}

/// One-line printable text: newlines and control characters collapse to
/// spaces so an app name can never inject prompt structure, interior
/// whitespace collapses, and an all-blank value yields None. Unicode
/// format characters (bidi overrides, zero-width joins) are dropped
/// outright — they render invisibly but would visually reverse anything
/// the receipt or prompt renders. Semicolons collapse with them: the wire
/// form (`app=X; window=Y`) uses `"; "` as its part separator, so the
/// separator never appears inside a part value (`;` is also dropped to
/// keep `ctx_receipt`'s parse unambiguous).
fn sanitize(value: &str) -> Option<String> {
    // control characters become plain spaces (word boundaries, like the
    // server-side normalization reads them); the invisible format set and
    // the wire separator are dropped outright
    let spaced: String = value
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .filter(|c| !ignorable(*c) && *c != ';')
        .collect();
    let joined = spaced.split_whitespace().collect::<Vec<_>>().join(" ");
    if joined.is_empty() {
        None
    } else {
        Some(joined)
    }
}

/// Control and format characters with no visible shape: Cc plus the bidi
/// and zero-width/format ranges that is_control() misses.
fn ignorable(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{2069}' | '\u{feff}'
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_only_platforms_send_just_the_app_part() {
        // app-level contract per decision #190: elsewhere (windows, X11)
        // the platform gives the process name free and nothing more today
        let ctx = build_context(Some("Visual Studio Code".into()), None, None);
        assert_eq!(ctx.as_deref(), Some("app=Visual Studio Code"));
    }

    #[test]
    fn mac_parts_fill_their_slots_when_the_surface_supplies_them() {
        // the structural shape: title/selection arrive only when already
        // collected free (they are not today, so callers pass None — the
        // builder keeps the wire form ready without new harvesting)
        let ctx = build_context(
            Some("Code".into()),
            Some("AGENTS.md — RipCut".into()),
            Some("const x = 1;".into()),
        );
        assert_eq!(
            ctx.as_deref(),
            Some("app=Code; window=AGENTS.md — RipCut; selection=const x = 1")
        );
    }

    #[test]
    fn wayland_unknown_app_omits_the_field_entirely() {
        // bare Wayland (decision #190): frontmost_process is None → the
        // transport carries no context part, never an "app=" hole
        assert_eq!(build_context(None, None, None), None);
    }

    #[test]
    fn blank_app_is_no_context() {
        assert_eq!(build_context(Some("   ".into()), None, None), None);
    }

    #[test]
    fn control_characters_collapse_to_spaces() {
        // an app name must never inject a new prompt line
        let ctx = build_context(Some("app\ninjected".into()), None, None);
        assert_eq!(ctx.as_deref(), Some("app=app injected"));
    }

    #[test]
    fn payload_is_bounded() {
        let long = "x".repeat(1000);
        let ctx = build_context(Some(long), None, None).expect("bounded");
        assert_eq!(ctx.chars().count(), MAX_CONTEXT_CHARS);
    }

    #[test]
    fn receipt_carries_the_app_or_none() {
        assert_eq!(ctx_receipt(Some("app=Visual Studio")), "ctx=Visual Studio");
        assert_eq!(ctx_receipt(Some("app=Code; window=Y")), "ctx=Code");
        assert_eq!(ctx_receipt(None), "ctx=none");
    }

    #[test]
    fn redo_replays_the_receipts_context() {
        assert_eq!(
            wire_from_receipt(Some("pipeline:gate=open;ctx=Code")).as_deref(),
            Some("app=Code")
        );
        // none and legacy receipts (no ctx record) replay the honest None
        assert_eq!(wire_from_receipt(Some("pipeline:gate=open;ctx=none")), None);
        assert_eq!(wire_from_receipt(Some("pipeline:gate=open")), None);
        assert_eq!(wire_from_receipt(None), None);
    }

    #[test]
    fn zero_width_and_bidi_characters_never_reach_the_value() {
        // the receipt and wire value render anywhere: no invisible
        // reversal or shadow text may ride the app name — isolates
        // (U+2066–U+2069) included
        let ctx = build_context(Some("ap\u{202e}p\u{feff}o".into()), None, None);
        assert_eq!(ctx.as_deref(), Some("app=appo"));
        let ctx = build_context(Some("a\u{2066}pp\u{2069}o".into()), None, None);
        assert_eq!(
            ctx.as_deref(),
            Some("app=appo"),
            "an isolate must never reach the wire value or the receipt built from it"
        );
    }

    #[test]
    fn semicolons_never_split_a_part_value() {
        // the wire separator ("; ") must not appear inside a value, or
        // ctx_receipt's part parse goes ambiguous
        let ctx = build_context(Some("Foo;Bar".into()), None, None);
        assert_eq!(ctx.as_deref(), Some("app=FooBar"));
        assert_eq!(ctx_receipt(ctx.as_deref()), "ctx=FooBar");
    }
}
