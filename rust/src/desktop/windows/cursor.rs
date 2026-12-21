//! Cursor and click tracking for the cursor track (`cursor_track_path`).
//!
//! * Samples: a thread polls `GetCursorPos` + `GetCursorInfo` at 120 Hz.
//!   It runs per-monitor DPI aware, so positions are physical pixels, like
//!   the monitor rectangle they are normalized to.
//! * Clicks: a `WH_MOUSE_LL` hook on a second thread with its own message
//!   loop (low-level hooks run on the installing thread while it pumps
//!   messages). Hook positions are physical pixels too. The hook only
//!   timestamps the click and queues it: anything slower there (such as
//!   `WindowFromPoint`, which can wait on a busy window) would stall every
//!   mouse event on the system. The sampler thread drains the queue; with
//!   `exclude_this_app` it drops clicks on this process's windows (kept out
//!   of the video).
//!
//! * Keys (`capture_keys`): a `WH_KEYBOARD_LL` hook on the same thread. The
//!   privacy filter ([`keep_key`]) runs in the hook, before anything is
//!   queued: typed characters never leave it. Only shortcuts are queued and
//!   the sampler thread writes them.
//!
//! Times are `host_time_now()` (QPC) when the event is seen; the writer
//! makes them relative to the first frame.

use super::host_time_now;
use crate::desktop::common::pause::PauseClock;
use crate::desktop::cursor_input::{
    drain_clicks, is_altgr_like, keep_key, mods_from, normalize, windows_key_name, MonitorRect,
    RawClick, WindowsCursorKinds,
};
use crate::desktop::cursor_track::{CursorTrackWriter, Mod};
use std::cell::{Cell, RefCell};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, HMONITOR, MONITORINFO};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{GetCurrentProcessId, GetCurrentThreadId};
use windows::Win32::UI::HiDpi::{
    SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetAncestor, GetCursorInfo, GetCursorPos, GetMessageW,
    GetWindowThreadProcessId, LoadCursorW, PeekMessageW, PostThreadMessageW, SetWindowsHookExW,
    UnhookWindowsHookEx, WindowFromPoint, CURSORINFO, GA_ROOT, HC_ACTION, KBDLLHOOKSTRUCT, MSG,
    MSLLHOOKSTRUCT, PM_NOREMOVE, WH_KEYBOARD_LL, WH_MOUSE_LL, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN,
    WM_MBUTTONDOWN, WM_QUIT, WM_RBUTTONDOWN, WM_SYSKEYDOWN, WM_SYSKEYUP, WM_USER,
};

const SAMPLE_INTERVAL: Duration = Duration::from_nanos(1_000_000_000 / 120);
/// Lines reach the file at least this often while recording.
const FLUSH_INTERVAL_SECS: f64 = 1.0;
/// Clicks queued between two samples; more are dropped (the hook never
/// waits).
const CLICK_QUEUE: usize = 256;
/// Shortcuts queued between two samples; more are dropped.
const KEY_QUEUE: usize = 256;

/// A shortcut the keyboard hook let through [`keep_key`].
struct RawKey {
    host_t: f64,
    key: String,
    mods: Vec<Mod>,
}

type SharedWriter = Arc<Mutex<CursorTrackWriter>>;

/// Tracks the cursor over one monitor until [`CursorTracker::stop`].
pub(crate) struct CursorTracker {
    writer: SharedWriter,
    stop: Arc<AtomicBool>,
    sampler: Option<JoinHandle<()>>,
    hook: Option<(u32, JoinHandle<()>)>,
}

impl CursorTracker {
    /// Creates the track at `path` and starts tracking over `monitor`.
    /// `exclude_own_windows`: skip clicks on this process's windows.
    pub(crate) fn start(
        path: &str,
        monitor: HMONITOR,
        exclude_own_windows: bool,
        capture_keys: bool,
        pauses: Arc<PauseClock>,
    ) -> anyhow::Result<Self> {
        let writer: SharedWriter = Arc::new(Mutex::new(
            CursorTrackWriter::create(path)?.with_pauses(pauses),
        ));
        let rect = physical_rect(monitor)
            .ok_or_else(|| anyhow::anyhow!("cannot read the monitor's rectangle"))?;
        let stop = Arc::new(AtomicBool::new(false));
        let (click_tx, click_rx) = mpsc::sync_channel(CLICK_QUEUE);
        let (key_tx, key_rx) = mpsc::sync_channel(KEY_QUEUE);
        let clicks = ClickFilter {
            keys: capture_keys.then_some(key_rx),
            queue: click_rx,
            exclude_own_windows,
            // SAFETY: no preconditions.
            own_pid: unsafe { GetCurrentProcessId() },
        };
        let sampler = std::thread::Builder::new()
            .name("bixat-cursor".into())
            .spawn({
                let writer = writer.clone();
                let stop = stop.clone();
                move || sample_loop(&writer, rect, &stop, &clicks)
            })?;
        let mut tracker = Self {
            writer: writer.clone(),
            stop,
            sampler: Some(sampler),
            hook: None,
        };
        // Without the hook the track still has samples: not an error.
        match start_hook(click_tx, capture_keys.then_some(key_tx)) {
            Ok(hook) => tracker.hook = Some(hook),
            Err(e) => eprintln!("bixat_screen_recorder: no click tracking: {e}"),
        }
        Ok(tracker)
    }

    /// The first video frame's QPC time.
    pub(crate) fn set_first_frame(&self, host_t: f64) {
        if let Ok(mut w) = self.writer.lock() {
            w.set_first_frame(host_t);
        }
    }

    /// Stops both threads and flushes the file.
    pub(crate) fn stop(mut self) {
        self.shut_down();
    }

    fn shut_down(&mut self) {
        // The hook first, so the sampler's last drain sees every click.
        if let Some((thread_id, thread)) = self.hook.take() {
            // SAFETY: plain message post to a thread of this process.
            let _ = unsafe { PostThreadMessageW(thread_id, WM_QUIT, WPARAM(0), LPARAM(0)) };
            let _ = thread.join();
        }
        self.stop.store(true, Ordering::SeqCst);
        if let Some(sampler) = self.sampler.take() {
            let _ = sampler.join();
        }
        if let Ok(mut w) = self.writer.lock() {
            w.flush();
        }
    }
}

impl Drop for CursorTracker {
    fn drop(&mut self) {
        self.shut_down();
    }
}

/// Makes this thread per-monitor DPI aware (v2), so cursor positions and
/// monitor rectangles are physical pixels. Windows before 10 1703 keep the
/// process's awareness.
fn per_monitor_dpi_aware() {
    // SAFETY: only changes this thread's DPI awareness.
    unsafe {
        SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

/// The monitor's rectangle in physical pixels.
fn physical_rect(monitor: HMONITOR) -> Option<MonitorRect> {
    // On a short-lived thread: the awareness change must not leak into the
    // caller's thread.
    let handle = monitor.0 as isize;
    std::thread::spawn(move || {
        per_monitor_dpi_aware();
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        // SAFETY: `info` is a valid MONITORINFO with its size set; a stale
        // handle makes the call fail, not crash.
        if !unsafe { GetMonitorInfoW(HMONITOR(handle as *mut _), &mut info) }.as_bool() {
            return None;
        }
        let r = info.rcMonitor;
        (r.right > r.left && r.bottom > r.top).then(|| MonitorRect {
            x: f64::from(r.left),
            y: f64::from(r.top),
            width: f64::from(r.right - r.left),
            height: f64::from(r.bottom - r.top),
        })
    })
    .join()
    .ok()
    .flatten()
}

fn system_cursor_kinds() -> WindowsCursorKinds {
    WindowsCursorKinds::new(|id| {
        // SAFETY: a system cursor id (MAKEINTRESOURCE) with no module.
        unsafe { LoadCursorW(None, PCWSTR(id as usize as *const u16)) }.map_or(0, |h| h.0 as isize)
    })
}

/// The hook's click queue and what decides which clicks are written.
struct ClickFilter {
    queue: Receiver<RawClick>,
    /// The shortcuts the keyboard hook queued (`capture_keys` only).
    keys: Option<Receiver<RawKey>>,
    exclude_own_windows: bool,
    own_pid: u32,
}

impl ClickFilter {
    /// Writes the queued clicks (on the sampler thread, never in the hook).
    fn drain(&self, writer: &SharedWriter, rect: MonitorRect) {
        let Ok(mut w) = writer.lock() else {
            return;
        };
        if let Some(keys) = &self.keys {
            for k in keys.try_iter() {
                w.key(k.host_t, &k.key, &k.mods);
            }
        }
        drain_clicks(
            self.queue.try_iter(),
            self.exclude_own_windows,
            self.own_pid,
            window_owner,
            rect,
            |t, x, y, b| w.click(t, x, y, b),
        );
    }
}

fn sample_loop(writer: &SharedWriter, rect: MonitorRect, stop: &AtomicBool, clicks: &ClickFilter) {
    per_monitor_dpi_aware();
    let kinds = system_cursor_kinds();
    let mut last_flush = host_time_now();
    while !stop.load(Ordering::SeqCst) {
        // Clicks first: they happened before this sample.
        clicks.drain(writer, rect);
        let now = host_time_now();
        let mut pos = POINT::default();
        let mut info = CURSORINFO {
            cbSize: std::mem::size_of::<CURSORINFO>() as u32,
            ..Default::default()
        };
        // SAFETY: valid, writable POINT / CURSORINFO (size set).
        let have_pos = unsafe { GetCursorPos(&mut pos) }.is_ok();
        // SAFETY: as above.
        let handle = if unsafe { GetCursorInfo(&mut info) }.is_ok() {
            info.hCursor.0 as isize
        } else {
            0
        };
        if let (true, Ok(mut w)) = (have_pos, writer.lock()) {
            let (x, y) = normalize(f64::from(pos.x), f64::from(pos.y), rect);
            w.sample(now, x, y, kinds.kind(handle));
            if now - last_flush >= FLUSH_INTERVAL_SECS {
                w.flush();
                last_flush = now;
            }
        }
        // std's sleep uses a high-resolution timer on Windows 10 1803+.
        let next = now + SAMPLE_INTERVAL.as_secs_f64();
        let left = next - host_time_now();
        if left > 0.0 {
            std::thread::sleep(Duration::from_secs_f64(left));
        }
    }
    // The hook has stopped: write what it queued last.
    clicks.drain(writer, rect);
}

thread_local! {
    /// Where the hook procedure queues clicks (it can't take a context
    /// pointer).
    static HOOK_QUEUE: RefCell<Option<SyncSender<RawClick>>> = const { RefCell::new(None) };
    /// Where the keyboard hook queues shortcuts.
    static KEY_QUEUE_TX: RefCell<Option<SyncSender<RawKey>>> = const { RefCell::new(None) };
    /// The virtual keys whose press the hook has seen without their release
    /// (a 256-bit set): auto-repeat, also with several keys down, is not a
    /// new press.
    static HELD_KEYS: Cell<[u64; 4]> = const { Cell::new([0; 4]) };
}

fn held(vk: u16) -> bool {
    // SAFETY: no preconditions; reads the asynchronous key state.
    (unsafe { GetAsyncKeyState(i32::from(vk)) } as u16) & 0x8000 != 0
}

/// The process owning the top-level window at `(px, py)` (physical pixels;
/// the sampler thread is per-monitor DPI aware). May wait on that window's
/// thread (`WM_NCHITTEST`), so never call it in the hook.
fn window_owner(px: f64, py: f64) -> Option<u32> {
    let pt = POINT {
        x: px as i32,
        y: py as i32,
    };
    // SAFETY: plain window queries; a missing window gives a null handle,
    // which the calls below accept and report as no owner.
    unsafe {
        let hwnd = WindowFromPoint(pt);
        if hwnd.is_invalid() {
            return None;
        }
        let root = GetAncestor(hwnd, GA_ROOT);
        let window = if root.is_invalid() { hwnd } else { root };
        let mut pid = 0u32;
        GetWindowThreadProcessId(window, Some(&mut pid));
        (pid != 0).then_some(pid)
    }
}

/// The track's button for a low-level mouse message.
fn button(message: u32) -> Option<u8> {
    match message {
        WM_LBUTTONDOWN => Some(0),
        WM_RBUTTONDOWN => Some(1),
        WM_MBUTTONDOWN => Some(2),
        _ => None,
    }
}

unsafe extern "system" fn mouse_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        if let Some(b) = button(wparam.0 as u32) {
            // Constant time only: timestamp, read, queue (never waits).
            let host_t = host_time_now();
            // SAFETY: for WH_MOUSE_LL with HC_ACTION, lparam points to an
            // MSLLHOOKSTRUCT valid for this call.
            let pt = unsafe { (*(lparam.0 as *const MSLLHOOKSTRUCT)).pt };
            HOOK_QUEUE.with(|queue| {
                if let Some(queue) = queue.borrow().as_ref() {
                    let _ = queue.try_send(RawClick {
                        host_t,
                        px: f64::from(pt.x),
                        py: f64::from(pt.y),
                        button: b,
                    });
                }
            });
        }
    }
    // SAFETY: passes the event on unchanged, as every hook must.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// Marks `vk` held or released in [`HELD_KEYS`]; returns whether it was
/// already held before.
fn set_held(vk: u32, down: bool) -> bool {
    let (word, bit) = ((vk as usize / 64) % 4, 1u64 << (vk % 64));
    HELD_KEYS.with(|keys| {
        let mut words = keys.get();
        let was = words[word] & bit != 0;
        if down {
            words[word] |= bit;
        } else {
            words[word] &= !bit;
        }
        keys.set(words);
        was
    })
}

unsafe extern "system" fn keyboard_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: for WH_KEYBOARD_LL with HC_ACTION, lparam points to a
        // KBDLLHOOKSTRUCT valid for this call.
        let vk = unsafe { (*(lparam.0 as *const KBDLLHOOKSTRUCT)).vkCode };
        match wparam.0 as u32 {
            WM_KEYUP | WM_SYSKEYUP => {
                set_held(vk, false);
            }
            WM_KEYDOWN | WM_SYSKEYDOWN if !set_held(vk, true) => {
                // The privacy filter, before anything is queued: a key that
                // is not a shortcut goes no further than this block. Keys
                // without a name (modifiers, unknown) end here first, before
                // any key-state query or allocation.
                let host_t = host_time_now();
                if let Some(key) = windows_key_name(vk) {
                    let mods = mods_from(
                        held(VK_CONTROL.0),
                        held(VK_MENU.0),
                        held(VK_SHIFT.0),
                        held(VK_LWIN.0) || held(VK_RWIN.0),
                    );
                    if keep_key(&key, &mods) && !is_altgr_like(&mods) {
                        KEY_QUEUE_TX.with(|queue| {
                            if let Some(queue) = queue.borrow().as_ref() {
                                let _ = queue.try_send(RawKey { host_t, key, mods });
                            }
                        });
                    }
                }
            }
            _ => {}
        }
    }
    // SAFETY: passes the event on unchanged, as every hook must.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// Starts the hook thread; returns its thread id (for `WM_QUIT`) and handle
/// once the hook is installed.
fn start_hook(
    clicks: SyncSender<RawClick>,
    keys: Option<SyncSender<RawKey>>,
) -> anyhow::Result<(u32, JoinHandle<()>)> {
    let (ready_tx, ready_rx) = mpsc::channel::<Result<u32, String>>();
    let thread = std::thread::Builder::new()
        .name("bixat-clicks".into())
        .spawn(move || {
            per_monitor_dpi_aware();
            HOOK_QUEUE.with(|q| *q.borrow_mut() = Some(clicks));
            KEY_QUEUE_TX.with(|q| *q.borrow_mut() = keys);
            let mut msg = MSG::default();
            // SAFETY: creates this thread's message queue, so WM_QUIT posted
            // right after "ready" is not lost.
            unsafe {
                let _ = PeekMessageW(&mut msg, None, WM_USER, WM_USER, PM_NOREMOVE);
            }
            // SAFETY: `mouse_hook` is a valid HOOKPROC for the life of the
            // process; the module is this process's executable.
            let hook = unsafe {
                GetModuleHandleW(None).and_then(|module| {
                    SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook), Some(module.into()), 0)
                })
            };
            let hook = match hook {
                Ok(hook) => hook,
                Err(e) => {
                    let _ = ready_tx.send(Err(format!("SetWindowsHookExW: {e}")));
                    return;
                }
            };
            // Without the keyboard hook the track still has clicks.
            let key_hook = KEY_QUEUE_TX
                .with(|q| q.borrow().is_some())
                .then(|| {
                    // SAFETY: as above, for `keyboard_hook`.
                    unsafe {
                        GetModuleHandleW(None).and_then(|module| {
                            SetWindowsHookExW(
                                WH_KEYBOARD_LL,
                                Some(keyboard_hook),
                                Some(module.into()),
                                0,
                            )
                        })
                    }
                })
                .and_then(|hook| {
                    hook.inspect_err(|e| {
                        eprintln!("bixat_screen_recorder: no shortcut capture: {e}")
                    })
                    .ok()
                });
            // SAFETY: no arguments.
            let _ = ready_tx.send(Ok(unsafe { GetCurrentThreadId() }));
            // SAFETY: `msg` is a valid MSG; 0 is WM_QUIT, -1 an error.
            while unsafe { GetMessageW(&mut msg, None, 0, 0) }.0 > 0 {}
            // SAFETY: the hooks installed above.
            let _ = unsafe { UnhookWindowsHookEx(hook) };
            if let Some(key_hook) = key_hook {
                // SAFETY: as above.
                let _ = unsafe { UnhookWindowsHookEx(key_hook) };
            }
            HOOK_QUEUE.with(|q| *q.borrow_mut() = None);
            KEY_QUEUE_TX.with(|q| *q.borrow_mut() = None);
        })?;
    match ready_rx.recv() {
        Ok(Ok(thread_id)) => Ok((thread_id, thread)),
        Ok(Err(e)) => {
            let _ = thread.join();
            Err(anyhow::anyhow!(e))
        }
        Err(_) => {
            let _ = thread.join();
            Err(anyhow::anyhow!("the click hook thread ended"))
        }
    }
}
