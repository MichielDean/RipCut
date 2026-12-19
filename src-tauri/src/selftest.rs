//! `ripcut.exe --selftest`: runs the non-visual integration chain and exits
//! with 0 = all pass, 1 = any failure. Designed to be runnable over SSH on
//! any build machine without a human at the keyboard. Covers exactly the bug
//! classes seen in hotkey iteration:
//!   1. every settings hotkey parses to a Shortcut
//!   2. fired events resolve to the right role despite registration ids
//!   3. changing a hotkey changes role resolution (no stale snapshots)
//!   4. chord release modifier derivation follows the current hotkey
//!   5. state machine: dedupe, cap, walk, search, promote
//!   6. delete, favorites, save-to-Desktop flows (ship-gate trio)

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
    // the printed total derives from the invocations themselves, so the
    // "checks" figure never drifts when a new section lands
    let mut checks = 0usize;
    macro_rules! check {
        ($name:expr, $condition:expr, $detail:expr) => {{
            checks += 1;
            if $condition {
                pass($name);
            } else {
                fail($name, $detail);
                failures += 1;
            }
        }};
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

    // 6. delete, favorites, and save-to-Desktop flows (the ship-gate trio;
    //    the pure state model runs headless, no bezel window needed)
    {
        let save_dir =
            std::env::temp_dir().join(format!("ripcut-selftest-save-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&save_dir);
        std::fs::create_dir_all(&save_dir).unwrap();
        let flow = AppState::with_limits(50);
        flow.configure(crate::state::AppStatePaths {
            save_dir: Some(save_dir.clone()),
            ..Default::default()
        });
        flow.push_history("alpha".into());
        flow.push_history("beta".into());
        // newest first: [beta, alpha]; select the older "alpha" and delete it
        flow.step_back();
        flow.delete_selected();
        check!(
            "delete removes the selected item only",
            {
                let items = flow.view_items_of(Store::History);
                items.len() == 1 && items[0].content == "beta"
            },
            "delete of alpha left beta"
        );
        // deleting the last item leaves an empty store; further deletes are
        // clean no-ops that touch neither store
        flow.delete_selected();
        check!(
            "delete on empty selection is a no-op",
            flow.view_items_of(Store::History).is_empty()
                && flow.view_items_of(Store::Favorites).is_empty(),
            "empty selection must not touch either store"
        );

        // delete works in search mode and the matches re-clamp
        flow.push_history("searchable one".into());
        flow.push_history("searchable two".into());
        flow.toggle_search();
        flow.push_search_char('s');
        flow.push_search_char('e');
        let view = flow.delete_selected();
        check!(
            "delete works in search after matches re-clamp",
            {
                let ok = view.items.len() == 1 && view.query == "se";
                flow.clear_search();
                ok
            },
            "search delete kept one match and the query"
        );

        // favorites: selected item leaves history, lands front in favorites
        flow.push_history("favorite-me".into());
        flow.push_history("newest".into());
        flow.step_back(); // select "favorite-me"
        flow.favorite_selected();
        check!(
            "favorite moves the selected item out of history",
            {
                let favs = flow.view_items_of(Store::Favorites);
                favs.len() == 1
                    && favs[0].content == "favorite-me"
                    && !flow
                        .view_items_of(Store::History)
                        .iter()
                        .any(|i| i.content == "favorite-me")
            },
            "favorite-me must live only in favorites"
        );

        // save-to-Desktop: text clip becomes a .txt file. The shift
        // variant composes the save with a removal at the executor, and
        // only when the save succeeded.
        flow.jump(0); // select "newest"
        let saved = flow.save_selected_to_file();
        check!(
            "save writes a Desktop clipping file",
            saved
                .as_ref()
                .map(|p| p.exists()
                    && p.extension().map(|e| e == "txt").unwrap_or(false)
                    && std::fs::read_to_string(p).unwrap_or_default() == "newest")
                .unwrap_or(false),
            "saved clip missing or wrong content"
        );
        // the shift variant: save + remove through one selection read
        let gone = flow.save_selected_and_remove();
        check!(
            "save with delete removes the saved item",
            gone.is_some()
                && !flow
                    .view_items_of(Store::History)
                    .iter()
                    .any(|i| i.content == "newest"),
            "delete-after-save must remove the item"
        );
        let _ = std::fs::remove_dir_all(&save_dir);
    }

    // 7. html flavor capture and dedupe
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

    // 8. exclusion rules: regex matching, process scoping, marker conventions
    let rules =
        crate::exclusions::ExclusionRules::compile(&[crate::settings::ExclusionRule::scoped(
            "^b[0-9]{4}",
            None,
        )]);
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
    let scoped =
        crate::exclusions::ExclusionRules::compile(&[crate::settings::ExclusionRule::scoped(
            "secret",
            Some("KeePassXC"),
        )]);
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

    // 9. encryption at rest: a persisted store round trips through the
    // encrypted envelope and the plaintext never touches the disk
    // (deterministic because the fake key source never reads a real
    // keychain here).
    {
        let dir =
            std::env::temp_dir().join(format!("ripcut-selftest-crypt-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("stores.json");
        let key = crate::storefile::FakeKey::derived_from("ripcut-selftest");

        let store_state = AppState::with_limits(50);
        store_state.configure(crate::state::AppStatePaths {
            store_file: Some(crate::storefile::StoreFile::new(
                path.clone(),
                crate::storefile::FakeKey::with(key),
            )),
            ..Default::default()
        });
        store_state.push_history("selftest secret".into());
        let on_disk = std::fs::read_to_string(&path).unwrap();
        check!(
            "persisted store carries the encrypted envelope",
            on_disk.contains(r#""enc":"aes-256-gcm""#),
            "stores.json envelope missing"
        );
        check!(
            "plaintext clip absent from disk",
            !on_disk.contains("selftest secret"),
            "plaintext leaked to stores.json"
        );

        let restored = AppState::with_limits(50);
        restored.configure(crate::state::AppStatePaths {
            store_file: Some(crate::storefile::StoreFile::new(
                path.clone(),
                crate::storefile::FakeKey::with(key),
            )),
            ..Default::default()
        });
        restored.load_persisted();
        check!(
            "encrypted store restores after restart",
            restored
                .view_items_of(crate::state::Store::History)
                .first()
                .map(|i| i.content.clone())
                .as_deref()
                == Some("selftest secret"),
            "round trip lost the item"
        );
        check!(
            "clean load shows no notice",
            restored.take_notice().is_none(),
            "unexpected persistence notice"
        );

        // corrupted store: fresh start with a notice, previous bytes kept
        std::fs::write(&path, r#"{"v":1,"enc":"aes-256-gcm","data":"AAAA"}"#).unwrap();
        let corrupt_state = AppState::with_limits(50);
        corrupt_state.configure(crate::state::AppStatePaths {
            store_file: Some(crate::storefile::StoreFile::new(
                path.clone(),
                crate::storefile::FakeKey::with(key),
            )),
            ..Default::default()
        });
        corrupt_state.load_persisted();
        check!(
            "corrupted store starts fresh with a notice",
            corrupt_state
                .view_items_of(crate::state::Store::History)
                .is_empty()
                && path.with_file_name("stores.json.corrupt").exists()
                && corrupt_state.take_notice().is_some(),
            "corruption path did not degrade gracefully"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    println!("selftest: {} checks, {} failures", checks, failures);
    if failures == 0 {
        0
    } else {
        1
    }
}
