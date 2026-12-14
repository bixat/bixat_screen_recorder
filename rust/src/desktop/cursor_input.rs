//! Plain-Rust parts of the Windows and X11 input trackers
//! (`windows/cursor.rs`, `linux/x11_cursor.rs`): normalizing a pointer
//! position to the recorded monitor, and the OS cursor → [`CursorKind`]
//! tables. Compiled on every OS so their tests run on any host.

use super::cursor_track::CursorKind;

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
}
