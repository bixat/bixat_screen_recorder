//! X11 displays: XRandR monitors and the `ximagesrc` crop for one of them.

use x11rb::connection::Connection;
use x11rb::protocol::randr::ConnectionExt as _;
use x11rb::protocol::xproto::ConnectionExt as _;

/// One XRandR monitor, in root-window coordinates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Monitor {
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub primary: bool,
}

/// Primary first, the others in the server's order. `DisplayInfo.id` is the
/// index in this list.
pub(crate) fn ordered(mut monitors: Vec<Monitor>) -> Vec<Monitor> {
    if let Some(i) = monitors.iter().position(|m| m.primary) {
        let primary = monitors.remove(i);
        monitors.insert(0, primary);
    }
    monitors
}

/// The X screen of `$DISPLAY`: its monitors ([`ordered`]) and the root
/// window size. Without RandR monitors the whole root window is one monitor.
pub(crate) fn screen() -> anyhow::Result<(Vec<Monitor>, u32, u32)> {
    let (conn, screen_num) = x11rb::connect(None)?;
    let root = &conn.setup().roots[screen_num];
    let (root_w, root_h) = (
        u32::from(root.width_in_pixels),
        u32::from(root.height_in_pixels),
    );
    let mut monitors = Vec::new();
    if let Ok(reply) = conn
        .randr_get_monitors(root.root, true)
        .map_err(anyhow::Error::from)
        .and_then(|c| c.reply().map_err(anyhow::Error::from))
    {
        for m in reply.monitors {
            let name = conn
                .get_atom_name(m.name)
                .ok()
                .and_then(|c| c.reply().ok())
                .map(|r| String::from_utf8_lossy(&r.name).into_owned())
                .unwrap_or_default();
            if m.width == 0 || m.height == 0 {
                continue;
            }
            monitors.push(Monitor {
                name,
                x: i32::from(m.x),
                y: i32::from(m.y),
                width: u32::from(m.width),
                height: u32::from(m.height),
                primary: m.primary,
            });
        }
    }
    if monitors.is_empty() {
        monitors.push(Monitor {
            name: "screen".into(),
            x: 0,
            y: 0,
            width: root_w,
            height: root_h,
            primary: true,
        });
    }
    Ok((ordered(monitors), root_w, root_h))
}

/// `ximagesrc` `(startx, starty, endx, endy)` for `m` (ends inclusive), cut
/// to an even width and height, and clipped to the root window.
pub(crate) fn crop(m: &Monitor, root_width: u32, root_height: u32) -> (u32, u32, u32, u32) {
    let clip = |start: i32, len: u32, max: u32| -> (u32, u32) {
        let s = start.clamp(0, max as i32) as u32;
        let e = (start as i64 + len as i64).clamp(0, max as i64) as u32;
        (s, (e.saturating_sub(s) & !1).max(2))
    };
    let (x, w) = clip(m.x, m.width, root_width);
    let (y, h) = clip(m.y, m.height, root_height);
    (x, y, x + w - 1, y + h - 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mon(name: &str, x: i32, y: i32, w: u32, h: u32, primary: bool) -> Monitor {
        Monitor {
            name: name.into(),
            x,
            y,
            width: w,
            height: h,
            primary,
        }
    }

    #[test]
    fn primary_comes_first() {
        let list = ordered(vec![
            mon("DP-1", 0, 0, 1280, 1024, false),
            mon("HDMI-1", 1280, 0, 1920, 1080, true),
            mon("DP-2", 3200, 0, 800, 600, false),
        ]);
        let names: Vec<_> = list.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(names, ["HDMI-1", "DP-1", "DP-2"]);
    }

    #[test]
    fn only_the_first_primary_moves() {
        let list = ordered(vec![
            mon("A", 0, 0, 100, 100, false),
            mon("B", 100, 0, 100, 100, true),
            mon("C", 200, 0, 100, 100, true),
        ]);
        let names: Vec<_> = list.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(names, ["B", "A", "C"]);
    }

    #[test]
    fn no_primary_keeps_server_order() {
        let list = ordered(vec![
            mon("A", 0, 0, 100, 100, false),
            mon("B", 100, 0, 100, 100, false),
        ]);
        assert_eq!(list[0].name, "A");
        assert_eq!(list[1].name, "B");
    }

    #[test]
    fn second_monitor_crop_is_its_geometry() {
        let list = ordered(vec![
            mon("A", 0, 0, 1280, 1080, true),
            mon("B", 1280, 0, 640, 480, false),
        ]);
        assert_eq!(crop(&list[1], 1920, 1080), (1280, 0, 1919, 479));
        assert_eq!(crop(&list[0], 1920, 1080), (0, 0, 1279, 1079));
    }

    #[test]
    fn odd_sizes_are_cut_to_even() {
        let m = mon("A", 10, 20, 1365, 767, true);
        assert_eq!(crop(&m, 2000, 2000), (10, 20, 10 + 1364 - 1, 20 + 766 - 1));
    }

    #[test]
    fn crop_is_clipped_to_the_root_window() {
        let m = mon("A", -100, 0, 1000, 800, true);
        assert_eq!(crop(&m, 800, 600), (0, 0, 799, 599));
    }
}
