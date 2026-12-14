//! A PipeWire video stream from the ScreenCast portal's remote, with the
//! cursor sent as metadata.
//!
//! libpipewire-0.3 is opened at run time (`dlopen`) and used through a few
//! hand-written declarations instead of the `pipewire` crate: that crate's
//! bindgen-generated `libspa` matches only some PipeWire versions and does
//! not build against Ubuntu 22.04's 0.3.48 (see docs/build-notes.md). The
//! structs used here are PipeWire's stable C ABI. Without libpipewire the
//! X11 backend keeps working; only Wayland capture reports `unsupported:`.

use super::spa_pod::{self, VideoInfo};
use libc::{c_char, c_int, c_void};
use std::ffi::{CStr, CString};
use std::os::fd::{IntoRawFd, OwnedFd};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr;
use std::sync::OnceLock;

#[repr(C)]
struct PwBuffer {
    buffer: *mut SpaBuffer,
    user_data: *mut c_void,
    size: u64,
}

#[repr(C)]
struct SpaBuffer {
    n_metas: u32,
    n_datas: u32,
    metas: *mut SpaMeta,
    datas: *mut SpaData,
}

#[repr(C)]
struct SpaMeta {
    meta_type: u32,
    size: u32,
    data: *mut c_void,
}

#[repr(C)]
struct SpaData {
    data_type: u32,
    flags: u32,
    fd: i64,
    mapoffset: u32,
    maxsize: u32,
    data: *mut c_void,
    chunk: *mut SpaChunk,
}

#[repr(C)]
struct SpaChunk {
    offset: u32,
    size: u32,
    stride: i32,
    flags: i32,
}

/// `struct spa_hook`, owned by the stream while the listener is added.
#[repr(C)]
struct SpaHook {
    link: [*mut c_void; 2],
    cb: [*mut c_void; 2],
    removed: *mut c_void,
    private: *mut c_void,
}

/// `struct pw_stream_events` at version 0 (PipeWire reads only these).
#[repr(C)]
struct StreamEvents {
    version: u32,
    destroy: Option<unsafe extern "C" fn(*mut c_void)>,
    state_changed: Option<unsafe extern "C" fn(*mut c_void, c_int, c_int, *const c_char)>,
    control_info: Option<unsafe extern "C" fn(*mut c_void, u32, *const c_void)>,
    io_changed: Option<unsafe extern "C" fn(*mut c_void, u32, *mut c_void, u32)>,
    param_changed: Option<unsafe extern "C" fn(*mut c_void, u32, *const c_void)>,
    add_buffer: Option<unsafe extern "C" fn(*mut c_void, *mut PwBuffer)>,
    remove_buffer: Option<unsafe extern "C" fn(*mut c_void, *mut PwBuffer)>,
    process: Option<unsafe extern "C" fn(*mut c_void)>,
    drained: Option<unsafe extern "C" fn(*mut c_void)>,
}

static EVENTS: StreamEvents = StreamEvents {
    version: 0,
    destroy: None,
    state_changed: Some(on_state_changed),
    control_info: None,
    io_changed: None,
    param_changed: Some(on_param_changed),
    add_buffer: None,
    remove_buffer: None,
    process: Some(on_process),
    drained: None,
};

const DIRECTION_INPUT: u32 = 0;
const FLAG_AUTOCONNECT: u32 = 1 << 0;
const FLAG_MAP_BUFFERS: u32 = 1 << 2;
const CHUNK_FLAG_CORRUPTED: i32 = 1;
const HEADER_FLAG_CORRUPTED: u32 = 1 << 1;

type Opaque = c_void;

/// The libpipewire functions used here.
struct Lib {
    init: unsafe extern "C" fn(*mut c_int, *mut *mut *mut c_char),
    thread_loop_new: unsafe extern "C" fn(*const c_char, *const c_void) -> *mut Opaque,
    thread_loop_get_loop: unsafe extern "C" fn(*mut Opaque) -> *mut Opaque,
    thread_loop_start: unsafe extern "C" fn(*mut Opaque) -> c_int,
    thread_loop_stop: unsafe extern "C" fn(*mut Opaque),
    thread_loop_lock: unsafe extern "C" fn(*mut Opaque),
    thread_loop_unlock: unsafe extern "C" fn(*mut Opaque),
    thread_loop_destroy: unsafe extern "C" fn(*mut Opaque),
    context_new: unsafe extern "C" fn(*mut Opaque, *mut Opaque, usize) -> *mut Opaque,
    context_connect_fd: unsafe extern "C" fn(*mut Opaque, c_int, *mut Opaque, usize) -> *mut Opaque,
    context_destroy: unsafe extern "C" fn(*mut Opaque),
    core_disconnect: unsafe extern "C" fn(*mut Opaque) -> c_int,
    properties_new_string: unsafe extern "C" fn(*const c_char) -> *mut Opaque,
    stream_new: unsafe extern "C" fn(*mut Opaque, *const c_char, *mut Opaque) -> *mut Opaque,
    stream_add_listener:
        unsafe extern "C" fn(*mut Opaque, *mut SpaHook, *const StreamEvents, *mut c_void),
    stream_connect:
        unsafe extern "C" fn(*mut Opaque, u32, u32, u32, *mut *const c_void, u32) -> c_int,
    stream_update_params: unsafe extern "C" fn(*mut Opaque, *mut *const c_void, u32) -> c_int,
    stream_dequeue_buffer: unsafe extern "C" fn(*mut Opaque) -> *mut PwBuffer,
    stream_queue_buffer: unsafe extern "C" fn(*mut Opaque, *mut PwBuffer) -> c_int,
    stream_disconnect: unsafe extern "C" fn(*mut Opaque) -> c_int,
    stream_destroy: unsafe extern "C" fn(*mut Opaque),
}

/// A `dlsym` result as the function pointer type `F`.
///
/// # Safety
/// `p` is a function whose C signature matches `F`.
unsafe fn fn_ptr<F: Copy>(p: *mut c_void) -> F {
    assert_eq!(std::mem::size_of::<F>(), std::mem::size_of::<*mut c_void>());
    // SAFETY: same size; the caller guarantees the signature.
    unsafe { std::mem::transmute_copy(&p) }
}

/// Loads libpipewire-0.3 once (and calls `pw_init`).
fn lib() -> Result<&'static Lib, String> {
    static LIB: OnceLock<Result<Lib, String>> = OnceLock::new();
    LIB.get_or_init(|| {
        // SAFETY: dlopen/dlsym with NUL-terminated names; each symbol is
        // cast to its C signature from pipewire/*.h.
        unsafe {
            let handle = libc::dlopen(
                c"libpipewire-0.3.so.0".as_ptr(),
                libc::RTLD_NOW | libc::RTLD_LOCAL,
            );
            if handle.is_null() {
                return Err("libpipewire-0.3.so.0 is not installed".into());
            }
            macro_rules! sym {
                ($name:literal) => {{
                    let p = libc::dlsym(handle, concat!($name, "\0").as_ptr().cast());
                    if p.is_null() {
                        return Err(format!("libpipewire has no {}", $name));
                    }
                    fn_ptr(p)
                }};
            }
            let lib = Lib {
                init: sym!("pw_init"),
                thread_loop_new: sym!("pw_thread_loop_new"),
                thread_loop_get_loop: sym!("pw_thread_loop_get_loop"),
                thread_loop_start: sym!("pw_thread_loop_start"),
                thread_loop_stop: sym!("pw_thread_loop_stop"),
                thread_loop_lock: sym!("pw_thread_loop_lock"),
                thread_loop_unlock: sym!("pw_thread_loop_unlock"),
                thread_loop_destroy: sym!("pw_thread_loop_destroy"),
                context_new: sym!("pw_context_new"),
                context_connect_fd: sym!("pw_context_connect_fd"),
                context_destroy: sym!("pw_context_destroy"),
                core_disconnect: sym!("pw_core_disconnect"),
                properties_new_string: sym!("pw_properties_new_string"),
                stream_new: sym!("pw_stream_new"),
                stream_add_listener: sym!("pw_stream_add_listener"),
                stream_connect: sym!("pw_stream_connect"),
                stream_update_params: sym!("pw_stream_update_params"),
                stream_dequeue_buffer: sym!("pw_stream_dequeue_buffer"),
                stream_queue_buffer: sym!("pw_stream_queue_buffer"),
                stream_disconnect: sym!("pw_stream_disconnect"),
                stream_destroy: sym!("pw_stream_destroy"),
            };
            (lib.init)(ptr::null_mut(), ptr::null_mut());
            Ok(lib)
        }
    })
    .as_ref()
    .map_err(Clone::clone)
}

/// Whether libpipewire can be loaded.
pub(crate) fn available() -> bool {
    lib().is_ok()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StreamState {
    Error,
    Unconnected,
    Connecting,
    Paused,
    Streaming,
}

impl StreamState {
    fn from_raw(state: c_int) -> Self {
        match state {
            -1 => StreamState::Error,
            0 => StreamState::Unconnected,
            1 => StreamState::Connecting,
            2 => StreamState::Paused,
            _ => StreamState::Streaming,
        }
    }
}

/// One video frame, 4 bytes per pixel in the negotiated format.
pub(crate) struct Frame<'a> {
    /// Starts at the first pixel; rows are `stride` bytes apart.
    pub data: &'a [u8],
    pub stride: usize,
    pub info: VideoInfo,
}

/// A new cursor image (`spa_meta_bitmap`).
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct CursorBitmap<'a> {
    pub format: u32,
    pub width: u32,
    pub height: u32,
    pub stride: usize,
    pub hotspot: (i32, i32),
    pub pixels: &'a [u8],
}

/// `spa_meta_cursor` of a buffer.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct CursorMeta<'a> {
    /// The pointer's position in stream pixels.
    pub position: (i32, i32),
    /// `None` when the image did not change.
    pub bitmap: Option<CursorBitmap<'a>>,
}

fn read_u32(bytes: &[u8], at: usize) -> Option<u32> {
    bytes
        .get(at..at + 4)
        .map(|b| u32::from_ne_bytes([b[0], b[1], b[2], b[3]]))
}

fn read_i32(bytes: &[u8], at: usize) -> Option<i32> {
    read_u32(bytes, at).map(|v| v as i32)
}

/// Reads a `spa_meta_cursor` (with its bitmap) from the meta's bytes.
/// `None` when the meta carries no cursor update (id 0).
pub(crate) fn parse_cursor_meta(bytes: &[u8]) -> Option<CursorMeta<'_>> {
    let id = read_u32(bytes, 0)?;
    if id == 0 {
        return None;
    }
    let position = (read_i32(bytes, 8)?, read_i32(bytes, 12)?);
    let hotspot = (read_i32(bytes, 16)?, read_i32(bytes, 20)?);
    let bitmap_offset = read_u32(bytes, 24)? as usize;
    let mut bitmap = None;
    if bitmap_offset >= spa_pod::META_CURSOR_SIZE as usize {
        let b = bytes.get(bitmap_offset..)?;
        let format = read_u32(b, 0)?;
        let (width, height) = (read_u32(b, 4)?, read_u32(b, 8)?);
        let stride = read_i32(b, 12)?;
        let offset = read_u32(b, 16)? as usize;
        // Format 0: no new image. Offset 0: the cursor is invisible.
        if format != 0 && offset >= spa_pod::META_BITMAP_SIZE as usize && stride > 0 {
            let len = stride as usize * height as usize;
            if let Some(pixels) = b.get(offset..offset + len) {
                bitmap = Some(CursorBitmap {
                    format,
                    width,
                    height,
                    stride: stride as usize,
                    hotspot,
                    pixels,
                });
            }
        }
    }
    Some(CursorMeta { position, bitmap })
}

/// Receives the stream's events on PipeWire's thread.
pub(crate) trait StreamHandler: Send {
    fn format_changed(&mut self, info: VideoInfo);
    /// A buffer: `pts_ns` from `spa_meta_header`, a frame when it carries
    /// one (cursor-only updates don't), and its cursor meta.
    fn buffer(
        &mut self,
        pts_ns: Option<i64>,
        frame: Option<Frame<'_>>,
        cursor: Option<CursorMeta<'_>>,
    );
    fn state_changed(&mut self, state: StreamState, error: Option<String>);
}

/// State behind the listener's `data` pointer.
struct Listener {
    lib: &'static Lib,
    stream: *mut Opaque,
    want_cursor: bool,
    info: Option<VideoInfo>,
    handler: Box<dyn StreamHandler>,
}

/// Runs `f` and swallows a panic: unwinding into C is undefined.
fn guarded(f: impl FnOnce()) {
    if catch_unwind(AssertUnwindSafe(f)).is_err() {
        eprintln!("bixat_screen_recorder: panic in a PipeWire callback");
    }
}

unsafe extern "C" fn on_state_changed(
    data: *mut c_void,
    _old: c_int,
    state: c_int,
    error: *const c_char,
) {
    guarded(|| {
        // SAFETY: `data` is the `Listener` registered with this stream,
        // used only on the loop thread.
        let listener = unsafe { &mut *data.cast::<Listener>() };
        let error = (!error.is_null()).then(|| {
            unsafe { CStr::from_ptr(error) }
                .to_string_lossy()
                .into_owned()
        });
        listener
            .handler
            .state_changed(StreamState::from_raw(state), error);
    });
}

unsafe extern "C" fn on_param_changed(data: *mut c_void, id: u32, param: *const c_void) {
    guarded(|| {
        if param.is_null() || id != spa_pod::PARAM_FORMAT {
            return;
        }
        // SAFETY: as in `on_state_changed`; `param` is a valid pod whose
        // first word is its body size.
        let listener = unsafe { &mut *data.cast::<Listener>() };
        let size = unsafe { ptr::read_unaligned(param.cast::<u32>()) } as usize + 8;
        let pod = unsafe { std::slice::from_raw_parts(param.cast::<u8>(), size) };
        let Some(info) = spa_pod::parse_video_format(pod) else {
            eprintln!("bixat_screen_recorder: the screen cast offered an unusable format");
            return;
        };
        listener.info = Some(info);
        listener.handler.format_changed(info);
        let mut params = vec![spa_pod::buffers(), spa_pod::meta_header()];
        if listener.want_cursor {
            params.push(spa_pod::meta_cursor());
        }
        let mut pointers: Vec<*const c_void> = params.iter().map(|p| p.as_ptr().cast()).collect();
        // SAFETY: called on the loop thread from a stream callback.
        unsafe {
            (listener.lib.stream_update_params)(
                listener.stream,
                pointers.as_mut_ptr(),
                pointers.len() as u32,
            );
        }
    });
}

unsafe extern "C" fn on_process(data: *mut c_void) {
    guarded(|| {
        // SAFETY: as in `on_state_changed`.
        let listener = unsafe { &mut *data.cast::<Listener>() };
        loop {
            // SAFETY: dequeue/queue on the loop thread, each buffer queued
            // back once it was read.
            let buffer = unsafe { (listener.lib.stream_dequeue_buffer)(listener.stream) };
            if buffer.is_null() {
                break;
            }
            unsafe { handle_buffer(listener, buffer) };
            unsafe { (listener.lib.stream_queue_buffer)(listener.stream, buffer) };
        }
    });
}

/// # Safety
/// `buffer` is a dequeued, mapped buffer of the listener's stream.
unsafe fn handle_buffer(listener: &mut Listener, buffer: *mut PwBuffer) {
    let spa = unsafe { (*buffer).buffer };
    if spa.is_null() {
        return;
    }
    let spa = unsafe { &*spa };
    let metas: &[SpaMeta] = if spa.metas.is_null() {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(spa.metas, spa.n_metas as usize) }
    };
    let meta_bytes = |meta_type: u32| {
        metas
            .iter()
            .find(|m| m.meta_type == meta_type && !m.data.is_null())
            .map(|m| unsafe { std::slice::from_raw_parts(m.data.cast::<u8>(), m.size as usize) })
    };
    let header = meta_bytes(spa_pod::META_HEADER);
    let header_flags = header.and_then(|h| read_u32(h, 0)).unwrap_or(0);
    let pts = header
        .and_then(|h| h.get(8..16))
        .map(|b| i64::from_ne_bytes(b.try_into().unwrap_or([0; 8])))
        .filter(|pts| *pts > 0);
    let cursor = if listener.want_cursor {
        meta_bytes(spa_pod::META_CURSOR).and_then(parse_cursor_meta)
    } else {
        None
    };
    let frame = match listener.info {
        Some(info)
            if spa.n_datas > 0
                && !spa.datas.is_null()
                && header_flags & HEADER_FLAG_CORRUPTED == 0 =>
        unsafe { frame_of(&*spa.datas, info) },
        _ => None,
    };
    listener.handler.buffer(pts, frame, cursor);
}

/// The frame in `data`, if it holds a whole one.
///
/// # Safety
/// `data` belongs to a mapped buffer that stays dequeued while the frame
/// is used.
unsafe fn frame_of(data: &SpaData, info: VideoInfo) -> Option<Frame<'_>> {
    if data.data.is_null() || data.chunk.is_null() || data.maxsize == 0 {
        return None;
    }
    let chunk = unsafe { &*data.chunk };
    if chunk.size == 0 || chunk.flags & CHUNK_FLAG_CORRUPTED != 0 {
        return None;
    }
    let row = info.width as usize * 4;
    let stride = if chunk.stride > 0 {
        chunk.stride as usize
    } else {
        row
    };
    let offset = (chunk.offset % data.maxsize) as usize;
    let needed = stride * (info.height as usize - 1) + row;
    if stride < row || offset + needed > data.maxsize as usize {
        return None;
    }
    let all = unsafe { std::slice::from_raw_parts(data.data.cast::<u8>(), data.maxsize as usize) };
    Some(Frame {
        data: &all[offset..offset + needed],
        stride,
        info,
    })
}

/// A connected stream on its own PipeWire thread. Dropping it stops the
/// thread and frees everything.
pub(crate) struct PwStream {
    lib: &'static Lib,
    thread_loop: *mut Opaque,
    context: *mut Opaque,
    core: *mut Opaque,
    stream: *mut Opaque,
    hook: Box<SpaHook>,
    listener: Option<Box<Listener>>,
}

// SAFETY: the raw pointers are only used under the thread loop's lock or
// after the loop stopped (Drop); the handler is `Send`.
unsafe impl Send for PwStream {}

impl PwStream {
    /// Connects to node `node_id` on the PipeWire remote `fd` (from the
    /// portal). `size` is the expected frame size (a hint for the format
    /// offer); `want_cursor` asks for cursor metadata.
    pub(crate) fn connect(
        fd: OwnedFd,
        node_id: u32,
        size: (u32, u32),
        want_cursor: bool,
        handler: Box<dyn StreamHandler>,
    ) -> Result<PwStream, String> {
        let lib = lib()?;
        let mut stream = PwStream {
            lib,
            thread_loop: ptr::null_mut(),
            context: ptr::null_mut(),
            core: ptr::null_mut(),
            stream: ptr::null_mut(),
            hook: Box::new(SpaHook {
                link: [ptr::null_mut(); 2],
                cb: [ptr::null_mut(); 2],
                removed: ptr::null_mut(),
                private: ptr::null_mut(),
            }),
            listener: None,
        };
        // SAFETY: each call follows pipewire's API; on failure Drop frees
        // whatever was created.
        unsafe {
            stream.thread_loop = (lib.thread_loop_new)(c"bixat-pipewire".as_ptr(), ptr::null());
            if stream.thread_loop.is_null() {
                return Err("pw_thread_loop_new failed".into());
            }
            stream.context = (lib.context_new)(
                (lib.thread_loop_get_loop)(stream.thread_loop),
                ptr::null_mut(),
                0,
            );
            if stream.context.is_null() {
                return Err("pw_context_new failed".into());
            }
            if (lib.thread_loop_start)(stream.thread_loop) < 0 {
                return Err("pw_thread_loop_start failed".into());
            }
            (lib.thread_loop_lock)(stream.thread_loop);
            let result = stream.connect_locked(fd, node_id, size, want_cursor, handler);
            (lib.thread_loop_unlock)(stream.thread_loop);
            result?;
        }
        Ok(stream)
    }

    /// # Safety
    /// Called with the thread loop locked.
    unsafe fn connect_locked(
        &mut self,
        fd: OwnedFd,
        node_id: u32,
        size: (u32, u32),
        want_cursor: bool,
        handler: Box<dyn StreamHandler>,
    ) -> Result<(), String> {
        let lib = self.lib;
        // The core owns the fd from here on.
        self.core =
            unsafe { (lib.context_connect_fd)(self.context, fd.into_raw_fd(), ptr::null_mut(), 0) };
        if self.core.is_null() {
            return Err("cannot connect to the screen cast's PipeWire remote".into());
        }
        let props = CString::new("media.type=Video media.category=Capture media.role=Screen")
            .map_err(|e| e.to_string())?;
        let props = unsafe { (lib.properties_new_string)(props.as_ptr()) };
        self.stream =
            unsafe { (lib.stream_new)(self.core, c"bixat-screen-recorder".as_ptr(), props) };
        if self.stream.is_null() {
            return Err("pw_stream_new failed".into());
        }
        let listener = self.listener.insert(Box::new(Listener {
            lib,
            stream: self.stream,
            want_cursor,
            info: None,
            handler,
        }));
        let data: *mut Listener = &mut **listener;
        unsafe {
            (lib.stream_add_listener)(self.stream, &mut *self.hook, &EVENTS, data.cast());
        }
        let format = spa_pod::enum_format(size);
        let mut params = [format.as_ptr().cast::<c_void>()];
        let rc = unsafe {
            (lib.stream_connect)(
                self.stream,
                DIRECTION_INPUT,
                node_id,
                FLAG_AUTOCONNECT | FLAG_MAP_BUFFERS,
                params.as_mut_ptr(),
                1,
            )
        };
        if rc < 0 {
            return Err(format!("pw_stream_connect failed ({rc})"));
        }
        Ok(())
    }
}

impl Drop for PwStream {
    fn drop(&mut self) {
        let lib = self.lib;
        // SAFETY: the loop is stopped first, so no callback runs while the
        // objects are destroyed; then each is destroyed once.
        unsafe {
            if !self.thread_loop.is_null() {
                (lib.thread_loop_stop)(self.thread_loop);
            }
            if !self.stream.is_null() {
                (lib.stream_disconnect)(self.stream);
                (lib.stream_destroy)(self.stream);
            }
            if !self.core.is_null() {
                (lib.core_disconnect)(self.core);
            }
            if !self.context.is_null() {
                (lib.context_destroy)(self.context);
            }
            if !self.thread_loop.is_null() {
                (lib.thread_loop_destroy)(self.thread_loop);
            }
        }
        self.listener = None;
    }
}

#[cfg(test)]
#[path = "pw_test_source.rs"]
pub(crate) mod test_source;

/// A connection to the local PipeWire daemon, standing in for the portal's
/// remote in tests. `tool/linux-test-env.sh` starts PipeWire and
/// WirePlumber and sets `BIXAT_TEST_PIPEWIRE` when they are installed.
#[cfg(test)]
pub(crate) fn test_remote() -> Option<OwnedFd> {
    if std::env::var_os("BIXAT_TEST_PIPEWIRE").is_none() {
        println!("SKIPPED: BIXAT_TEST_PIPEWIRE is not set (no PipeWire daemon)");
        return None;
    }
    let dir = std::env::var("XDG_RUNTIME_DIR").expect("XDG_RUNTIME_DIR");
    let socket = std::os::unix::net::UnixStream::connect(format!("{dir}/pipewire-0"))
        .expect("connect to pipewire-0");
    Some(socket.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    enum Event {
        Format(VideoInfo),
        Frame {
            len: usize,
            stride: usize,
            byte: u8,
            pts: Option<i64>,
        },
        Cursor((i32, i32), bool),
        State(StreamState),
    }

    struct Collect(mpsc::Sender<Event>);

    impl StreamHandler for Collect {
        fn format_changed(&mut self, info: VideoInfo) {
            let _ = self.0.send(Event::Format(info));
        }
        fn buffer(
            &mut self,
            pts: Option<i64>,
            frame: Option<Frame<'_>>,
            cursor: Option<CursorMeta<'_>>,
        ) {
            if let Some(f) = frame {
                let _ = self.0.send(Event::Frame {
                    len: f.data.len(),
                    stride: f.stride,
                    byte: f.data[f.data.len() / 2],
                    pts,
                });
            }
            if let Some(c) = cursor {
                let _ = self.0.send(Event::Cursor(c.position, c.bitmap.is_some()));
            }
        }
        fn state_changed(&mut self, state: StreamState, _error: Option<String>) {
            let _ = self.0.send(Event::State(state));
        }
    }

    #[test]
    fn libpipewire_symbols_resolve() {
        if let Err(e) = lib() {
            println!("SKIPPED: {e}");
        }
    }

    #[test]
    fn receives_frames_and_cursor_from_a_pipewire_source() {
        let (Some(source_remote), Some(fd)) = (test_remote(), test_remote()) else {
            return;
        };
        let source = test_source::TestSource::start(source_remote);
        let (tx, rx) = mpsc::channel();
        let stream = PwStream::connect(
            fd,
            source.node_id(),
            (320, 240),
            true,
            Box::new(Collect(tx)),
        )
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        let (mut format, mut frames, mut streaming) = (None, 0, false);
        let mut cursors = Vec::new();
        while (frames < 5 || cursors.len() < 5) && Instant::now() < deadline {
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(Event::Format(info)) => format = Some(info),
                Ok(Event::State(s)) => streaming |= s == StreamState::Streaming,
                Ok(Event::Frame {
                    len,
                    stride,
                    byte,
                    pts,
                }) => {
                    assert_eq!(stride, 320 * 4);
                    assert_eq!(len, stride * 240);
                    assert_eq!(byte, 0x80);
                    let pts = pts.expect("a header pts");
                    let now = (crate::desktop::linux::host_time_now() * 1e9) as i64;
                    assert!((now - pts).abs() < 1_000_000_000, "pts {pts} vs now {now}");
                    frames += 1;
                }
                Ok(Event::Cursor(position, has_bitmap)) => {
                    assert!(has_bitmap);
                    cursors.push(position);
                }
                Err(_) => {}
            }
        }
        drop(stream);
        assert!(streaming, "the stream never reached Streaming");
        assert_eq!(
            format,
            Some(VideoInfo {
                format: spa_pod::VideoFormat::Bgrx,
                width: 320,
                height: 240
            })
        );
        assert!(frames >= 5, "{frames} frames");
        assert!(cursors.len() >= 5, "{} cursor metas", cursors.len());
        assert!(cursors
            .iter()
            .all(|&(x, y)| (10..110).contains(&x) && y == 120));
    }

    fn put(bytes: &mut [u8], at: usize, v: u32) {
        bytes[at..at + 4].copy_from_slice(&v.to_ne_bytes());
    }

    /// A cursor meta at (100, 50), hotspot (3, 4), with a 2×2 RGBA bitmap.
    fn cursor_meta(with_bitmap: bool) -> Vec<u8> {
        let mut m = vec![0u8; spa_pod::cursor_meta_size(2, 2) as usize];
        put(&mut m, 0, 7); // id
        put(&mut m, 8, 100);
        put(&mut m, 12, 50);
        put(&mut m, 16, 3);
        put(&mut m, 20, 4);
        if with_bitmap {
            put(&mut m, 24, 28); // bitmap offset
            put(&mut m, 28, 11); // RGBA
            put(&mut m, 32, 2);
            put(&mut m, 36, 2);
            put(&mut m, 40, 8); // stride
            put(&mut m, 44, 20); // pixels right after the bitmap struct
            for (i, b) in m[48..64].iter_mut().enumerate() {
                *b = i as u8;
            }
        }
        m
    }

    #[test]
    fn reads_a_cursor_meta_with_bitmap() {
        let m = cursor_meta(true);
        let meta = parse_cursor_meta(&m).unwrap();
        assert_eq!(meta.position, (100, 50));
        let bitmap = meta.bitmap.unwrap();
        assert_eq!((bitmap.format, bitmap.width, bitmap.height), (11, 2, 2));
        assert_eq!(bitmap.stride, 8);
        assert_eq!(bitmap.hotspot, (3, 4));
        assert_eq!(bitmap.pixels, (0u8..16).collect::<Vec<_>>().as_slice());
    }

    #[test]
    fn a_position_only_update_has_no_bitmap() {
        let m = cursor_meta(false);
        let meta = parse_cursor_meta(&m).unwrap();
        assert_eq!(meta.position, (100, 50));
        assert!(meta.bitmap.is_none());
    }

    #[test]
    fn id_zero_or_short_meta_is_no_update() {
        let mut m = cursor_meta(true);
        put(&mut m, 0, 0);
        assert!(parse_cursor_meta(&m).is_none());
        assert!(parse_cursor_meta(&[1, 0, 0, 0]).is_none());
        // A bitmap that claims more pixels than the meta holds is ignored.
        let mut m = cursor_meta(true);
        put(&mut m, 36, 100);
        assert!(parse_cursor_meta(&m).unwrap().bitmap.is_none());
    }
}
