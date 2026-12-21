//! Plain-Rust parts of the Windows and X11 input trackers
//! (`windows/cursor.rs`, `linux/x11_cursor.rs`): normalizing a pointer
//! position to the recorded monitor, and the OS cursor → [`CursorKind`]
//! tables. Compiled on every OS so their tests run on any host.

use super::cursor_track::{CursorKind, Mod};

/// Whether a key press may be recorded: only shortcuts, never typed text.
/// True iff ctrl, alt or cmd is held, or the key is Esc or F1–F24. Plain
/// characters, Shift-only characters and Enter/Tab/arrows/Backspace/Delete
/// alone are dropped: shown alone they are noise, and they would reveal a
/// password's length. Every backend applies this at its hook, before
/// anything is queued or written. The macOS `keepKey` matches it.
pub(crate) fn keep_key(key: &str, mods: &[Mod]) -> bool {
    mods.iter()
        .any(|m| matches!(m, Mod::Ctrl | Mod::Alt | Mod::Cmd))
        || key == "Esc"
        || key.strip_prefix('F').is_some_and(|n| {
            n.bytes().all(|b| b.is_ascii_digit()) && matches!(n.parse::<u8>(), Ok(1..=24))
        })
}

/// The modifiers that are held, in track order (ctrl, alt, shift, cmd).
#[cfg_attr(not(any(target_os = "windows", target_os = "linux")), allow(dead_code))]
pub(crate) fn mods_from(ctrl: bool, alt: bool, shift: bool, cmd: bool) -> Vec<Mod> {
    [
        (ctrl, Mod::Ctrl),
        (alt, Mod::Alt),
        (shift, Mod::Shift),
        (cmd, Mod::Cmd),
    ]
    .into_iter()
    .filter_map(|(held, m)| held.then_some(m))
    .collect()
}

/// Ctrl + Alt without Win: how Windows reports AltGr, which types
/// characters on many layouts (`@`, `€`). Such a press is not a shortcut
/// and is dropped, so a password typed with AltGr is never recorded.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) fn is_altgr_like(mods: &[Mod]) -> bool {
    mods.contains(&Mod::Ctrl) && mods.contains(&Mod::Alt) && !mods.contains(&Mod::Cmd)
}

/// The track's name for a Windows virtual-key code; `None` for modifiers
/// and keys without a name.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) fn windows_key_name(vk: u32) -> Option<String> {
    let name = match vk {
        0x30..=0x39 | 0x41..=0x5A => return Some(char::from(vk as u8).to_string()),
        0x1B => "Esc",
        0x0D => "Enter",
        0x09 => "Tab",
        0x20 => "Space",
        0x08 => "Backspace",
        0x2E => "Delete",
        0x25 => "Left",
        0x26 => "Up",
        0x27 => "Right",
        0x28 => "Down",
        0x70..=0x87 => return Some(format!("F{}", vk - 0x6F)),
        0xBA => ";",
        0xBB => "=",
        0xBC => ",",
        0xBD => "-",
        0xBE => ".",
        0xBF => "/",
        0xC0 => "`",
        0xDB => "[",
        0xDC => "\\",
        0xDD => "]",
        0xDE => "'",
        _ => return None,
    };
    Some(name.to_string())
}

/// The track's name for an X11 keysym (the unshifted one of the key);
/// `None` for modifiers, no symbol and non-ASCII keys.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn x11_key_name(keysym: u32) -> Option<String> {
    let name = match keysym {
        0x20 => "Space",
        0x61..=0x7a => return Some(char::from(keysym as u8).to_ascii_uppercase().to_string()),
        0x21..=0x7e => return Some(char::from(keysym as u8).to_string()),
        0xff1b => "Esc",
        0xff0d | 0xff8d => "Enter",
        0xff09 => "Tab",
        0xff08 => "Backspace",
        0xffff => "Delete",
        0xff51 => "Left",
        0xff52 => "Up",
        0xff53 => "Right",
        0xff54 => "Down",
        0xffbe..=0xffd5 => return Some(format!("F{}", keysym - 0xffbd)),
        _ => return None,
    };
    Some(name.to_string())
}

/// A modifier key as the X11 keysym says (left or right variant).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn x11_modifier(keysym: u32) -> Option<Mod> {
    match keysym {
        0xffe3 | 0xffe4 => Some(Mod::Ctrl),  // Control_L/R
        0xffe7..=0xffea => Some(Mod::Alt),   // Alt_L/R, Meta_L/R
        0xffe1 | 0xffe2 => Some(Mod::Shift), // Shift_L/R
        0xffeb | 0xffec => Some(Mod::Cmd),   // Super_L/R
        _ => None,
    }
}

/// The modifiers the X11 tracker sees held, from raw key press/release
/// events (not from the server's state at processing time, which can be
/// later than the press: a letter typed just before Ctrl must not look like
/// Ctrl+letter). Left and right variants are counted per key.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
#[derive(Debug, Default)]
pub(crate) struct X11Modifiers {
    /// Held modifier keycodes with their modifier.
    held: Vec<(u32, Mod)>,
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
impl X11Modifiers {
    /// A raw press (`down`) or release of `keycode`, whose unshifted keysym
    /// is `keysym`. Non-modifier keys change nothing.
    pub(crate) fn update(&mut self, keycode: u32, keysym: u32, down: bool) {
        self.held.retain(|(k, _)| *k != keycode);
        if down {
            if let Some(m) = x11_modifier(keysym) {
                self.held.push((keycode, m));
            }
        }
    }

    /// Forgets everything (the keyboard mapping changed, focus was lost).
    pub(crate) fn clear(&mut self) {
        self.held.clear();
    }

    pub(crate) fn mods(&self) -> Vec<Mod> {
        let has = |m| self.held.iter().any(|(_, h)| *h == m);
        mods_from(
            has(Mod::Ctrl),
            has(Mod::Alt),
            has(Mod::Shift),
            has(Mod::Cmd),
        )
    }
}

/// The tracked modifiers that the server's live modifier mask (the
/// `query_pointer` state: Shift 0x01, Control 0x04, Mod1/Alt 0x08, Mod4/Super
/// 0x40) also shows held. A missed raw release (VT switch, screen lock)
/// leaves a modifier stuck in [`X11Modifiers`]; the intersection keeps it
/// from turning later plain letters into shortcuts.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn confirm_mods(tracked: &[Mod], live_mask: u16) -> Vec<Mod> {
    tracked
        .iter()
        .copied()
        .filter(|m| {
            let bit = match m {
                Mod::Shift => 0x01,
                Mod::Ctrl => 0x04,
                Mod::Alt => 0x08,
                Mod::Cmd => 0x40,
            };
            live_mask & bit != 0
        })
        .collect()
}

/// The keysym of `keycode` in a core keyboard mapping (`min` is the first
/// keycode, `per` the keysyms per keycode): the first, unshifted, entry.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn keysym_for(keycode: u32, min: u8, per: usize, keysyms: &[u32]) -> Option<u32> {
    let index = usize::try_from(keycode)
        .ok()?
        .checked_sub(usize::from(min))?
        .checked_mul(per)?;
    keysyms.get(index).copied()
}

/// A monitor in the pointer's coordinate space (Windows: physical pixels of
/// the virtual screen; X11: root-window pixels).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct MonitorRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// `(px, py)` relative to `monitor`: 0–1 inside it, top-left origin, not
/// clamped (outside the monitor gives < 0 or > 1).
pub(crate) fn normalize(px: f64, py: f64, monitor: MonitorRect) -> (f64, f64) {
    (
        (px - monitor.x) / monitor.width,
        (py - monitor.y) / monitor.height,
    )
}

/// The kind for an X cursor name (the XFixes name Xcursor gives the cursors
/// it loads from the theme: the X11 core names and the CSS names). Unknown
/// or unnamed cursors are arrows.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn x11_kind(name: &str) -> CursorKind {
    match name {
        "xterm" | "text" | "ibeam" => CursorKind::IBeam,
        "hand2" | "hand1" | "pointer" | "pointing_hand" => CursorKind::PointingHand,
        "crosshair" | "cross" | "tcross" => CursorKind::Crosshair,
        "sb_h_double_arrow" | "ew-resize" | "col-resize" | "h_double_arrow" => {
            CursorKind::ResizeLeftRight
        }
        "sb_v_double_arrow" | "ns-resize" | "row-resize" | "v_double_arrow" => {
            CursorKind::ResizeUpDown
        }
        "grabbing" | "closedhand" | "fleur" | "dnd-move" => CursorKind::ClosedHand,
        // "left_ptr", "default", "arrow", "top_left_arrow", "" and the rest.
        _ => CursorKind::Arrow,
    }
}

/// Windows system cursor ids (`IDC_*`) and their kinds. Windows has no
/// closed-hand system cursor; apps that show one draw their own (an arrow
/// here).
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) const WINDOWS_SYSTEM_CURSORS: [(u16, CursorKind); 6] = [
    (32512, CursorKind::Arrow),           // IDC_ARROW
    (32513, CursorKind::IBeam),           // IDC_IBEAM
    (32515, CursorKind::Crosshair),       // IDC_CROSS
    (32644, CursorKind::ResizeLeftRight), // IDC_SIZEWE
    (32645, CursorKind::ResizeUpDown),    // IDC_SIZENS
    (32649, CursorKind::PointingHand),    // IDC_HAND
];

/// Maps the `HCURSOR` that `GetCursorInfo` reports to a kind. System
/// cursors are shared handles, so the handle `LoadCursorW(NULL, IDC_*)`
/// returns is the one apps show.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) struct WindowsCursorKinds {
    handles: Vec<(isize, CursorKind)>,
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
impl WindowsCursorKinds {
    /// `load` returns the handle of a system cursor id (0 if it has none).
    pub(crate) fn new(load: impl Fn(u16) -> isize) -> Self {
        let handles = WINDOWS_SYSTEM_CURSORS
            .iter()
            .filter_map(|&(id, kind)| {
                let handle = load(id);
                (handle != 0).then_some((handle, kind))
            })
            .collect();
        Self { handles }
    }

    /// Unknown handles (app cursors, a hidden cursor) are arrows.
    pub(crate) fn kind(&self, handle: isize) -> CursorKind {
        self.handles
            .iter()
            .find(|(h, _)| *h == handle && handle != 0)
            .map_or(CursorKind::Arrow, |(_, kind)| *kind)
    }
}

/// Whether the click tracker logs a click. With `exclude_own_windows`, a
/// click on one of this process's windows (kept out of the video) is
/// skipped. `owner_at_click` returns the process that owns the top-level
/// window under the click; it is only asked when windows are excluded.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) fn keep_click(
    exclude_own_windows: bool,
    own_pid: u32,
    owner_at_click: impl FnOnce() -> Option<u32>,
) -> bool {
    !exclude_own_windows || owner_at_click() != Some(own_pid)
}

/// A click as the Windows mouse hook saw it: its time and position in
/// pointer pixels. The hook only queues these; [`drain_clicks`] decides
/// and writes them off the hook.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct RawClick {
    pub host_t: f64,
    pub px: f64,
    pub py: f64,
    pub button: u8,
}

/// Writes queued clicks in order with their own times, normalized to
/// `monitor`, skipping those [`keep_click`] rejects. `owner_at(px, py)` is
/// the process owning the top-level window there.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) fn drain_clicks(
    clicks: impl IntoIterator<Item = RawClick>,
    exclude_own_windows: bool,
    own_pid: u32,
    mut owner_at: impl FnMut(f64, f64) -> Option<u32>,
    monitor: MonitorRect,
    mut write: impl FnMut(f64, f64, f64, u8),
) {
    for c in clicks {
        if keep_click(exclude_own_windows, own_pid, || owner_at(c.px, c.py)) {
            let (x, y) = normalize(c.px, c.py, monitor);
            write(c.host_t, x, y, c.button);
        }
    }
}

/// An X button number as the track's `b`: 0 left, 1 right, 2 middle.
/// Buttons 4–7 are the wheel and 8/9 the side buttons: `None`.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn x11_button(detail: u32) -> Option<u8> {
    match detail {
        1 => Some(0),
        3 => Some(1),
        2 => Some(2),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f64, y: f64, width: f64, height: f64) -> MonitorRect {
        MonitorRect {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn normalize_is_relative_to_the_monitor() {
        assert_eq!(
            normalize(2880.0, 540.0, rect(1920.0, 0.0, 1920.0, 1080.0)),
            (0.5, 0.5)
        );
        assert_eq!(
            normalize(1920.0, 0.0, rect(1920.0, 0.0, 1920.0, 1080.0)),
            (0.0, 0.0)
        );
        // Outside the monitor (on the primary to its left): not clamped.
        let (x, y) = normalize(960.0, 1350.0, rect(1920.0, 0.0, 1920.0, 1080.0));
        assert_eq!((x, y), (-0.5, 1.25));
    }

    #[test]
    fn dpi_scaled_monitor_normalizes() {
        // A 4K monitor at 150 % right of a 2560×1440 one at 100 %. Its
        // physical rect is 3840×2160 at x = 2560 (logical 2560×1440). The
        // pointer is in physical pixels too, so the middle is (0.5, 0.5).
        let physical = rect(2560.0, 0.0, 3840.0, 2160.0);
        assert_eq!(normalize(2560.0 + 1920.0, 1080.0, physical), (0.5, 0.5));
        assert_eq!(normalize(2560.0 + 3840.0, 2160.0, physical), (1.0, 1.0));
        // Mixing in the logical size would put it outside the monitor.
        let logical = rect(2560.0, 0.0, 2560.0, 1440.0);
        assert_eq!(normalize(2560.0 + 1920.0, 1080.0, logical), (0.75, 0.75));
    }

    #[test]
    fn x11_cursor_names_map_to_kinds() {
        let cases = [
            ("left_ptr", CursorKind::Arrow),
            ("default", CursorKind::Arrow),
            ("xterm", CursorKind::IBeam),
            ("text", CursorKind::IBeam),
            ("hand2", CursorKind::PointingHand),
            ("pointer", CursorKind::PointingHand),
            ("crosshair", CursorKind::Crosshair),
            ("sb_h_double_arrow", CursorKind::ResizeLeftRight),
            ("ew-resize", CursorKind::ResizeLeftRight),
            ("sb_v_double_arrow", CursorKind::ResizeUpDown),
            ("ns-resize", CursorKind::ResizeUpDown),
            ("grabbing", CursorKind::ClosedHand),
            ("closedhand", CursorKind::ClosedHand),
            ("", CursorKind::Arrow),
            ("watch", CursorKind::Arrow),
        ];
        for (name, kind) in cases {
            assert_eq!(x11_kind(name), kind, "{name:?}");
        }
    }

    #[test]
    fn windows_cursor_handles_map_to_kinds() {
        // Fake handles: 1000 + id; IDC_CROSS can't be loaded.
        let kinds = WindowsCursorKinds::new(|id| if id == 32515 { 0 } else { 1000 + id as isize });
        assert_eq!(kinds.kind(1000 + 32512), CursorKind::Arrow);
        assert_eq!(kinds.kind(1000 + 32513), CursorKind::IBeam);
        assert_eq!(kinds.kind(1000 + 32649), CursorKind::PointingHand);
        assert_eq!(kinds.kind(1000 + 32644), CursorKind::ResizeLeftRight);
        assert_eq!(kinds.kind(1000 + 32645), CursorKind::ResizeUpDown);
        // Not loaded, an app's own cursor, no cursor: arrows.
        assert_eq!(kinds.kind(1000 + 32515), CursorKind::Arrow);
        assert_eq!(kinds.kind(0xdead), CursorKind::Arrow);
        assert_eq!(kinds.kind(0), CursorKind::Arrow);
    }

    #[test]
    fn clicks_on_own_windows_are_skipped_only_when_excluded() {
        // Not excluded: kept, without looking up the window.
        assert!(keep_click(false, 7, || panic!("no lookup needed")));
        // Excluded: this process's window is skipped, others are kept.
        assert!(!keep_click(true, 7, || Some(7)));
        assert!(keep_click(true, 7, || Some(8)));
        // No window under the click (or no owner): kept.
        assert!(keep_click(true, 7, || None));
    }

    #[test]
    fn queued_clicks_keep_their_times_and_order_and_own_ones_drop() {
        let (tx, rx) = std::sync::mpsc::sync_channel::<RawClick>(8);
        let click = |host_t, px, py, button| RawClick {
            host_t,
            px,
            py,
            button,
        };
        tx.try_send(click(10.001, 1920.0, 0.0, 0)).unwrap();
        tx.try_send(click(10.002, 2000.0, 100.0, 1)).unwrap(); // on our window
        tx.try_send(click(10.003, 2880.0, 540.0, 2)).unwrap();
        let monitor = rect(1920.0, 0.0, 1920.0, 1080.0);
        // This process (pid 7) owns the window at (2000, 100).
        let owner = |px: f64, py: f64| Some(if (px, py) == (2000.0, 100.0) { 7 } else { 9 });

        let mut written = Vec::new();
        drain_clicks(rx.try_iter(), true, 7, owner, monitor, |t, x, y, b| {
            written.push((t, x, y, b))
        });
        assert_eq!(written, [(10.001, 0.0, 0.0, 0), (10.003, 0.5, 0.5, 2)]);

        // Without exclusion every click is written.
        tx.try_send(click(11.0, 2000.0, 100.0, 1)).unwrap();
        let mut written = Vec::new();
        drain_clicks(
            rx.try_iter(),
            false,
            7,
            |_, _| panic!("no lookup needed"),
            monitor,
            |t, x, y, b| written.push((t, x, y, b)),
        );
        assert_eq!(written.len(), 1);
        assert_eq!(written[0].0, 11.0);
        assert_eq!(written[0].3, 1);
    }

    #[test]
    fn mouse_buttons_map_to_track_buttons() {
        assert_eq!(x11_button(1), Some(0));
        assert_eq!(x11_button(3), Some(1));
        assert_eq!(x11_button(2), Some(2));
        for wheel_or_side in [4, 5, 6, 7, 8, 9] {
            assert_eq!(x11_button(wheel_or_side), None);
        }
    }

    #[test]
    fn plain_letters_are_dropped() {
        for key in ["A", "K", "Z", "0", "9", "Space", ",", "/"] {
            assert!(!keep_key(key, &[]), "{key}");
        }
    }

    #[test]
    fn shift_only_is_dropped() {
        for key in ["A", "1", ";", "Space", "Tab"] {
            assert!(!keep_key(key, &[Mod::Shift]), "{key}");
        }
    }

    #[test]
    fn enter_alone_is_dropped() {
        for key in [
            "Enter",
            "Tab",
            "Backspace",
            "Delete",
            "Up",
            "Down",
            "Left",
            "Right",
        ] {
            assert!(!keep_key(key, &[]), "{key}");
            assert!(!keep_key(key, &[Mod::Shift]), "shift {key}");
        }
    }

    #[test]
    fn cmd_k_is_kept() {
        assert!(keep_key("K", &[Mod::Cmd]));
        assert!(keep_key("K", &[Mod::Shift, Mod::Cmd]));
        assert!(keep_key("C", &[Mod::Ctrl]));
        assert!(keep_key("Tab", &[Mod::Alt]));
        assert!(keep_key("Left", &[Mod::Cmd]));
    }

    #[test]
    fn esc_and_f5_alone_are_kept() {
        for key in ["Esc", "F1", "F5", "F12", "F24"] {
            assert!(keep_key(key, &[]), "{key}");
        }
        // Not function keys.
        for key in ["F", "F0", "F25", "F5x", "f5"] {
            assert!(!keep_key(key, &[]), "{key}");
        }
    }

    #[test]
    fn windows_virtual_keys_have_names() {
        assert_eq!(windows_key_name(0x4B), Some("K".into()));
        assert_eq!(windows_key_name(0x35), Some("5".into()));
        assert_eq!(windows_key_name(0x1B), Some("Esc".into()));
        assert_eq!(windows_key_name(0x0D), Some("Enter".into()));
        assert_eq!(windows_key_name(0x20), Some("Space".into()));
        assert_eq!(windows_key_name(0x25), Some("Left".into()));
        assert_eq!(windows_key_name(0x28), Some("Down".into()));
        assert_eq!(windows_key_name(0x74), Some("F5".into()));
        assert_eq!(windows_key_name(0x87), Some("F24".into()));
        assert_eq!(windows_key_name(0xBC), Some(",".into()));
        assert_eq!(windows_key_name(0xDE), Some("'".into()));
        // Modifiers alone, unknown keys.
        assert_eq!(windows_key_name(0x11), None);
        assert_eq!(windows_key_name(0x5B), None);
        assert_eq!(windows_key_name(0xFF), None);
    }

    #[test]
    fn x11_keysyms_have_names() {
        assert_eq!(x11_key_name(0x6b), Some("K".into())); // k
        assert_eq!(x11_key_name(0x4b), Some("K".into())); // K
        assert_eq!(x11_key_name(0x35), Some("5".into()));
        assert_eq!(x11_key_name(0x20), Some("Space".into()));
        assert_eq!(x11_key_name(0x2c), Some(",".into()));
        assert_eq!(x11_key_name(0xff1b), Some("Esc".into()));
        assert_eq!(x11_key_name(0xff0d), Some("Enter".into()));
        assert_eq!(x11_key_name(0xff8d), Some("Enter".into()));
        assert_eq!(x11_key_name(0xff09), Some("Tab".into()));
        assert_eq!(x11_key_name(0xff08), Some("Backspace".into()));
        assert_eq!(x11_key_name(0xffff), Some("Delete".into()));
        assert_eq!(x11_key_name(0xff51), Some("Left".into()));
        assert_eq!(x11_key_name(0xff54), Some("Down".into()));
        assert_eq!(x11_key_name(0xffbe), Some("F1".into()));
        assert_eq!(x11_key_name(0xffd5), Some("F24".into()));
        // Shift_L, Control_L, Super_L, NoSymbol, a non-ASCII letter.
        for sym in [0xffe1, 0xffe3, 0xffeb, 0, 0xe9] {
            assert_eq!(x11_key_name(sym), None, "{sym:#x}");
        }
    }

    #[test]
    fn altgr_like_chords_are_recognised() {
        assert!(is_altgr_like(&[Mod::Ctrl, Mod::Alt]));
        assert!(is_altgr_like(&[Mod::Ctrl, Mod::Alt, Mod::Shift]));
        assert!(!is_altgr_like(&[Mod::Ctrl]));
        assert!(!is_altgr_like(&[Mod::Alt]));
        assert!(!is_altgr_like(&[Mod::Ctrl, Mod::Alt, Mod::Cmd]));
    }

    #[test]
    fn mods_are_ordered() {
        assert_eq!(
            mods_from(true, true, true, true),
            [Mod::Ctrl, Mod::Alt, Mod::Shift, Mod::Cmd]
        );
        assert_eq!(mods_from(false, false, true, true), [Mod::Shift, Mod::Cmd]);
        assert!(mods_from(false, false, false, false).is_empty());
    }

    #[test]
    fn x11_modifiers_follow_raw_presses_and_releases() {
        let mut m = X11Modifiers::default();
        assert!(m.mods().is_empty());
        // Ctrl_L (keycode 37) down: a letter pressed before it saw no mods.
        m.update(37, 0xffe3, true);
        assert_eq!(m.mods(), [Mod::Ctrl]);
        m.update(50, 0xffe1, true); // Shift_L
        m.update(133, 0xffeb, true); // Super_L
        assert_eq!(m.mods(), [Mod::Ctrl, Mod::Shift, Mod::Cmd]);
        // A letter press changes nothing.
        m.update(40, 0x64, true);
        assert_eq!(m.mods(), [Mod::Ctrl, Mod::Shift, Mod::Cmd]);
        m.update(37, 0xffe3, false);
        assert_eq!(m.mods(), [Mod::Shift, Mod::Cmd]);
        // Both Alts: still held until both are released.
        m.update(64, 0xffe9, true);
        m.update(108, 0xffea, true);
        m.update(64, 0xffe9, false);
        assert_eq!(m.mods(), [Mod::Alt, Mod::Shift, Mod::Cmd]);
        m.update(108, 0xffea, false);
        assert_eq!(m.mods(), [Mod::Shift, Mod::Cmd]);
        m.clear();
        assert!(m.mods().is_empty());
    }

    #[test]
    fn keysym_lookup_indexes_by_keycode() {
        // Keycodes 8.. with 2 keysyms each.
        let syms = [0x61, 0x41, 0x62, 0x42, 0x63, 0x43];
        assert_eq!(keysym_for(8, 8, 2, &syms), Some(0x61));
        assert_eq!(keysym_for(9, 8, 2, &syms), Some(0x62));
        assert_eq!(keysym_for(10, 8, 2, &syms), Some(0x63));
        assert_eq!(keysym_for(11, 8, 2, &syms), None);
        assert_eq!(keysym_for(7, 8, 2, &syms), None);
        assert_eq!(keysym_for(8, 8, 0, &syms), Some(0x61));
    }

    #[test]
    fn stuck_tracked_modifiers_are_dropped_by_the_live_mask() {
        // Tracked ctrl (its release was missed), live mask without ctrl.
        assert!(confirm_mods(&[Mod::Ctrl], 0).is_empty());
        assert!(!keep_key("H", &confirm_mods(&[Mod::Ctrl], 0x01)));
        // Both agree: kept, in order.
        assert_eq!(
            confirm_mods(&[Mod::Ctrl, Mod::Shift, Mod::Cmd], 0x01 | 0x04 | 0x40),
            [Mod::Ctrl, Mod::Shift, Mod::Cmd]
        );
        // Live-only modifiers (not tracked) are not added.
        assert_eq!(confirm_mods(&[Mod::Alt], 0x04 | 0x08), [Mod::Alt]);
        assert!(confirm_mods(&[], 0xff).is_empty());
    }
}
