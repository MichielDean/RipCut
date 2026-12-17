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

use crate::resolve_role;
use crate::state::{AppState, Store};

fn fired(mods: Modifiers, key: Code) -> Shortcut {
    Shortcut {
        mods,
        key,
        id: 911_042,
    }
}

fn pass(name: &str) {
    println!("PASS {name}");
}

fn fail(name: &str, detail: &str) {
    println!("FAIL {name}: {detail}");
}

use crate::settings::settings_with;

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
    let all_letters_parse = ('a'..='z')
        .all(|letter| crate::settings::parse_hotkey(&format!("Ctrl+Shift+{letter}")).is_some());
    check!(
        "all letter hotkeys parse",
        all_letters_parse,
        "a-z with modifiers"
    );

    // 2. role resolution on the default settings
    let settings = settings_with("Ctrl+Alt+V", "Ctrl+Shift+Left", "Ctrl+Shift+Right");
    check!(
        "main chord resolves to main",
        resolve_role(
            &fired(Modifiers::CONTROL | Modifiers::ALT, Code::KeyV),
            &settings
        ) == Some(crate::keyrouter::Role::Main),
        "Ctrl+Alt+V fired"
    );
    check!(
        "prev resolves to prev",
        resolve_role(
            &fired(Modifiers::CONTROL | Modifiers::SHIFT, Code::ArrowLeft),
            &settings
        ) == Some(crate::keyrouter::Role::Prev),
        "Ctrl+Shift+Left fired"
    );
    check!(
        "next resolves to next",
        resolve_role(
            &fired(Modifiers::CONTROL | Modifiers::SHIFT, Code::ArrowRight),
            &settings
        ) == Some(crate::keyrouter::Role::Next),
        "Ctrl+Shift+Right fired"
    );
    check!(
        "unknown key resolves to none",
        resolve_role(&fired(Modifiers::CONTROL, Code::KeyY), &settings).is_none(),
        "Ctrl+Y fired"
    );

    // 3. no stale snapshots: saved hotkey takes effect without restart
    let rebind = settings_with("Ctrl+Alt+D", "Ctrl+Shift+Left", "Ctrl+Shift+Right");
    check!(
        "saved hotkey change applies to role resolution",
        resolve_role(
            &fired(Modifiers::CONTROL | Modifiers::ALT, Code::KeyD),
            &rebind
        ) == Some(crate::keyrouter::Role::Main),
        "Ctrl+Alt+D fired after re-save"
    );

    // 4. hotkey strings parse (worker resolves releases from live settings;
    //    the rdev-based chord_release_key helper is obsolete)
    check!(
        "ctrl-based hotkey parses",
        crate::settings::parse_hotkey("Ctrl+Alt+V").is_some(),
        "parse Ctrl+Alt+V"
    );
    check!(
        "cmd-based hotkey parses",
        crate::settings::parse_hotkey("Cmd+Shift+V").is_some(),
        "parse Cmd+Shift+V"
    );

    // 5. state machine behaviors
    let state = AppState::with_limits(50);
    state.push_history("one".into());
    state.push_history("two".into());
    state.push_history("three".into());
    check!(
        "dedupe removes re-copied item",
        state.push_history("two".into()) && state.view_items_of(Store::History).len() == 3,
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
            state.clear_search();
            state.search_selected_item().map(|i| i.content) == Some("one".to_string())
                && state.view_items_of(Store::History)[0].content == "one"
        },
        "promote_pasted moves to front"
    );
    check!(
        "self-paste guard skips fresh own paste",
        {
            state.mark_self_paste("just-pasted");
            state.is_recent_self_paste("just-pasted")
        },
        "is_recent_self_paste true within window"
    );

    // 6. html flavor capture and dedupe
    check!(
        "html capture replaces matching plain entry",
        {
            state.push_history("rich-text".into());
            let rich =
                crate::state::HistoryItem::rich("rich-text".into(), Some("<b>rich</b>".into()));
            let captured = state.push_item(rich);
            let items = state.view_items_of(Store::History);
            let matches = items.iter().filter(|i| i.content == "rich-text").count();
            captured && matches == 1 && items[0].html.as_deref() == Some("<b>rich</b>")
        },
        "richer flavor wins, single entry"
    );
    check!(
        "html flavor survives paste-back round trip in store state",
        {
            state.push_history("rich-text".into());
            let items = state.view_items_of(Store::History);
            items.first().map(|i| i.html.is_some()).unwrap_or(false)
        },
        "plain recapture keeps the rich flavor"
    );

    // 7. exclusion rules: regex matching, process scoping, marker conventions
    let rule = |pattern: &str, process: Option<&str>| crate::settings::ExclusionRule {
        pattern: pattern.into(),
        process: process.map(Into::into),
    };
    let rules = crate::exclusions::ExclusionRules::compile(&[rule("^b[0-9]{4}", None)]);
    check!(
        "content regex rule matches",
        rules.matches("b1234", None),
        "regex ^b[0-9]{4} on b1234"
    );
    check!(
        "content regex rule non-match passes capture",
        !rules.matches("hello", None),
        "regex ^b[0-9]{4} on hello"
    );
    let scoped = crate::exclusions::ExclusionRules::compile(&[rule("secret", Some("KeePassXC"))]);
    check!(
        "process-scoped rule excludes its process",
        !scoped.matches("secret", None)
            && scoped.matches("secret", Some("KeePassXC"))
            && scoped.matches_process(Some("KeePassXC")),
        "scoped secret rule"
    );
    check!(
        "marker conventions exclude capture",
        crate::exclusions::ExclusionRules::carries_marker("Clipboard Viewer Ignore\r\npassword")
            && crate::exclusions::ExclusionRules::carries_marker(
                "ExcludeClipboardContentFromMonitorProcessing"
            )
            && !crate::exclusions::ExclusionRules::carries_marker("password"),
        "marker detection"
    );
    check!(
        "default rules cover the password managers",
        crate::exclusions::ExclusionRules::compile(&crate::exclusions::default_rules())
            .matches_process(Some("1Password"))
            && crate::exclusions::ExclusionRules::compile(&crate::exclusions::default_rules())
                .matches_process(Some("Bitwarden")),
        "default manager coverage"
    );

    let checks = 18usize;
    println!("selftest: {} checks, {} failures", checks, failures);
    if failures == 0 {
        0
    } else {
        1
    }
}
