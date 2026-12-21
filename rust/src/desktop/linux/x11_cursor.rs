//! Cursor and click tracking on X11 for the cursor track
//! (`cursor_track_path`), on its own X connection and thread:
//!
//! * Samples: `QueryPointer` at 120 Hz, normalized to the recorded area.
//! * Clicks: XInput2 raw button presses on the root window (every client's
//!   clicks, without grabbing anything). XInput 2.1+ is asked for: to 2.0
//!   clients the server sends raw events only while no client grabs the
//!   pointer, so clicks during window-manager focus clicks, menus and drags
//!   would be lost.
//! * Keys (`capture_keys`): XInput2 raw key presses on the same connection.
//!   The keysym of a key is its unshifted one (group 1, level 1 of the core
//!   keyboard mapping); modifiers come from the pointer query's mask. The
//!   privacy filter ([`keep_key`]) runs right here, before a press reaches
//!   the writer: typed characters are never queued or written.
//! * Kind: the XFixes cursor name (Xcursor names the theme cursors it
//!   loads), updated by XFixes cursor-change events.
//!
//! Times are `host_time_now()` (`CLOCK_MONOTONIC`) when the event is seen;
//! the writer makes them relative to the first frame.

use super::host_time_now;
use crate::desktop::common::pause::PauseClock;
use crate::desktop::cursor_input::{
    confirm_mods, keep_key, keysym_for, normalize, x11_button, x11_key_name, x11_kind, MonitorRect,
    X11Modifiers,
};
use crate::desktop::cursor_track::{CursorKind, CursorTrackWriter};
use std::collections::HashMap;
use std::os::fd::AsRawFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use x11rb::connection::Connection;
use x11rb::protocol::xfixes::{ConnectionExt as _, CursorNotifyMask};
use x11rb::protocol::xinput::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{Atom, ConnectionExt as _, Window};
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;

const SAMPLE_INTERVAL_SECS: f64 = 1.0 / 120.0;
/// The XInput version asked for; raw events during grabs need 2.1.
const XI_VERSION: (u16, u16) = (2, 2);
/// Lines reach the file at least this often while recording.
const FLUSH_INTERVAL_SECS: f64 = 1.0;

type SharedWriter = Arc<Mutex<CursorTrackWriter>>;

/// Tracks the pointer over `area` (root-window pixels) until
/// [`X11CursorTracker::stop`].
pub(crate) struct X11CursorTracker {
    writer: SharedWriter,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl X11CursorTracker {
    /// Creates the track at `path` and starts tracking.
    pub(crate) fn start(
        path: &str,
        area: MonitorRect,
        capture_keys: bool,
        pauses: Arc<PauseClock>,
    ) -> anyhow::Result<Self> {
        let writer: SharedWriter = Arc::new(Mutex::new(
            CursorTrackWriter::create(path)?.with_pauses(pauses),
        ));
        let (conn, screen) = x11rb::connect(None)?;
        let root = conn.setup().roots[screen].root;
        let input = Input::open(conn, root, capture_keys)?;
        let stop = Arc::new(AtomicBool::new(false));
        let thread = std::thread::Builder::new()
            .name("bixat-cursor".into())
            .spawn({
                let writer = writer.clone();
                let stop = stop.clone();
                move || input.run(&writer, area, &stop)
            })?;
        Ok(Self {
            writer,
            stop,
            thread: Some(thread),
        })
    }

    /// The first video frame's `CLOCK_MONOTONIC` time.
    pub(crate) fn set_first_frame(&self, host_t: f64) {
        if let Ok(mut w) = self.writer.lock() {
            w.set_first_frame(host_t);
        }
    }

    /// Stops the thread and flushes the file.
    pub(crate) fn stop(mut self) {
        self.shut_down();
    }

    fn shut_down(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        if let Ok(mut w) = self.writer.lock() {
            w.flush();
        }
    }
}

impl Drop for X11CursorTracker {
    fn drop(&mut self) {
        self.shut_down();
    }
}

/// The tracker's X connection, with the events it listens to selected.
struct Input {
    conn: RustConnection,
    root: Window,
    /// The XInput version the server agreed to, when it has XInput 2.
    xi_version: Option<(u16, u16)>,
    kind: CursorKind,
    atom_kinds: HashMap<Atom, CursorKind>,
    /// Raw key presses are selected: shortcuts are tracked.
    keys: bool,
    /// The core keyboard mapping: first keycode, keysyms per keycode and
    /// the keysyms.
    keymap: (u8, usize, Vec<u32>),
    /// Modifiers held, from raw key events.
    modifiers: X11Modifiers,
}

impl Input {
    fn open(conn: RustConnection, root: Window, capture_keys: bool) -> anyhow::Result<Self> {
        let mut input = Self {
            conn,
            root,
            xi_version: None,
            kind: CursorKind::Arrow,
            atom_kinds: HashMap::new(),
            keys: capture_keys,
            keymap: (0, 0, Vec::new()),
            modifiers: X11Modifiers::default(),
        };
        // Without XInput2 the track has no clicks; without XFixes every
        // sample is an arrow. Neither stops the recording.
        if let Err(e) = input.select_raw_clicks() {
            eprintln!("bixat_screen_recorder: no click tracking (XInput2): {e}");
            input.keys = false;
        }
        if input.keys {
            if let Err(e) = input.load_keymap() {
                eprintln!("bixat_screen_recorder: no shortcut capture: {e}");
                input.keys = false;
            }
        }
        if let Err(e) = input.select_cursor_changes() {
            eprintln!("bixat_screen_recorder: no cursor shapes (XFixes): {e}");
        }
        input.conn.flush()?;
        Ok(input)
    }

    fn select_raw_clicks(&mut self) -> anyhow::Result<()> {
        let reply = self
            .conn
            .xinput_xi_query_version(XI_VERSION.0, XI_VERSION.1)?
            .reply()?;
        let version = (reply.major_version, reply.minor_version);
        if version.0 < 2 {
            anyhow::bail!("server has XInput {}.{}", version.0, version.1);
        }
        if version < (2, 1) {
            eprintln!(
                "bixat_screen_recorder: the X server has XInput {}.{}; clicks while \
                 another client grabs the pointer are not tracked",
                version.0, version.1
            );
        }
        self.xi_version = Some(version);
        self.conn
            .xinput_xi_select_events(
                self.root,
                &[xinput::EventMask {
                    deviceid: xinput::Device::ALL_MASTER.into(),
                    mask: vec![if self.keys {
                        xinput::XIEventMask::RAW_BUTTON_PRESS
                            | xinput::XIEventMask::RAW_KEY_PRESS
                            | xinput::XIEventMask::RAW_KEY_RELEASE
                    } else {
                        xinput::XIEventMask::RAW_BUTTON_PRESS
                    }],
                }],
            )?
            .check()?;
        Ok(())
    }

    fn load_keymap(&mut self) -> anyhow::Result<()> {
        let setup = self.conn.setup();
        let (min, max) = (setup.min_keycode, setup.max_keycode);
        let reply = self
            .conn
            .get_keyboard_mapping(min, max - min + 1)?
            .reply()?;
        self.keymap = (min, usize::from(reply.keysyms_per_keycode), reply.keysyms);
        Ok(())
    }

    /// The unshifted keysym of `keycode`.
    fn keysym(&self, keycode: u32) -> Option<u32> {
        let (min, per, syms) = &self.keymap;
        keysym_for(keycode, *min, *per, syms)
    }

    fn select_cursor_changes(&mut self) -> anyhow::Result<()> {
        // Version 2 has cursor names.
        let version = self.conn.xfixes_query_version(5, 0)?.reply()?;
        if version.major_version < 2 {
            anyhow::bail!("server has XFixes {}", version.major_version);
        }
        self.conn
            .xfixes_select_cursor_input(self.root, CursorNotifyMask::DISPLAY_CURSOR)?
            .check()?;
        let current = self.conn.xfixes_get_cursor_image_and_name()?.reply()?;
        self.kind = x11_kind(&String::from_utf8_lossy(&current.name));
        Ok(())
    }

    fn kind_of(&mut self, name: Atom) -> CursorKind {
        if name == x11rb::NONE {
            return CursorKind::Arrow;
        }
        if let Some(kind) = self.atom_kinds.get(&name) {
            return *kind;
        }
        let kind = self
            .conn
            .get_atom_name(name)
            .ok()
            .and_then(|c| c.reply().ok())
            .map_or(CursorKind::Arrow, |r| {
                x11_kind(&String::from_utf8_lossy(&r.name))
            });
        self.atom_kinds.insert(name, kind);
        kind
    }

    /// The pointer in `area`'s normalized coordinates.
    fn pointer(&self, area: MonitorRect) -> Option<(f64, f64)> {
        let reply = self.conn.query_pointer(self.root).ok()?.reply().ok()?;
        Some(normalize(
            f64::from(reply.root_x),
            f64::from(reply.root_y),
            area,
        ))
    }

    /// A raw key press: updates the held modifiers, then writes the press
    /// if it is a shortcut. The filter runs before the writer sees the key.
    /// Modifiers come from the raw events seen so far, never from the
    /// server's state at processing time (a letter typed just before Ctrl
    /// must not become a shortcut).
    fn key_press(&mut self, writer: &SharedWriter, now: f64, keycode: u32) {
        let Some(sym) = self.keysym(keycode) else {
            return;
        };
        self.modifiers.update(keycode, sym, true);
        let Some(key) = x11_key_name(sym) else {
            return;
        };
        // Tracked modifiers that the live mask confirms: a modifier stuck
        // after a missed release must not turn plain letters into shortcuts.
        let Some(mask) = self
            .conn
            .query_pointer(self.root)
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|r| u16::from(r.mask))
        else {
            return;
        };
        let mods = confirm_mods(&self.modifiers.mods(), mask);
        if keep_key(&key, &mods) {
            if let Ok(mut w) = writer.lock() {
                w.key(now, &key, &mods);
            }
        }
    }

    fn run(mut self, writer: &SharedWriter, area: MonitorRect, stop: &AtomicBool) {
        let fd = self.conn.stream().as_raw_fd();
        let mut next_sample = host_time_now();
        let mut last_flush = next_sample;
        while !stop.load(Ordering::SeqCst) {
            // Events first: a click is timed when it is read.
            loop {
                let event = match self.conn.poll_for_event() {
                    Ok(Some(event)) => event,
                    Ok(None) => break,
                    Err(e) => {
                        eprintln!("bixat_screen_recorder: cursor tracking ended: {e}");
                        return;
                    }
                };
                match event {
                    Event::XinputRawButtonPress(e) => {
                        let now = host_time_now();
                        if let (Some(b), Some((x, y))) = (x11_button(e.detail), self.pointer(area))
                        {
                            if let Ok(mut w) = writer.lock() {
                                w.click(now, x, y, b);
                            }
                        }
                    }
                    Event::XinputRawKeyPress(e) if self.keys => {
                        let now = host_time_now();
                        let repeat =
                            u32::from(e.flags) & u32::from(xinput::KeyEventFlags::KEY_REPEAT) != 0;
                        if !repeat {
                            self.key_press(writer, now, e.detail);
                        }
                    }
                    Event::XinputRawKeyRelease(e) if self.keys => {
                        self.modifiers.update(e.detail, 0, false);
                    }
                    Event::MappingNotify(_) if self.keys => {
                        let _ = self.load_keymap();
                        self.modifiers.clear();
                    }
                    Event::XfixesCursorNotify(e) => self.kind = self.kind_of(e.name),
                    _ => {}
                }
            }
            let now = host_time_now();
            if now >= next_sample {
                if let (Some((x, y)), Ok(mut w)) = (self.pointer(area), writer.lock()) {
                    w.sample(now, x, y, self.kind);
                    if now - last_flush >= FLUSH_INTERVAL_SECS {
                        w.flush();
                        last_flush = now;
                    }
                }
                next_sample += SAMPLE_INTERVAL_SECS;
                if next_sample < now {
                    // Fell behind: skip the missed samples.
                    next_sample = now + SAMPLE_INTERVAL_SECS;
                }
            }
            // Wait for an event or the next sample.
            let wait_ms = ((next_sample - host_time_now()) * 1000.0).ceil().max(0.0) as i32;
            let mut pfd = libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: one valid pollfd for the connection's open socket.
            unsafe {
                libc::poll(&mut pfd, 1, wait_ms);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// On the test X server (tool/linux-test-env.sh), the tracker gets
    /// XInput 2.1 or newer, so raw clicks arrive during pointer grabs.
    #[test]
    fn xinput_2_1_or_newer_is_negotiated() {
        if std::env::var_os("BIXAT_TEST_XVFB").is_none() {
            println!("SKIPPED: needs the test X server (tool/linux-test-env.sh)");
            return;
        }
        let (conn, screen) = x11rb::connect(None).expect("connect to the test X server");
        let root = conn.setup().roots[screen].root;
        let input = Input::open(conn, root, false).unwrap();
        let version = input.xi_version.expect("XInput 2");
        assert!(version >= (2, 1), "negotiated XInput {version:?}");
    }
}
