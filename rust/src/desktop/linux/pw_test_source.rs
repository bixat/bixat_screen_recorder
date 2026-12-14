//! A PipeWire video source for tests (a child of pw_stream.rs): 320×240
//! BGRx frames of 0x80 bytes (damage-only frames: any grey level) with a header (CLOCK_MONOTONIC pts) and a
//! cursor meta whose x moves one pixel per frame (`x = 10 + n % 100`,
//! `y = 120`, a 4×4 opaque black RGBA bitmap, hotspot (1, 1)). Like a
//! compositor's screen cast it drives the graph: at 30 frames per second
//! ([`TestSource::start`]), or only when the screen "changes"
//! ([`TestSource::start_damage_only`]: one frame once streaming, then one
//! per [`TestSource::send_frame`]), like mutter and KWin.

use super::*;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

pub(crate) const WIDTH: u32 = 320;
pub(crate) const HEIGHT: u32 = 240;
const DIRECTION_OUTPUT: u32 = 1;
const FLAG_DRIVER: u32 = 1 << 3;

/// A test-only libpipewire function, looked up by name.
fn test_fn<F: Copy>(name: &CStr) -> F {
    lib().unwrap();
    unsafe {
        let handle = libc::dlopen(
            c"libpipewire-0.3.so.0".as_ptr(),
            libc::RTLD_NOW | libc::RTLD_LOCAL,
        );
        let p = libc::dlsym(handle, name.as_ptr());
        assert!(!p.is_null(), "libpipewire has no {name:?}");
        fn_ptr(p)
    }
}

/// Pointers handed to the trigger thread.
struct Ptrs(*mut Opaque, *mut Opaque, *mut Source);
// SAFETY: used only under the thread loop's lock.
unsafe impl Send for Ptrs {}

/// Shared by the source's callbacks, its ticker thread and the test.
#[derive(Default)]
struct Controls {
    stop: AtomicBool,
    streaming: AtomicBool,
    /// Damage-only mode: the grey levels of the frames still to send. A
    /// frame counts as sent once a buffer carried it (right after the link
    /// comes up, PipeWire may have none to give yet).
    pending: Mutex<VecDeque<u8>>,
    continuous: bool,
}

struct Source {
    lib: &'static Lib,
    stream: *mut Opaque,
    frame: u32,
    controls: Arc<Controls>,
}

static SOURCE_EVENTS: StreamEvents = StreamEvents {
    version: 0,
    destroy: None,
    state_changed: Some(source_state_changed),
    control_info: None,
    io_changed: None,
    param_changed: Some(source_param_changed),
    add_buffer: None,
    remove_buffer: None,
    process: Some(source_process),
    drained: None,
};

unsafe extern "C" fn source_state_changed(
    data: *mut c_void,
    _old: c_int,
    state: c_int,
    _error: *const c_char,
) {
    let source = unsafe { &*data.cast::<Source>() };
    source.controls.streaming.store(
        StreamState::from_raw(state) == StreamState::Streaming,
        Ordering::SeqCst,
    );
}

unsafe extern "C" fn source_param_changed(data: *mut c_void, id: u32, param: *const c_void) {
    if param.is_null() || id != spa_pod::PARAM_FORMAT {
        return;
    }
    let source = unsafe { &mut *data.cast::<Source>() };
    let params = [
        spa_pod::producer_buffers(WIDTH * HEIGHT * 4, WIDTH * 4),
        spa_pod::meta_header(),
        spa_pod::meta_cursor(),
    ];
    let mut pointers: Vec<*const c_void> = params.iter().map(|p| p.as_ptr().cast()).collect();
    unsafe {
        (source.lib.stream_update_params)(
            source.stream,
            pointers.as_mut_ptr(),
            pointers.len() as u32,
        );
    }
}

unsafe fn write<T>(base: *mut u8, at: usize, value: T) {
    unsafe { ptr::write_unaligned(base.add(at).cast::<T>(), value) };
}

/// Continuous mode: the graph asks for each frame.
unsafe extern "C" fn source_process(data: *mut c_void) {
    let source = unsafe { &mut *data.cast::<Source>() };
    if source.controls.continuous {
        unsafe { send(source, 0x80) };
    }
}

/// Fills and queues one buffer of `grey` bytes; false when PipeWire has
/// none free.
///
/// # Safety
/// On the loop thread or with the loop locked.
unsafe fn send(source: &mut Source, grey: u8) -> bool {
    let buffer = unsafe { (source.lib.stream_dequeue_buffer)(source.stream) };
    if buffer.is_null() {
        return false;
    }
    unsafe {
        let spa = &*(*buffer).buffer;
        let d = &*spa.datas;
        let size = WIDTH * HEIGHT * 4;
        if !d.data.is_null() && d.maxsize >= size {
            ptr::write_bytes(d.data.cast::<u8>(), grey, size as usize);
            *d.chunk = SpaChunk {
                offset: 0,
                size,
                stride: (WIDTH * 4) as i32,
                flags: 0,
            };
        }
        for i in 0..spa.n_metas as usize {
            let m = &*spa.metas.add(i);
            let base = m.data.cast::<u8>();
            if m.meta_type == spa_pod::META_HEADER && m.size >= spa_pod::META_HEADER_SIZE {
                write(base, 0, 0u32);
                write(
                    base,
                    8,
                    (crate::desktop::linux::host_time_now() * 1e9) as i64,
                );
            }
            if m.meta_type == spa_pod::META_CURSOR && m.size >= spa_pod::cursor_meta_size(4, 4) {
                let x = 10 + (source.frame % 100) as i32;
                for (at, v) in [
                    (0, 1i32),
                    (4, 0),
                    (8, x),
                    (12, 120),
                    (16, 1),
                    (20, 1),
                    (24, 28),
                ] {
                    write(base, at, v);
                }
                // spa_meta_bitmap at 28: RGBA, 4×4, stride 16, pixels at +20.
                for (at, v) in [(28, 11u32), (32, 4), (36, 4), (40, 16), (44, 20)] {
                    write(base, at, v);
                }
                for p in 0..16 {
                    write(base, 48 + p * 4, [0u8, 0, 0, 255]);
                }
            }
        }
        source.frame += 1;
        (source.lib.stream_queue_buffer)(source.stream, buffer);
    }
    true
}

/// The running source; dropping it removes it.
pub(crate) struct TestSource {
    lib: &'static Lib,
    thread_loop: *mut Opaque,
    context: *mut Opaque,
    core: *mut Opaque,
    stream: *mut Opaque,
    controls: Arc<Controls>,
    ticker: Option<JoinHandle<()>>,
    _hook: Box<SpaHook>,
    _source: Box<Source>,
}

impl TestSource {
    /// A source sending 30 frames per second.
    pub(crate) fn start(remote: OwnedFd) -> TestSource {
        Self::start_with(remote, true)
    }

    /// A source sending a frame once it streams, then only on
    /// [`TestSource::send_frame`].
    pub(crate) fn start_damage_only(remote: OwnedFd) -> TestSource {
        Self::start_with(remote, false)
    }

    /// Damage-only mode: send one more (0x80 grey) frame.
    pub(crate) fn send_frame(&self) {
        self.send_burst(&[0x80]);
    }

    /// Damage-only mode: send frames of these grey levels back to back,
    /// a few ms apart (much less than a frame interval).
    pub(crate) fn send_burst(&self, greys: &[u8]) {
        if let Ok(mut pending) = self.controls.pending.lock() {
            pending.extend(greys);
        }
    }

    fn start_with(remote: OwnedFd, continuous: bool) -> TestSource {
        let lib = lib().unwrap();
        let controls = Arc::new(Controls {
            pending: Mutex::new(if continuous {
                VecDeque::new()
            } else {
                VecDeque::from([0x80])
            }),
            continuous,
            ..Controls::default()
        });
        unsafe {
            let thread_loop = (lib.thread_loop_new)(c"bixat-test-source".as_ptr(), ptr::null());
            let context =
                (lib.context_new)((lib.thread_loop_get_loop)(thread_loop), ptr::null_mut(), 0);
            assert!((lib.thread_loop_start)(thread_loop) >= 0);
            (lib.thread_loop_lock)(thread_loop);
            let core = (lib.context_connect_fd)(context, remote.into_raw_fd(), ptr::null_mut(), 0);
            assert!(!core.is_null());
            let props = (lib.properties_new_string)(
                c"media.class=Video/Source media.type=Video node.name=bixat-test-source".as_ptr(),
            );
            let stream = (lib.stream_new)(core, c"bixat-test-source".as_ptr(), props);
            let mut source = Box::new(Source {
                lib,
                stream,
                frame: 0,
                controls: controls.clone(),
            });
            let mut hook = Box::new(SpaHook {
                link: [ptr::null_mut(); 2],
                cb: [ptr::null_mut(); 2],
                removed: ptr::null_mut(),
                private: ptr::null_mut(),
            });
            let data: *mut Source = &mut *source;
            (lib.stream_add_listener)(stream, &mut *hook, &SOURCE_EVENTS, data.cast());
            let format = spa_pod::enum_format((WIDTH, HEIGHT));
            let mut params = [format.as_ptr().cast::<c_void>()];
            let rc = (lib.stream_connect)(
                stream,
                DIRECTION_OUTPUT,
                u32::MAX,
                FLAG_MAP_BUFFERS | FLAG_DRIVER,
                params.as_mut_ptr(),
                1,
            );
            (lib.thread_loop_unlock)(thread_loop);
            assert!(rc >= 0, "pw_stream_connect: {rc}");
            let ticker = std::thread::spawn({
                let controls = controls.clone();
                let ptrs = Ptrs(thread_loop, stream, &mut *source);
                let trigger: unsafe extern "C" fn(*mut Opaque) -> c_int =
                    test_fn(c"pw_stream_trigger_process");
                move || {
                    let ptrs = ptrs;
                    while !controls.stop.load(Ordering::SeqCst) {
                        std::thread::sleep(std::time::Duration::from_millis(33));
                        if continuous {
                            // The graph's process callback makes the frame.
                            (lib.thread_loop_lock)(ptrs.0);
                            trigger(ptrs.1);
                            (lib.thread_loop_unlock)(ptrs.0);
                            continue;
                        }
                        // Like mutter on damage: queue the frame, then run
                        // the graph to deliver it. Pending frames go out
                        // 3 ms apart.
                        while controls.streaming.load(Ordering::SeqCst) {
                            let Some(grey) = controls
                                .pending
                                .lock()
                                .ok()
                                .and_then(|p| p.front().copied())
                            else {
                                break;
                            };
                            (lib.thread_loop_lock)(ptrs.0);
                            let sent = send(&mut *ptrs.2, grey);
                            if sent {
                                trigger(ptrs.1);
                            }
                            (lib.thread_loop_unlock)(ptrs.0);
                            if !sent {
                                break;
                            }
                            if let Ok(mut pending) = controls.pending.lock() {
                                pending.pop_front();
                            }
                            std::thread::sleep(std::time::Duration::from_millis(3));
                        }
                    }
                }
            });
            TestSource {
                lib,
                thread_loop,
                context,
                core,
                stream,
                controls,
                ticker: Some(ticker),
                _hook: hook,
                _source: source,
            }
        }
    }
}

impl TestSource {
    /// The source's node id, for a consumer to connect to (as the portal
    /// gives it), so parallel tests don't get each other's source.
    pub(crate) fn node_id(&self) -> u32 {
        let get: unsafe extern "C" fn(*mut Opaque) -> u32 = test_fn(c"pw_stream_get_node_id");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let id = unsafe {
                (self.lib.thread_loop_lock)(self.thread_loop);
                let id = get(self.stream);
                (self.lib.thread_loop_unlock)(self.thread_loop);
                id
            };
            if id != u32::MAX {
                return id;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the source got no node id"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
}

impl Drop for TestSource {
    fn drop(&mut self) {
        let lib = self.lib;
        self.controls.stop.store(true, Ordering::SeqCst);
        if let Some(ticker) = self.ticker.take() {
            let _ = ticker.join();
        }
        unsafe {
            (lib.thread_loop_stop)(self.thread_loop);
            (lib.stream_destroy)(self.stream);
            (lib.core_disconnect)(self.core);
            (lib.context_destroy)(self.context);
            (lib.thread_loop_destroy)(self.thread_loop);
        }
    }
}
