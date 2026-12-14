//! Cursor and click tracking on X11 for the cursor track
//! (`cursor_track_path`), on its own X connection and thread:
//!
//! * Samples: `QueryPointer` at 120 Hz, normalized to the recorded area.
//! * Clicks: XInput2 raw button presses on the root window (every client's
//!   clicks, without grabbing anything).
//! * Kind: the XFixes cursor name (Xcursor names the theme cursors it
//!   loads), updated by XFixes cursor-change events.
//!
//! Times are `host_time_now()` (`CLOCK_MONOTONIC`) when the event is seen;
//! the writer makes them relative to the first frame.

use super::host_time_now;
use crate::desktop::cursor_input::{normalize, x11_button, x11_kind, MonitorRect};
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
    pub(crate) fn start(path: &str, area: MonitorRect) -> anyhow::Result<Self> {
        let writer: SharedWriter = Arc::new(Mutex::new(CursorTrackWriter::create(path)?));
        let (conn, screen) = x11rb::connect(None)?;
        let root = conn.setup().roots[screen].root;
        let input = Input::open(conn, root)?;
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
    kind: CursorKind,
    atom_kinds: HashMap<Atom, CursorKind>,
}

impl Input {
    fn open(conn: RustConnection, root: Window) -> anyhow::Result<Self> {
        let mut input = Self {
            conn,
            root,
            kind: CursorKind::Arrow,
            atom_kinds: HashMap::new(),
        };
        // Without XInput2 the track has no clicks; without XFixes every
        // sample is an arrow. Neither stops the recording.
        if let Err(e) = input.select_raw_clicks() {
            eprintln!("bixat_screen_recorder: no click tracking (XInput2): {e}");
        }
        if let Err(e) = input.select_cursor_changes() {
            eprintln!("bixat_screen_recorder: no cursor shapes (XFixes): {e}");
        }
        input.conn.flush()?;
        Ok(input)
    }

    fn select_raw_clicks(&self) -> anyhow::Result<()> {
        let version = self.conn.xinput_xi_query_version(2, 0)?.reply()?;
        if version.major_version < 2 {
            anyhow::bail!("server has XInput {}", version.major_version);
        }
        self.conn
            .xinput_xi_select_events(
                self.root,
                &[xinput::EventMask {
                    deviceid: xinput::Device::ALL_MASTER.into(),
                    mask: vec![xinput::XIEventMask::RAW_BUTTON_PRESS],
                }],
            )?
            .check()?;
        Ok(())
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
