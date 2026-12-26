//! Hotkey registry: the one owner of "which chords does the OS hold,
//! right now". Registration policy lives here — the os_registered filter,
//! the one make-the-OS-match implementation, suspension, and the
//! Wayland-portal and Windows injection-window platform facts — behind a
//! three-operation interface: match, suspend, resume. The OS-facing
//! surface is the [`ShortcutAdapter`] seam: the Tauri adapter in
//! production, an in-memory adapter in tests, so registration ordering
//! and failure handling are testable without a running app.

use tauri::{AppHandle, Manager};
use tauri_plugin_global_shortcut::Shortcut as PluginShortcut;

use crate::keyrouter;
use crate::platform;
use crate::settings::{self, HotkeySet, SettingsCell};

// The OS seam: what "make the OS match" needs, nothing more.

/// The OS-facing shortcuts surface: one unregister and one register. The
/// Tauri adapter satisfies it in production; tests record calls through
/// an in-memory adapter. Two adapters make this a real seam.
pub trait ShortcutAdapter {
    /// Remove every OS-level chord registration, ours or another app's.
    fn unregister_all(&self) -> Result<(), String>;
    /// Register each shortcut; one error entry per registration failure.
    fn register(&self, shortcuts: &[PluginShortcut]) -> Vec<String>;
}

/// The production adapter over the app's global-shortcut plugin.
struct TauriShortcuts<'a> {
    app: &'a AppHandle<tauri::Wry>,
}

impl ShortcutAdapter for TauriShortcuts<'_> {
    fn unregister_all(&self) -> Result<(), String> {
        use tauri_plugin_global_shortcut::GlobalShortcutExt;
        self.app
            .global_shortcut()
            .unregister_all()
            .map_err(|e| e.to_string())
    }

    fn register(&self, shortcuts: &[PluginShortcut]) -> Vec<String> {
        use tauri_plugin_global_shortcut::GlobalShortcutExt;
        shortcuts
            .iter()
            .filter_map(|s| {
                self.app
                    .global_shortcut()
                    .register(*s)
                    .err()
                    .map(|e| format!("{s:?}: {e}"))
            })
            .collect()
    }
}

// The interface: match / suspend / resume.

/// Which shortcuts the OS should hold: only roles with an OS registration
/// (see Role::os_registered — on Windows the walk roles stay unregistered
/// so other apps keep Ctrl+Shift+Arrow while the bezel is closed) whose
/// description parses. The lenient parse-and-filter: a role this list is
/// built for can hold an unparseable description that simply drops out.
/// The strict all-or-nothing match is [`match_set`].
#[cfg_attr(not(target_os = "windows"), allow(dead_code))] // tests + windows resume
pub fn shortcuts_for(set: &HotkeySet) -> Vec<PluginShortcut> {
    keyrouter::Role::ALL
        .iter()
        .copied()
        .filter(|role| role.os_registered())
        .filter_map(|role| settings::role_shortcut(role, set.role_desc(role)).ok())
        .flatten()
        .collect()
}

/// The one make-the-OS-match implementation. All-or-nothing: every role
/// description is validated before the OS is touched, so an unparseable
/// entry never half-applies — the previous registrations stay in place
/// and the caller's rollback has nothing to undo. On a fully valid set,
/// unregisters everything, then registers the os-registered shortcuts.
/// The resend role's empty description (#198) is the disabled state: it
/// validates fine and registers nothing.
fn match_set(adapter: &dyn ShortcutAdapter, set: &HotkeySet) -> Vec<String> {
    let mut errors = Vec::new();
    let mut parsed = Vec::new();
    for role in keyrouter::Role::ALL {
        match settings::role_shortcut(role, set.role_desc(role)) {
            Ok(Some(shortcut)) if role.os_registered() => parsed.push(shortcut),
            Ok(_) => {}
            Err(e) => errors.push(e),
        }
    }
    if !errors.is_empty() {
        return errors;
    }
    if let Err(e) = adapter.unregister_all() {
        errors.push(e);
        return errors;
    }
    errors.extend(adapter.register(&parsed));
    errors
}

/// Makes the OS hold exactly the roles of `set` that are registered for
/// this platform. Replaces both former registration shapes (the
/// startup register_multiple path and the per-role re-register loop).
pub fn match_hotkeys(app: &AppHandle<tauri::Wry>, set: &HotkeySet) -> Result<(), String> {
    let errors = match_set(&TauriShortcuts { app }, set);
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

/// Suspends every OS-level chord registration. One operation regardless
/// of why: the Windows daemon's closed-bezel ownership is about
/// *dispatch* (ADR 0001), not about the registration surface — dropping
/// the main chord while the settings UI records a key, or during a paste
/// injection window, is the same suspend the other platforms perform,
/// and `resume` restores it from the live settings.
pub fn suspend(app: &AppHandle<tauri::Wry>) -> Result<(), String> {
    TauriShortcuts { app }.unregister_all()
}

/// Re-registers the chords from the live settings.
pub fn resume(app: &AppHandle<tauri::Wry>) -> Result<(), String> {
    let set = app.state::<SettingsCell>().with(|s| s.hotkey_set());
    match_hotkeys(app, &set)
}

/// Re-registers the chords from the live settings, leniently: settings
/// the app read from its own cell at an arbitrary time are under no
/// write-transaction guarantee here, so a dropped role description must
/// not leave the main chord unregistered after every paste. The
/// settings-recording resume (the strict `resume`) carries the
/// commit-path guarantee instead.
#[cfg(target_os = "windows")]
fn resume_leniently(app: &AppHandle<tauri::Wry>, set: &HotkeySet) -> Vec<String> {
    // No unregister here: the injection window already suspended, and a
    // re-unregister would only expand the window.
    TauriShortcuts { app }.register(&shortcuts_for(set))
}

/// Startup registration, once before any of the runtime paths run: the
/// plugin handler first, then the chords registered leniently — settings
/// at startup come straight from a file the app does not control, so a
/// dropped walk-role description must not take the main chord down with
/// it. One error entry per dropped description and per registration
/// failure, empty on success. Unlike the runtime match, this never calls
/// unregister_all: the plugin owns nothing yet, and a global unregister
/// at startup would tear down other apps' shortcuts.
pub fn install(
    app: &tauri::App,
    settings: &settings::Settings,
    status_cell: platform::StatusCell,
) -> tauri::Result<Vec<String>> {
    // The plugin owns the OS-facing handler before any registration: the
    // shortcut source routes through the keyrouter core (ADR 0001). The
    // dictation chord dispatches both states — its press starts (or
    // toggles) and its release stops — while the walk roles stay
    // press-only, as before.
    app.handle().plugin(
        tauri_plugin_global_shortcut::Builder::new()
            .with_handler(move |app, fired, event| {
                let pressed = event.state() == tauri_plugin_global_shortcut::ShortcutState::Pressed;
                log::debug!("shortcut handler fired: {fired:?} pressed={pressed}");
                let role = app
                    .state::<settings::SettingsCell>()
                    .with(|current| crate::resolve_role(fired, current));
                match role {
                    Some(keyrouter::Role::Dictate) => {
                        crate::executor::dispatch_dictate(app, pressed)
                    }
                    Some(keyrouter::Role::Resend) => crate::executor::dispatch_resend(app, pressed),
                    Some(_) if pressed => crate::shortcut_to_router(app, fired),
                    _ => {}
                }
            })
            .build(),
    )?;

    // Wayland session: the X11 hotkey path cannot be trusted (grabs land
    // on the XWayland server and fight the compositor) — the portal owns
    // the hotkeys instead. Written as two sibling cfg blocks (not if/else
    // on a cfg'd condition): stripping the linux branch under cfg must
    // leave the non-linux branch as the sole value of this block.
    #[cfg(target_os = "linux")]
    if platform::linux::session_is_wayland() {
        log::info!(
            "wayland session: skipping X11 hotkey registration, using the portal GlobalShortcuts fallback"
        );
        platform::spawn_portal_fallback(app.handle().clone(), settings, status_cell);
        return Ok(Vec::new());
    }

    // The status-cell parameter is consumed only by the Wayland branch
    // above (the portal surfaces the fallback in the bezel); the `let`
    // keeps the other targets warning-free without cfg-mirroring the
    // parameter.
    let _ = &status_cell;

    let adapter = TauriShortcuts { app: app.handle() };
    let set = settings.hotkey_set();
    let mut registered = Vec::new();
    let mut errors = Vec::new();
    for role in keyrouter::Role::ALL {
        let desc = set.role_desc(role);
        // Validate every description (registered or not) so a bad entry
        // surfaces in the startup log; only the os-registered ones
        // register, and the lenient edge keeps the rest of the chords
        // alive when one description is bad. The resend role's empty
        // description is the disabled state (#198), not a validation
        // failure.
        match settings::role_shortcut(role, desc) {
            Ok(Some(shortcut)) if role.os_registered() => registered.push(shortcut),
            Ok(_) => {}
            Err(_) => errors.push(format!("unrecognized hotkey {desc:?}")),
        }
    }
    errors.extend(adapter.register(&registered));
    Ok(errors)
}

/// Runs `run` with the app's global shortcuts unavailable (Windows paste
/// injection).
///
/// The injected Ctrl+V supplies the hotkey's own key (V), so when the
/// chord modifiers are still held (a user pasting by Enter before
/// releasing the chord, or the e2e self-paste-guard scenario) the OS
/// hotkey fires on our own injection: the bezel re-opens and re-arms, and
/// the injected Ctrl-up then falls through as a chord release into a
/// second paste. The window suspends through the same `suspend` the
/// settings UI uses and resumes leniently, so a bad description in the
/// live settings degrades to "one chord missing" instead of repeating
/// the strict failure after every paste.
#[cfg(target_os = "windows")]
pub(crate) fn suppress_during_injection<T>(
    app: &AppHandle<tauri::Wry>,
    run: impl FnOnce() -> T,
) -> T {
    let suspended = suspend(app).is_ok();
    let result = run();
    if suspended {
        let set = app.state::<SettingsCell>().with(|s| s.hotkey_set());
        let errors = resume_leniently(app, &set);
        if !errors.is_empty() {
            log::error!(
                "hotkeys unavailable after paste injection (re-register failed): {errors:?}"
            );
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keyrouter::Role;
    use crate::settings::Settings;
    use tauri_plugin_global_shortcut::{Code, Modifiers};

    /// In-memory adapter: records the call sequence so the ordering rule
    /// (unregister before register) and the registered count are observable
    /// without a running app.
    struct FakeShortcuts {
        calls: std::cell::RefCell<String>,
        registered: std::cell::RefCell<usize>,
        unregister_fails: bool,
    }

    impl FakeShortcuts {
        fn build(unregister_fails: bool) -> Self {
            Self {
                calls: std::cell::RefCell::new(String::new()),
                registered: std::cell::RefCell::new(0),
                unregister_fails,
            }
        }
    }

    impl Default for FakeShortcuts {
        fn default() -> Self {
            Self::build(false)
        }
    }

    impl ShortcutAdapter for FakeShortcuts {
        fn unregister_all(&self) -> Result<(), String> {
            self.calls.borrow_mut().push('U');
            if self.unregister_fails {
                Err("unregister failed".to_string())
            } else {
                *self.registered.borrow_mut() = 0;
                Ok(())
            }
        }

        fn register(&self, shortcuts: &[PluginShortcut]) -> Vec<String> {
            self.calls.borrow_mut().push('R');
            *self.registered.borrow_mut() += shortcuts.len();
            Vec::new()
        }
    }

    fn set(hotkey: &str, prev: &str, next: &str) -> HotkeySet {
        Settings {
            hotkey: hotkey.to_string(),
            hotkey_prev: prev.to_string(),
            hotkey_next: next.to_string(),
            ..Settings::default()
        }
        .hotkey_set()
    }

    // Every registered chord passes the same match: one unregister-first
    // implementation, re-checked from the set at every call.
    #[test]
    fn match_unregisters_then_registers_the_roles() {
        let adapter = FakeShortcuts::default();
        let set = set("Ctrl+Alt+V", "Ctrl+Shift+Left", "Ctrl+Shift+Right");
        let errors = match_set(&adapter, &set);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(*adapter.calls.borrow(), "UR");
        #[cfg(target_os = "windows")]
        // Windows: the walk roles hold no OS registration (the daemon
        // stream owns those keys); the main chord and the dictation
        // chord are grabs — the dictate chord acts with no bezel beneath
        // it, exactly like Main.
        assert_eq!(*adapter.registered.borrow(), 2);
        #[cfg(not(target_os = "windows"))]
        assert_eq!(*adapter.registered.borrow(), 4);
    }

    #[test]
    fn an_unparseable_description_never_half_applies() {
        let adapter = FakeShortcuts::default();
        let errors = match_set(
            &adapter,
            &set("Ctrl+Alt+V", "not-a-hotkey", "Ctrl+Shift+Right"),
        );
        // The unparseable prev role errors loudly (one entry per bad
        // description) and the OS is left untouched — all-or-nothing, so
        // the caller's rollback after a rejected patch has nothing to undo.
        assert!(!errors.is_empty(), "{errors:?}");
        assert!(
            errors.iter().any(|e| e.contains("not-a-hotkey")),
            "{errors:?}"
        );
        assert_eq!(*adapter.registered.borrow(), 0);
    }

    #[test]
    fn a_failed_unregister_aborts_before_any_registration() {
        let adapter = FakeShortcuts::build(true);
        let errors = match_set(
            &adapter,
            &set("Ctrl+Alt+V", "Ctrl+Shift+Left", "Ctrl+Shift+Right"),
        );
        assert!(
            errors.iter().any(|e| e.contains("unregister failed")),
            "{errors:?}"
        );
        assert_eq!(*adapter.calls.borrow(), "U");
    }

    // The parse-and-filter covers every role in declared order: a new
    // Role variant added without a registration policy decision is either
    // registered everywhere or nowhere — never silently the OS's problem.
    #[test]
    fn shortcuts_for_covers_every_role_in_declared_order() {
        let set = set("Ctrl+Alt+V", "Ctrl+Shift+Left", "Ctrl+Shift+Right");
        assert_eq!(Role::ALL.len(), 5);
        let parsed = shortcuts_for(&set);
        let keys: Vec<(Code, Modifiers)> = parsed.iter().map(|s| (s.key, s.mods)).collect();
        let mods_lr = Modifiers::CONTROL | Modifiers::SHIFT;
        // The dictate default is a D chord (Cmd+Shift on macOS,
        // Ctrl+Alt elsewhere), registered on every platform — the walk
        // roles keep their Windows exemption (the daemon stream owns
        // those keys).
        let dictate_mods = if cfg!(target_os = "macos") {
            Modifiers::SUPER | Modifiers::SHIFT
        } else {
            Modifiers::CONTROL | Modifiers::ALT
        };
        #[cfg(target_os = "windows")]
        let expected = vec![
            (Code::KeyV, Modifiers::CONTROL | Modifiers::ALT),
            (Code::KeyD, dictate_mods),
        ];
        #[cfg(not(target_os = "windows"))]
        let expected = vec![
            (Code::KeyV, Modifiers::CONTROL | Modifiers::ALT),
            (Code::ArrowLeft, mods_lr),
            (Code::ArrowRight, mods_lr),
            (Code::KeyD, dictate_mods),
        ];
        assert_eq!(keys, expected);
    }

    #[test]
    fn an_empty_resend_description_is_disabled_not_an_error() {
        // #198: the resend hotkey ships unbound — empty validates as
        // "disabled" (no OS grab, no error) while any other role's empty
        // description keeps its parse failure.
        let adapter = FakeShortcuts::default();
        let mut s = set("Ctrl+Alt+V", "Ctrl+Shift+Left", "Ctrl+Shift+Right");
        assert!(s.hotkey_resend.is_empty());
        assert!(match_set(&adapter, &s).is_empty());
        // Bound: the resend chord is registered like the dictate grab.
        s.hotkey_resend = "Ctrl+Alt+R".to_string();
        let errors = match_set(&adapter, &s);
        assert!(errors.is_empty(), "{errors:?}");
        #[cfg(target_os = "windows")]
        assert_eq!(*adapter.registered.borrow(), 3);
        #[cfg(not(target_os = "windows"))]
        assert_eq!(*adapter.registered.borrow(), 5);
        // And shortcuts_for carries it for the same set.
        assert_eq!(
            shortcuts_for(&s).len(),
            if cfg!(target_os = "windows") { 3 } else { 5 }
        );
    }

    #[test]
    fn a_garbage_resend_description_still_errors_loudly() {
        // Disabled ≠ unvalidated: a non-empty unparseable resend
        // description never half-applies, like every other role.
        let adapter = FakeShortcuts::default();
        let mut s = set("Ctrl+Alt+V", "Ctrl+Shift+Left", "Ctrl+Shift+Right");
        s.hotkey_resend = "not-a-hotkey".to_string();
        let errors = match_set(&adapter, &s);
        assert!(
            errors.iter().any(|e| e.contains("not-a-hotkey")),
            "{errors:?}"
        );
        assert_eq!(*adapter.registered.borrow(), 0);
    }
}
