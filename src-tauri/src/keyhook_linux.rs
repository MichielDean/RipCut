//! Linux key stream: the full key press/release stream the Windows daemon
//! and macOS event tap produce, so the router core treats Linux X11 like
//! every other platform — hold the chord, tap to cycle, release to paste.
//!
//! X11 gives this stream without any grab or interception through the
//! RECORD extension: the recording context notifies this process of every
//! device key press/release on the session (XTEST injections included),
//! and other apps see every key exactly as before. Keycodes map to the
//! shared vk space through the server's own keyboard mapping, so custom
//! layouts keep working.
//!
//! Without RECORD (unusual X servers) this module falls back to a
//! QueryKeymap modifier watcher, which carries the chord itself — release
//! → paste — for ctrl-flavoured chords, while bezel keys go back to the
//! focused webview. Alt-based chords get no release paste in that
//! fallback (nothing observes the Alt keys); on RECORD-capable servers
//! every chord spelling works.
//!
//! Wayland: global keyboard state is private to the compositor, so this
//! module behaves exactly like keyhook_stub — the portal's Return flow
//! (hold → walk → Enter pastes) stays the Wayland path, and the bezel's
//! platform status line says so.

use std::sync::mpsc;

pub struct KeyEvent {
    pub is_press: bool,
    pub vk: u32,
}
pub(crate) use crate::vk;
use vk as vkc;
use x11rb::connection::Connection as _;
use x11rb::connection::RequestConnection as _;
use x11rb::protocol::record::{self, ConnectionExt as _};
use x11rb::protocol::xproto;
use x11rb::protocol::xproto::ConnectionExt as _;
use x11rb::rust_connection::RustConnection;
use x11rb::x11_utils::TryParse as _;

pub(crate) fn stub_channel() -> Result<mpsc::Receiver<KeyEvent>, String> {
    let (_tx, rx) = mpsc::channel::<KeyEvent>();
    Ok(rx)
}

/// Verdict of the RECORD stream's open attempt, published by `install()`
/// before the shortcut policy is decided. One probe, one verdict: the
/// policy (`skip_shortcuts_when_visible`) and the running stream must
/// agree, else the bezel unfocuses while the key stream is dead and
/// every key is consumed by nobody (first-launch race, issue #311).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum RecordVerdict {
    Pending,
    Available,
    Unavailable,
}

static RECORD_VERDICT: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

impl RecordVerdict {
    const PENDING: u8 = 0;
    const AVAILABLE: u8 = 1;
    const UNAVAILABLE: u8 = 2;

    fn store(self) {
        let code = match self {
            Self::Pending => Self::PENDING,
            Self::Available => Self::AVAILABLE,
            Self::Unavailable => Self::UNAVAILABLE,
        };
        RECORD_VERDICT.store(code, std::sync::atomic::Ordering::Release);
    }

    fn load() -> Self {
        match RECORD_VERDICT.load(std::sync::atomic::Ordering::Acquire) {
            Self::AVAILABLE => Self::Available,
            Self::UNAVAILABLE => Self::Unavailable,
            _ => Self::Pending,
        }
    }
}

/// Bounded settle wait for first launch: a brand-new X display can refuse
/// the first RECORD open while the session handshake finishes. Each miss
/// retries after `OPEN_RETRY`; the wait is paid only on broken or slow
/// environments.
const OPEN_ATTEMPTS: usize = 6;
const OPEN_RETRY: std::time::Duration = std::time::Duration::from_millis(200);

pub fn install() -> Result<mpsc::Receiver<KeyEvent>, String> {
    if crate::platform::linux::session_is_wayland() {
        return stub_channel();
    }
    // Open synchronously so the verdict is settled before the shortcut
    // policy reads it (lib.rs decides right after this call).
    let mut stream = None;
    for attempt in 0..OPEN_ATTEMPTS {
        match XRecordStream::open() {
            Ok(opened) => {
                stream = Some(opened);
                break;
            }
            Err(e) => {
                if attempt + 1 == OPEN_ATTEMPTS {
                    log::warn!("x11 record stream unavailable ({e})");
                } else if attempt == 0 {
                    log::info!("x11 record open retrying ({e})");
                }
                std::thread::sleep(OPEN_RETRY);
            }
        }
    }
    let (tx, rx) = mpsc::channel::<KeyEvent>();
    let forwarder: Box<dyn Fn(KeyEvent) + Send> = Box::new(move |event| {
        let _ = tx.send(event);
    });
    match stream {
        Some(opened) => {
            RecordVerdict::Available.store();
            log::info!("x11 key record stream running");
            std::thread::spawn(move || opened.run(forwarder));
            return Ok(rx);
        }
        None => {
            RecordVerdict::Unavailable.store();
        }
    }
    // No RECORD (or no X): the modifier poller still carries the
    // chord so release-paste works; bezel keys stay in the focused
    // webview.
    log::warn!("x11 modifier poller fallback");
    std::thread::spawn(move || match ModifierPoller::open() {
        Ok(watcher) => watcher.run(forwarder),
        Err(e) => log::warn!("x11 modifier poller unavailable: {e}"),
    });
    Ok(rx)
}

/// The shortcut policy fact for this session: while the bezel is visible the
/// RECORD stream owns every key (Windows parity, so the shortcut source must
/// yield); on Wayland (no stream) and on X11 without RECORD the shortcut
/// source keeps its role. The same fact decides the bezel's keyboard focus —
/// see `bezel_focus_in_webview`.
///
/// Reads the verdict `install()` published from the stream's own open
/// attempt — this is a second X probe no longer, so the policy can never
/// disagree with the running stream.
pub fn skip_shortcuts_when_visible() -> bool {
    !crate::platform::linux::session_is_wayland()
        && RecordVerdict::load() == RecordVerdict::Available
}

/// The bezel-focus fact: the focused-webview model (bezel keys cross the
/// DOM) applies exactly on sessions without a key stream — Wayland and the
/// no-RECORD X11 fallback. `executor::open_bezel` and
/// `disable_bezel_keyboard_focus` both read this, so the two focus
/// decisions can never disagree.
pub fn bezel_focus_in_webview() -> bool {
    !skip_shortcuts_when_visible()
}

// ── keysym → vk ──────────────────────────────────────────────────────
// The X11 keysym space, cut down to the keys the router grammar consumes.
// Core function keys are invariant under modifier level; letters and digits
// map from the level-0 (unshifted) keysym.

pub fn keysym_to_vk(ks: u32) -> Option<u32> {
    Some(match ks {
        0xff1b => vkc::ESC,
        0xff09 | 0xfe20 => vkc::TAB, // Tab and ISO_Left_Tab (shift level)
        0xff0d | 0xff8d => vkc::RETURN,
        0xff08 => vkc::BACKSPACE,
        0xffff => vkc::DELETE,
        0x20 => vkc::SPACE,
        0xff51 => vkc::LEFT,
        0xff52 => vkc::UP,
        0xff53 => vkc::RIGHT,
        0xff54 => vkc::DOWN,
        0xffe1 | 0xffe2 => vkc::SHIFT_L,
        0xffe3 | 0xffe4 => vkc::CTRL_L,
        0xffe9 | 0xffea => vkc::ALT_L,
        0xffeb | 0xffec => vkc::LWIN,
        // Keypad digits and KP_Enter carry the same router identities.
        0xffb0..=0xffb9 => vkc::N0 + (ks - 0xffb0),
        ks if (0x30..=0x39).contains(&ks) => ks,
        ks if (0x61..=0x7a).contains(&ks) => ks - 0x20, // 'a'..'z' → VK_A..VK_Z
        _ => return None,
    })
}

/// Whether this map is empty (record unavailable → poller fallback)
///
/// The whole keycode → vk table: from the server's keyboard mapping.
/// Keycodes carry 8 keysym slots; column 0 carries the unshifted identity.
pub struct Keymap {
    table: std::collections::HashMap<u8, u32>,
}

impl Keymap {
    pub fn open(conn: &x11rb::rust_connection::RustConnection) -> Result<Self, String> {
        let setup = conn.setup();
        // Guard a hostile server reporting an invalid range: the keymap is
        // a boot fact, so a garbage report degrades to the poller fallback.
        if setup.min_keycode == 0 || setup.max_keycode < setup.min_keycode {
            return Err(format!(
                "unusable keycode range {}..={}",
                setup.min_keycode, setup.max_keycode
            ));
        }
        // GetKeyboardMapping's count covers min..=max, inclusive.
        let min = setup.min_keycode;
        let count = setup.max_keycode - setup.min_keycode + 1;
        let reply = conn
            .get_keyboard_mapping(min, count)
            .map_err(|e| format!("keyboard mapping: {e}"))?
            .reply()
            .map_err(|e| format!("keyboard mapping reply: {e}"))?;
        let per = reply.keysyms_per_keycode as usize;
        if per == 0 {
            return Err("empty keyboard mapping".into());
        }
        let table = reply
            .keysyms
            .chunks(per)
            .enumerate()
            .filter_map(|(i, keysyms)| {
                let ks = *keysyms.first()?;
                keysym_to_vk(ks).map(|vk| ((min as usize + i) as u8, vk))
            })
            .collect();
        Ok(Keymap { table })
    }

    pub fn vk_of(&self, keycode: u8) -> Option<u32> {
        self.table.get(&keycode).copied()
    }

    pub fn is_empty(&self) -> bool {
        self.table.is_empty()
    }
}

// ── RECORD stream (full parity) ──────────────────────────────────────

struct XRecordStream {
    context: u32,
    control: RustConnection,
    table: Keymap,
}

impl XRecordStream {
    fn open() -> Result<Self, String> {
        let (control, _) = x11rb::connect(None).map_err(|e| format!("x connect: {e}"))?;
        Self::open_with(control)
    }

    fn open_with(control: RustConnection) -> Result<Self, String> {
        if control
            .extension_information(record::X11_EXTENSION_NAME)
            .map_err(|e| format!("record info: {e}"))?
            .is_none()
        {
            return Err("RECORD extension not available".into());
        }
        control
            .record_query_version(
                record::X11_XML_VERSION.0 as u16,
                record::X11_XML_VERSION.1 as u16,
            )
            .map_err(|e| format!("record version: {e}"))?
            .reply()
            .map_err(|e| format!("record version reply: {e}"))?;
        let table = Keymap::open(&control)?;
        if table.is_empty() {
            return Err("empty keymap".into());
        }
        let keys = record::Range8 {
            first: xproto::KEY_PRESS_EVENT,
            last: xproto::KEY_RELEASE_EVENT,
        };
        let range = record::Range {
            core_requests: Default::default(),
            core_replies: Default::default(),
            ext_requests: Default::default(),
            ext_replies: Default::default(),
            delivered_events: Default::default(),
            device_events: keys,
            errors: Default::default(),
            client_started: false,
            client_died: false,
        };
        let context = control.generate_id().map_err(|e| format!("id: {e}"))?;
        control
            .record_create_context(context, 0, &[record::CS::ALL_CLIENTS.into()], &[range])
            .map_err(|e| format!("record create: {e}"))?
            .check()
            .map_err(|e| format!("record create check: {e}"))?;
        Ok(XRecordStream {
            context,
            control,
            table,
        })
    }

    /// Device-event forwarding: runs until the connection dies (session
    /// end). The data connection lives inside the enable iterator.
    ///
    /// Chunk layout invariant: the recorded `device_events` range covers
    /// only KEY_PRESS..=KEY_RELEASE, whose wire packets are always 32
    /// bytes — no replies (category 4) or errors can appear inside
    /// FromServer data, so fixed-size chunking is loss-free. A wider
    /// range would reintroduce the reply-length skipping.
    ///
    /// The context is never freed explicitly: the connection is
    /// process-lifetime and the X server frees it on disconnect.
    fn run(self, forward: Box<dyn Fn(KeyEvent) + Send>) {
        // FROM_SERVER (0): recorded device events for every client.
        const FROM_SERVER: u8 = 0;
        // The context exists, so an enable failure here would leave the
        // stream dead while the policy still trusts it — retry before
        // giving up, and say so loudly if even that fails.
        let mut stream = None;
        for attempt in 0..OPEN_ATTEMPTS {
            match self.control.record_enable_context(self.context) {
                Ok(enabled) => {
                    stream = Some(enabled);
                    break;
                }
                Err(e) => {
                    log::warn!(
                        "x11 record enable failed ({e}); attempt {}/{}",
                        attempt + 1,
                        OPEN_ATTEMPTS
                    );
                    std::thread::sleep(OPEN_RETRY);
                }
            }
        }
        let Some(stream) = stream else {
            log::warn!("x11 record stream dead: enable context never succeeded");
            RecordVerdict::Unavailable.store();
            return;
        };
        for reply in stream {
            let Ok(reply) = reply else { break };
            if reply.category != FROM_SERVER {
                continue;
            }
            let mut data = &reply.data[..];
            while data.len() >= 32 {
                match Self::parse_event(&forward, data, &self.table) {
                    Some(rest) => data = rest,
                    None => data = &data[32..],
                }
            }
        }
        log::warn!("x11 record stream ended (connection closed)");
    }

    /// One raw record packet → forwarded key event; returns the remaining
    /// data. Record chunks re-play the full 32-byte core event layout, so
    /// byte 0 is the event type and byte 1 the keycode (detail).
    fn parse_event<'d>(
        forward: &(dyn Fn(KeyEvent) + Send),
        data: &'d [u8],
        table: &Keymap,
    ) -> Option<&'d [u8]> {
        let is_press = match data.first().copied()? {
            xproto::KEY_PRESS_EVENT => true,
            xproto::KEY_RELEASE_EVENT => false,
            _ => return None,
        };
        let (event, _) = xproto::KeyPressEvent::try_parse(data).ok()?;
        if let Some(vk) = table.vk_of(event.detail) {
            forward(KeyEvent { is_press, vk });
        }
        Some(&data[32..])
    }
}

// ── Modifier poller fallback (no RECORD) ─────────────────────────────

/// Which X modifier columns the poller tracks.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TrackedModifier {
    Shift,
    Ctrl,
}

impl TrackedModifier {
    pub fn vk(self) -> u32 {
        match self {
            TrackedModifier::Shift => vkc::SHIFT_L,
            TrackedModifier::Ctrl => vkc::CTRL_L,
        }
    }
}

/// Pure-state extraction from an X keymap: whether any of the given
/// keycodes is currently held. Testable without a display.
pub fn keycodes_held(keymap: &[u8; 32], keycodes: &[u8]) -> bool {
    keycodes
        .iter()
        .any(|&kc| keymap[kc as usize / 8] & (1 << (kc as usize % 8)) != 0)
}

/// One tracked modifier's keycodes: which hardware keys carry it,
/// from X's modifier mapping (8 blocks, one per modifier: Shift, Lock,
/// Control, Mod1..Mod5, each `per` keycodes, modifier-major).
fn modifier_keycodes(map: &[u8], per: usize, column: usize) -> Vec<u8> {
    map[column * per..(column + 1) * per]
        .iter()
        .filter(|&&kc| kc != 0)
        .copied()
        .collect()
}

/// Transitions between two held-state snapshots, in emission order.
pub fn transitions(
    prev: &[(TrackedModifier, bool)],
    now: &[(TrackedModifier, bool)],
) -> Vec<(TrackedModifier, bool)> {
    let mut out = Vec::new();
    for (idx, modifier) in [TrackedModifier::Shift, TrackedModifier::Ctrl]
        .into_iter()
        .enumerate()
    {
        let was = prev.get(idx).is_some_and(|(_, held)| *held);
        let is = now.get(idx).is_some_and(|(_, held)| *held);
        if was != is {
            out.push((modifier, is));
        }
    }
    out
}

struct ModifierPoller {
    conn: RustConnection,
    shift_keys: Vec<u8>,
    ctrl_keys: Vec<u8>,
}

/// Poll interval for QueryKeymap round trips in the fallback. The router
/// core gates on the paste-arm, so extra transitions are harmless; faster
/// sampling only shortens the release→paste latency.
const POLL_INTERVAL: std::time::Duration = std::time::Duration::from_millis(15);

impl ModifierPoller {
    fn open() -> Result<Self, String> {
        let (conn, _) = x11rb::connect(None).map_err(|e| format!("x connect: {e}"))?;
        let reply = conn
            .get_modifier_mapping()
            .map_err(|e| format!("modifier mapping: {e}"))?
            .reply()
            .map_err(|e| format!("modifier mapping reply: {e}"))?;
        let per = reply.keycodes_per_modifier() as usize;
        if per == 0 {
            return Err("empty modifier mapping".into());
        }
        let map = reply.keycodes;
        Ok(ModifierPoller {
            conn,
            shift_keys: modifier_keycodes(&map, per, 0),
            ctrl_keys: modifier_keycodes(&map, per, 2),
        })
    }

    fn snapshot(&self) -> Result<[(TrackedModifier, bool); 2], String> {
        let keymap: [u8; 32] = self
            .conn
            .query_keymap()
            .map_err(|e| format!("query keymap: {e}"))?
            .reply()
            .map_err(|e| format!("keymap reply: {e}"))?
            .keys;
        Ok([
            (
                TrackedModifier::Shift,
                keycodes_held(&keymap, &self.shift_keys),
            ),
            (
                TrackedModifier::Ctrl,
                keycodes_held(&keymap, &self.ctrl_keys),
            ),
        ])
    }

    fn run(self, forward: Box<dyn Fn(KeyEvent) + Send>) {
        let mut prev: [(TrackedModifier, bool); 2] = match self.snapshot() {
            Ok(state) => state,
            Err(e) => {
                log::warn!("x11 poller: first keymap read failed: {e}");
                return;
            }
        };
        loop {
            std::thread::sleep(POLL_INTERVAL);
            match self.snapshot() {
                Ok(now) => {
                    for (modifier, is_press) in transitions(&prev, &now) {
                        forward(KeyEvent {
                            is_press,
                            vk: modifier.vk(),
                        });
                    }
                    prev = now;
                }
                Err(e) => {
                    log::warn!("x11 poller stopping: {e}");
                    return;
                }
            }
        }
    }
}

// ── tests: the pure pieces of both adapters ──────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use vkc as K;

    #[test]
    fn policy_only_trusts_a_published_available_verdict() {
        // The #311 seam: the bezel unfocusses its webview whenever the
        // policy claims the stream owns keys, so an unpublished (Pending)
        // or negative verdict must keep the old focused-webview model —
        // the policy reads the stream's own verdict, never a second
        // probe.
        RecordVerdict::Pending.store();
        assert!(!skip_shortcuts_when_visible());
        RecordVerdict::Unavailable.store();
        assert!(!skip_shortcuts_when_visible());
        RecordVerdict::Available.store();
        assert!(skip_shortcuts_when_visible());
        // Leave the default verdict — later tests expect a clean slate.
        RecordVerdict::Pending.store();
    }

    #[test]
    fn keysym_table_covers_the_router_grammar() {
        assert_eq!(keysym_to_vk(0xff1b), Some(K::ESC));
        assert_eq!(keysym_to_vk(0xff09), Some(K::TAB));
        assert_eq!(keysym_to_vk(0xfe20), Some(K::TAB)); // ISO_Left_Tab
        assert_eq!(keysym_to_vk(0xff0d), Some(K::RETURN));
        assert_eq!(keysym_to_vk(0xff8d), Some(K::RETURN)); // KP_Enter
        assert_eq!(keysym_to_vk(0x20), Some(K::SPACE));
        assert_eq!(keysym_to_vk(0xff51), Some(K::LEFT));
        assert_eq!(keysym_to_vk(0xff54), Some(K::DOWN));
        assert_eq!(keysym_to_vk(0xffe1), Some(K::SHIFT_L));
        assert_eq!(keysym_to_vk(0xffe4), Some(K::CTRL_L));
        assert_eq!(keysym_to_vk(0xffea), Some(K::ALT_L));
        assert_eq!(keysym_to_vk(0xffec), Some(K::LWIN));
        // letters (lower-case level 0) map to the VK range
        assert_eq!(keysym_to_vk(0x61), Some(K::A)); // 'a'
        assert_eq!(keysym_to_vk(0x7a), Some(K::Z)); // 'z'
        // digits
        assert_eq!(keysym_to_vk(0x31), Some(K::N0 + 1));
        // keypad digits
        assert_eq!(keysym_to_vk(0xffb3), Some(K::N0 + 3));
        // unknown stays None
        assert_eq!(keysym_to_vk(0x1234), None);
    }

    #[test]
    fn held_detects_bit_by_keycode() {
        // Keycode 37 = Control_L on the standard xkeyboard-config map.
        let mut press = [0u8; 32];
        press[37 / 8] |= 1 << (37 % 8);
        assert!(keycodes_held(&press, &[37]));
        assert!(keycodes_held(&press, &[38, 37]));
        assert!(!keycodes_held(&[0u8; 32], &[37]));
        assert!(!keycodes_held(&[0u8; 32], &[]));
    }

    #[test]
    fn modifier_keycode_column_selects_the_right_modifiers() {
        // xkeyboard-config standard map: 6 codes per modifier; column 0 =
        // Shift (keycodes 50, 62, …), column 2 = Control (37, 105).
        let mut map = vec![0u8; 48];
        map[0] = 50;
        map[1] = 62;
        map[12] = 37; // column 2 × 6
        map[13] = 105;
        assert_eq!(modifier_keycodes(&map, 6, 0), vec![50, 62]);
        assert_eq!(modifier_keycodes(&map, 6, 2), vec![37, 105]);
        let mut sparse = vec![0u8; 48];
        sparse[12] = 37;
        assert_eq!(modifier_keycodes(&sparse, 6, 2), vec![37]);
    }

    #[test]
    fn transitions_emit_each_direction_once() {
        let ctrl = TrackedModifier::Ctrl;
        let shift = TrackedModifier::Shift;
        let idle = vec![(shift, false), (ctrl, false)];
        let chord = vec![(shift, true), (ctrl, true)];
        let after = vec![(shift, true), (ctrl, false)];

        assert_eq!(
            transitions(&idle, &chord),
            vec![(shift, true), (ctrl, true)]
        );
        assert_eq!(transitions(&chord, &after), vec![(ctrl, false)]);
        assert!(transitions(&idle, &idle).is_empty());
    }

    #[test]
    fn record_stream_forwards_mapped_keycodes() {
        let mut table = Keymap {
            table: std::collections::HashMap::new(),
        };
        table.table.insert(37, K::CTRL_L);
        table.table.insert(54, K::A);
        let seen: std::sync::Arc<std::sync::Mutex<Vec<KeyEvent>>> =
            std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let fwd: Box<dyn Fn(KeyEvent) + Send> = {
            let seen = seen.clone();
            Box::new(move |e: KeyEvent| seen.lock().unwrap().push(e))
        };
        // A raw record chunk: the full 32-byte core event layout — byte 0
        // is the event type, byte 1 the keycode (detail).
        let mut raw = vec![0u8; 32];
        raw[0] = xproto::KEY_PRESS_EVENT;
        raw[1] = 54;
        XRecordStream::parse_event(&fwd, &raw, &table);
        let got = seen.lock().unwrap();
        assert_eq!(got.len(), 1);
        assert!(got[0].is_press);
        assert_eq!(got[0].vk, K::A);
        drop(got);
        seen.lock().unwrap().clear();
        let mut raw2 = raw.clone();
        raw2[1] = 99;
        XRecordStream::parse_event(&fwd, &raw2, &table);
        assert!(seen.lock().unwrap().is_empty());
        raw2[0] = 0xff;
        XRecordStream::parse_event(&fwd, &raw2, &table);
        assert!(seen.lock().unwrap().is_empty());
    }

    #[test]
    fn vk_aliases_share_router_identities() {
        // Both L/R spellings collapse in the router adapter; the vk space
        // only needs the left value to be stable.
        assert_eq!(TrackedModifier::Ctrl.vk(), K::CTRL_L);
        assert_eq!(TrackedModifier::Shift.vk(), K::SHIFT_L);
    }
}
