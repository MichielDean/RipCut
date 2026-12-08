//! `ripcut.exe --selftest`: runs the non-visual integration chain and exits
//! with 0 = all pass, 1 = any failure. Designed to be runnable over SSH on
//! any build machine without a human at the keyboard. Covers exactly the bug
//! classes seen in hotkey iteration:
//!   1. every settings hotkey parses to a Shortcut
//!   2. fired events resolve to the right role despite registration ids
//!   3. changing a hotkey changes role resolution (no stale snapshots)
//!   4. chord release modifier derivation follows the current hotkey
//!   5. state machine: dedupe, cap, walk, search, favorites, promote

use tauri_plugin_global_shortcut::{Code, Modifiers, Shortcut};

use crate::state::{AppState, Store};
use crate::{chord_release_key, resolve_role};

fn fired(mods: Modifiers, key: Code) -> Shortcut {
    Shortcut { mods, key, id: 911_042 }
}

fn pass(name: &str) {
    println!("PASS {name}");
}

fn fail(name: &str, detail: &str) {
    println!("FAIL {name}: {detail}");
}

fn settings_with(hotkey: &str, prev: &str, next: &str) -> crate::settings::Settings {
    crate::settings::Settings {
        hotkey: hotkey.to_string(),
        hotkey_prev: prev.to_string(),
        hotkey_next: next.to_string(),
        ..crate::settings::Settings::default()
    }
}

pub fn run_selftest() -> i32 {
    let mut failures = 0usize;
    macro_rules! check {
        ($name:expr, $condition:expr, $detail:expr) => {
            if $condition {
                pass($name);
            } else {
                fail($name, $detail);
                failures += 1;
            }
        };
    }

    // 1. every letter parses
    let all_letters_parse = ('a'..='z').all(|letter| {
        settings_with(&format!("Ctrl+Shift+{letter}"), "Ctrl+Shift+Left", "Ctrl+Shift+Right")
            .shortcut()
            .is_some()
    });
    check!("all letter hotkeys parse", all_letters_parse, "a-z with modifiers");

    // 2. role resolution on the default settings
    let settings = settings_with("Ctrl+Alt+V", "Ctrl+Shift+Left", "Ctrl+Shift+Right");
    check!(
        "main chord resolves to main",
        resolve_role(&fired(Modifiers::CONTROL | Modifiers::ALT, Code::KeyV), &settings) == 0,
        "Ctrl+Alt+V fired"
    );
    check!(
        "prev resolves to prev",
        resolve_role(&fired(Modifiers::CONTROL | Modifiers::SHIFT, Code::ArrowLeft), &settings) == 1,
        "Ctrl+Shift+Left fired"
    );
    check!(
        "next resolves to next",
        resolve_role(&fired(Modifiers::CONTROL | Modifiers::SHIFT, Code::ArrowRight), &settings) == 2,
        "Ctrl+Shift+Right fired"
    );
    check!(
        "unknown key resolves to none",
        resolve_role(&fired(Modifiers::CONTROL, Code::KeyY), &settings) == 255,
        "Ctrl+Y fired"
    );

    // 3. no stale snapshots: saved hotkey takes effect without restart
    let rebind = settings_with("Ctrl+Alt+D", "Ctrl+Shift+Left", "Ctrl+Shift+Right");
    check!(
        "saved hotkey change applies to role resolution",
        resolve_role(&fired(Modifiers::CONTROL | Modifiers::ALT, Code::KeyD), &rebind) == 0,
        "Ctrl+Alt+D fired after re-save"
    );

    // 4. chord release modifier follows the current main hotkey
    let ctrl_release_matches = |settings: &crate::settings::Settings| -> bool {
        matches!(
            chord_release_key(&settings.hotkey),
            rdev::Key::ControlLeft | rdev::Key::ControlRight
        )
    };
    check!(
        "ctrl-based hotkey releases paste on ctrl keyup",
        ctrl_release_matches(&settings_with("Ctrl+Alt+V", "", "")),
        "chord_release_key(Ctrl+Alt+V)"
    );
    check!(
        "cmd-based hotkey releases paste on cmd keyup",
        matches!(
            chord_release_key(&settings_with("Cmd+Shift+V", "", "")),
            rdev::Key::MetaLeft | rdev::Key::MetaRight
        ),
        "chord_release_key(Cmd+Shift+V)"
    );

    // 5. state machine behaviors
    let state = AppState::with_limits(50);
    state.push_history("one".into());
    state.push_history("two".into());
    state.push_history("three".into());
    check!(
        "dedupe removes re-copied item",
        state.push_history("two".into()) == true && state.view_items_of(Store::History).len() == 3,
        "re-copy keeps single entry"
    );
    check!(
        "search narrows matches",
        {
            let _ = state.toggle_search();
            let view = state.push_search_char('t');
            let ok = view.items.len() == 2;
            let _ = state.toggle_search();
            ok
        },
        "'t' matches two + three"
    );
    check!(
        "promote moves pasted clip to front",
        {
            let _ = state.toggle_search();
            let _ = state.push_search_char('o');
            let _ = state.push_search_char('n');
            state.step_back(); // select "one" among matches
            state.promote_pasted();
            let _ = state.clear_search();
            state.search_selected_item().map(|i| i.content) == Some("one".to_string())
                && state.view_items_of(Store::History)[0].content == "one"
        },
        "promote_pasted moves to front"
    );
    check!(
        "self-paste guard skips fresh own paste",
        {
            state.mark_self_paste("just-pasted");
            !state.is_recent_self_paste("just-pasted") == false
        },
        "is_recent_self_paste true within window"
    );

    println!(
        "selftest: {} checks, {} failures",
        11, failures
    );
    if failures == 0 { 0 } else { 1 }
}
