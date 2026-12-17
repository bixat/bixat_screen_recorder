//! The GStreamer recording pipeline, independent of where frames come from:
//!
//! ```text
//! <video source> ! video/x-raw,framerate=F ! videoconvert [! videoscale]
//!   ! video/x-raw,format=…,width=W,height=H ! <H.264 encoder> ! h264parse
//!   ! queue ! mp4mux fragment-duration=1000 ! filesink
//! <audio branch (audio.rs)> ! queue ! mp4mux
//! ```
//!
//! X11 passes `ximagesrc`; Wayland passes an `appsrc`. The file is a
//! fragmented MP4 while recording; [`remux_to_mp4`] turns it into a normal
//! one after EOS.
//!
//! Pauses: the probes that watch the raw video (`watch_frames`) and the raw
//! audio before the AAC encoder (`pause_audio`) drop buffers captured while
//! paused and move later ones back by the time paused, so the encoders and
//! the muxer see one continuous recording.

use super::audio;
use super::encoders::{missing_packages_message, pick_video};
use crate::api::recorder::AudioMode;
use crate::desktop::common::pause::PauseClock;
use crate::desktop::common::{err, ErrorCode};
use gstreamer as gst;
use gstreamer::prelude::*;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// How long `start` waits for the first frame.
const FIRST_FRAME_TIMEOUT: Duration = Duration::from_secs(10);
/// How long finishing (EOS through the encoder and muxer) may take.
const EOS_TIMEOUT: Duration = Duration::from_secs(20);

/// Extra time the muxer waits for a slow live source (see `build`).
const MUX_LATENCY: Duration = Duration::from_secs(1);

/// Application messages on the pipeline's bus.
const FIRST_FRAME: &str = "bixat-first-frame";
const STOP: &str = "bixat-stop";

/// Elements every recording needs besides the source and the encoder.
const VIDEO_CHAIN: &[&str] = &[
    "capsfilter",
    "videoconvert",
    "videoscale",
    "h264parse",
    "queue",
    "mp4mux",
    "filesink",
];

/// Initializes GStreamer once per process.
pub(crate) fn init() -> anyhow::Result<()> {
    static INIT: OnceLock<Result<(), String>> = OnceLock::new();
    INIT.get_or_init(|| gst::init().map_err(|e| e.to_string()))
        .clone()
        .map_err(|e| err(ErrorCode::Unsupported, format!("GStreamer: {e}")))
}

pub(crate) fn available(element: &str) -> bool {
    gst::ElementFactory::find(element).is_some()
}

/// Checks that every element is installed and picks the H.264 encoder;
/// `encoder_missing:` names the packages to install otherwise.
pub(crate) fn check_elements(source: &[&str], audio: AudioMode) -> anyhow::Result<&'static str> {
    let encoder = pick_video(&available);
    let mut missing: Vec<&str> = Vec::new();
    if encoder.is_none() {
        missing.push("x264enc");
    }
    for e in source
        .iter()
        .chain(VIDEO_CHAIN)
        .chain(audio::required_elements(audio))
    {
        if !available(e) && !missing.contains(e) {
            missing.push(e);
        }
    }
    match encoder {
        Some(encoder) if missing.is_empty() => Ok(encoder),
        _ => Err(err(
            ErrorCode::EncoderMissing,
            missing_packages_message(&missing),
        )),
    }
}

pub(crate) struct EncodeSpec {
    pub path: String,
    /// Output size (even). The source is scaled when it differs.
    pub width: u32,
    pub height: u32,
    pub scale: bool,
    pub fps: u32,
    pub bitrate_kbps: u32,
    pub encoder: &'static str,
    pub audio: AudioMode,
    /// The recording's pauses, shared with its cursor track.
    pub pauses: Arc<PauseClock>,
}

/// Times of the video source's buffers.
#[derive(Default)]
struct FrameTimes {
    /// (running time ns, `CLOCK_MONOTONIC` seconds) of the first buffer.
    first: Mutex<Option<(u64, f64)>>,
    /// Running time (ns) of the end of the last buffer.
    last_end: AtomicU64,
    /// `CLOCK_MONOTONIC` seconds (f64 bits) when the recorder handled the
    /// stop request and sent EOS; 0 until then.
    stop_host: AtomicU64,
    /// Audio sources that have not produced a buffer yet. Video is dropped
    /// until this is 0: the muxer writes its (fragmented) header once, so
    /// every track needs caps by then, and Pulse can take seconds to start.
    audio_pending: AtomicUsize,
}

/// How a recording ended.
pub(crate) enum Ending {
    /// `stop` was called.
    Stopped,
    /// The source failed (display gone, …); the file was finalized anyway.
    SourceLost(String),
}

pub(crate) struct Recorder {
    pipeline: gst::Pipeline,
    times: Arc<FrameTimes>,
    pauses: Arc<PauseClock>,
    pub has_audio: bool,
    pub width: u32,
    pub height: u32,
}

fn make(factory: &str) -> anyhow::Result<gst::Element> {
    gst::ElementFactory::make(factory)
        .build()
        .map_err(|_| anyhow::anyhow!("cannot create {factory}"))
}

/// Sets `property` from a string when the element has it. An enum value the
/// element doesn't offer (VA encoders list only the rate controls the
/// driver supports) is skipped with a warning instead of panicking.
fn set_if_present(element: &gst::Element, property: &str, value: &str) {
    let Some(pspec) = element.find_property(property) else {
        return;
    };
    if let Some(class) = gst::glib::EnumClass::with_type(pspec.value_type()) {
        if class.value_by_nick(value).is_none() {
            eprintln!(
                "bixat_screen_recorder: {} has no {property}={value}; keeping its default",
                element.name()
            );
            return;
        }
    }
    element.set_property_from_str(property, value);
}

/// Property settings for encoder `name`: `kbps` and a keyframe every 2 s.
fn encoder_settings(name: &str, kbps: u32, fps: u32) -> Vec<(&'static str, String)> {
    let gop = (fps * 2).to_string();
    match name {
        "x264enc" => vec![
            ("bitrate", kbps.to_string()),
            ("speed-preset", "veryfast".into()),
            // No lookahead: frames leave the encoder at once, so short
            // recordings and EOS don't wait on a frame queue.
            ("tune", "zerolatency".into()),
            ("key-int-max", gop),
        ],
        "openh264enc" => vec![("bitrate", (kbps * 1000).to_string()), ("gop-size", gop)],
        // VA encoders default to constant QP, which ignores `bitrate`.
        // CBR is the rate control VA drivers support most widely. Set
        // before the bitrate.
        "vah264enc" => vec![
            ("rate-control", "cbr".into()),
            ("bitrate", kbps.to_string()),
            ("key-int-max", gop),
        ],
        "vaapih264enc" => vec![
            ("rate-control", "cbr".into()),
            ("bitrate", kbps.to_string()),
            ("keyframe-period", gop),
        ],
        _ => Vec::new(),
    }
}

/// The encoder element, configured by [`encoder_settings`].
fn encoder(name: &str, kbps: u32, fps: u32) -> anyhow::Result<gst::Element> {
    let enc = make(name)?;
    for (property, value) in encoder_settings(name, kbps, fps) {
        set_if_present(&enc, property, &value);
    }
    Ok(enc)
}

/// The capsfilter of raw video the encoder takes.
fn raw_caps(spec: &EncodeSpec) -> gst::Caps {
    // VA encoders want NV12; the software ones I420 (4:2:0, plays anywhere).
    let format = if spec.encoder.starts_with("va") {
        "NV12"
    } else {
        "I420"
    };
    gst::Caps::builder("video/x-raw")
        .field("format", format)
        .field("width", spec.width as i32)
        .field("height", spec.height as i32)
        .field("pixel-aspect-ratio", gst::Fraction::new(1, 1))
        .build()
}

/// Builds the pipeline around `source` (which must have an always `src`
/// pad of raw video). Nothing runs until [`Recorder::start`].
pub(crate) fn build(source: gst::Element, spec: &EncodeSpec) -> anyhow::Result<Recorder> {
    let failed = |e: anyhow::Error| err(ErrorCode::Failed, format!("building the pipeline: {e}"));
    let pipeline = gst::Pipeline::new();
    // GStreamer's system clock is CLOCK_MONOTONIC, the clock of
    // `host_time_now`. Use it even when pulsesrc offers its own clock, so
    // buffer times map to host time.
    let clock = gst::SystemClock::obtain();
    clock.set_property("clock-type", gst::ClockType::Monotonic);
    pipeline.use_clock(Some(&clock));

    let times = Arc::new(FrameTimes::default());
    let has_audio = (|| -> anyhow::Result<bool> {
        let rate = gst::ElementFactory::make("capsfilter")
            .property(
                "caps",
                gst::Caps::builder("video/x-raw")
                    .field("framerate", gst::Fraction::new(spec.fps as i32, 1))
                    .build(),
            )
            .build()?;
        let mut video = vec![source.clone(), rate, make("videoconvert")?];
        if spec.scale {
            video.push(make("videoscale")?);
        }
        video.push(
            gst::ElementFactory::make("capsfilter")
                .property("caps", raw_caps(spec))
                .build()?,
        );
        video.push(encoder(spec.encoder, spec.bitrate_kbps, spec.fps)?);
        video.push(make("h264parse")?);
        video.push(make("queue")?);
        pipeline.add_many(&video)?;
        gst::Element::link_many(&video)?;

        let mux = make("mp4mux")?;
        // Fragmented while recording: a crash leaves a playable file.
        mux.set_property_from_str("fragment-duration", "1000");
        // The fragmented header is written once, when every stream has
        // caps or the aggregator times out; a track without caps then is
        // broken (timescale 0). Video waits for the audio sources (see
        // `FrameTimes::audio_pending`); this covers the AAC encoder's delay.
        mux.set_property_from_str("latency", &MUX_LATENCY.as_nanos().to_string());
        let sink = gst::ElementFactory::make("filesink")
            .property("location", &spec.path)
            // Don't wait for a preroll buffer to reach PLAYING.
            .property("async", false)
            .build()?;
        // Each fragment reaches the disk as it is written, not when 64 KB
        // have piled up (a still screen makes tiny fragments).
        sink.set_property_from_str("buffer-mode", "unbuffered");
        pipeline.add_many([&mux, &sink])?;
        video.last().unwrap().link(&mux)?;
        mux.link(&sink)?;

        let has_audio = match audio::branch(&pipeline, spec.audio)? {
            Some(branch) => {
                let queue = make("queue")?;
                pipeline.add(&queue)?;
                branch.output.link(&queue)?;
                queue.link(&mux)?;
                for src in &branch.sources {
                    watch_audio_start(src, &times)?;
                }
                gate_audio(&branch.encoder_input, &times)?;
                pause_audio(&branch.encoder_input, &times, &spec.pauses)?;
                true
            }
            None => false,
        };
        Ok(has_audio)
    })()
    .map_err(failed)?;

    watch_frames(&source, &pipeline, &times, &spec.pauses, spec.fps)?;
    Ok(Recorder {
        pipeline,
        times,
        pauses: spec.pauses.clone(),
        has_audio,
        width: spec.width,
        height: spec.height,
    })
}

/// Counts `source` in `audio_pending` until its first buffer.
fn watch_audio_start(source: &gst::Element, times: &Arc<FrameTimes>) -> anyhow::Result<()> {
    let pad = source
        .static_pad("src")
        .ok_or_else(|| anyhow::anyhow!("the audio source has no src pad"))?;
    times.audio_pending.fetch_add(1, Ordering::SeqCst);
    let times = times.clone();
    pad.add_probe(gst::PadProbeType::BUFFER, move |_, _| {
        times.audio_pending.fetch_sub(1, Ordering::SeqCst);
        gst::PadProbeReturn::Remove
    });
    Ok(())
}

/// Drops audio from before the first video frame, so both tracks start at
/// the first frame.
fn gate_audio(element: &gst::Element, times: &Arc<FrameTimes>) -> anyhow::Result<()> {
    // On the upstream src pad: dropping in a sink pad probe makes
    // GStreamer 1.20 log "gst_mini_object_unref: assertion 'mini_object !=
    // NULL' failed" through gstreamer-rs.
    let pad = element
        .static_pad("sink")
        .and_then(|p| p.peer())
        .ok_or_else(|| anyhow::anyhow!("{} is not linked", element.name()))?;
    let times = times.clone();
    pad.add_probe(gst::PadProbeType::BUFFER, move |pad, info| {
        let Some(buffer) = info.buffer() else {
            return gst::PadProbeReturn::Ok;
        };
        let first = times.first.lock().ok().and_then(|f| f.map(|(r, _)| r));
        let Some(first) = first else {
            return gst::PadProbeReturn::Drop;
        };
        let Some(start) = buffer.pts().map(|pts| running_time(pad, pts)) else {
            return gst::PadProbeReturn::Ok;
        };
        let end = start + buffer.duration().unwrap_or(gst::ClockTime::ZERO);
        if end.nseconds() <= first {
            gst::PadProbeReturn::Drop
        } else {
            // From here on everything passes.
            gst::PadProbeReturn::Remove
        }
    });
    Ok(())
}

/// Drops raw audio captured while paused and moves later buffers back by
/// the time paused (after [`gate_audio`], on the same pad).
fn pause_audio(
    element: &gst::Element,
    times: &Arc<FrameTimes>,
    pauses: &Arc<PauseClock>,
) -> anyhow::Result<()> {
    let pad = element
        .static_pad("sink")
        .and_then(|p| p.peer())
        .ok_or_else(|| anyhow::anyhow!("{} is not linked", element.name()))?;
    let times = times.clone();
    let pauses = pauses.clone();
    let shift = AtomicU64::new(0);
    pad.add_probe(gst::PadProbeType::BUFFER, move |pad, info| {
        let first = times.first.lock().ok().and_then(|f| *f);
        match retime(pad, info, first, &pauses, &shift) {
            Retimed::Drop => gst::PadProbeReturn::Drop,
            _ => gst::PadProbeReturn::Ok,
        }
    });
    Ok(())
}

enum Retimed {
    /// Captured inside a pause.
    Drop,
    /// Kept; its running time after moving it back.
    Keep(gst::ClockTime),
    /// No first frame or no timestamp yet: left alone.
    Untouched,
}

/// Maps the buffer in `info` through `pauses`: captured inside a pause, it
/// is to be dropped; after one, its PTS moves back by the time paused (and
/// the first buffer after a pause is marked DISCONT). `first` is the first
/// frame's (running time ns, host seconds); `shift` is the probe's last
/// shift in ns.
fn retime(
    pad: &gst::Pad,
    info: &mut gst::PadProbeInfo,
    first: Option<(u64, f64)>,
    pauses: &PauseClock,
    shift: &AtomicU64,
) -> Retimed {
    let Some((first_running, first_host)) = first else {
        return Retimed::Untouched;
    };
    let Some(pts) = info.buffer().and_then(|b| b.pts()) else {
        return Retimed::Untouched;
    };
    let running = running_time(pad, pts);
    let host = first_host + (running.nseconds() as f64 - first_running as f64) / 1e9;
    let Some(media) = pauses.media_time(first_host, host) else {
        return Retimed::Drop;
    };
    let paused_ns = (((host - first_host) - media).max(0.0) * 1e9) as u64;
    // Never move a buffer before the first frame.
    let paused_ns = paused_ns.min(running.nseconds().saturating_sub(first_running));
    if paused_ns == 0 {
        return Retimed::Keep(running);
    }
    let previous = shift.swap(paused_ns, Ordering::SeqCst);
    if let Some(buffer) = info.buffer_mut() {
        let buffer = buffer.make_mut();
        buffer.set_pts(pts.saturating_sub(gst::ClockTime::from_nseconds(paused_ns)));
        if let Some(dts) = buffer.dts() {
            buffer.set_dts(dts.saturating_sub(gst::ClockTime::from_nseconds(paused_ns)));
        }
        if previous != paused_ns {
            buffer.set_flags(gst::BufferFlags::DISCONT);
        }
    }
    Retimed::Keep(running.saturating_sub(gst::ClockTime::from_nseconds(paused_ns)))
}

/// `pts` on `pad`'s segment as pipeline running time.
fn running_time(pad: &gst::Pad, pts: gst::ClockTime) -> gst::ClockTime {
    pad.sticky_event::<gst::event::Segment>(0)
        .and_then(|e| {
            e.segment()
                .downcast_ref::<gst::ClockTime>()
                .and_then(|s| s.to_running_time(pts))
        })
        .unwrap_or(pts)
}

/// Drops video until the audio runs, then records the first buffer's host
/// time and the last buffer's end. Retimes around pauses (see [`retime`]).
fn watch_frames(
    source: &gst::Element,
    pipeline: &gst::Pipeline,
    times: &Arc<FrameTimes>,
    pauses: &Arc<PauseClock>,
    fps: u32,
) -> anyhow::Result<()> {
    let pad = source
        .static_pad("src")
        .ok_or_else(|| err(ErrorCode::Failed, "the video source has no src pad"))?;
    let times = times.clone();
    let pauses = pauses.clone();
    let shift = AtomicU64::new(0);
    let pipeline = pipeline.downgrade();
    let frame = gst::ClockTime::from_nseconds(1_000_000_000 / u64::from(fps.max(1)));
    pad.add_probe(gst::PadProbeType::BUFFER, move |pad, info| {
        if times.audio_pending.load(Ordering::SeqCst) > 0 {
            return gst::PadProbeReturn::Drop;
        }
        let Ok(mut first) = times.first.lock() else {
            return gst::PadProbeReturn::Ok;
        };
        let running = match retime(pad, info, *first, &pauses, &shift) {
            Retimed::Drop => return gst::PadProbeReturn::Drop,
            Retimed::Keep(running) => running,
            Retimed::Untouched => {
                let Some(pts) = info.buffer().and_then(|b| b.pts()) else {
                    return gst::PadProbeReturn::Ok;
                };
                running_time(pad, pts)
            }
        };
        let duration = info.buffer().and_then(|b| b.duration()).unwrap_or(frame);
        times
            .last_end
            .fetch_max((running + duration).nseconds(), Ordering::SeqCst);
        if first.is_none() {
            let Some(pipeline) = pipeline.upgrade() else {
                return gst::PadProbeReturn::Ok;
            };
            let base = pipeline.base_time().unwrap_or(gst::ClockTime::ZERO);
            let host = (base + running).nseconds() as f64 / 1e9;
            *first = Some((running.nseconds(), host));
            let _ = pipeline.post_message(
                gst::message::Application::builder(gst::Structure::new_empty(FIRST_FRAME)).build(),
            );
        }
        gst::PadProbeReturn::Ok
    });
    Ok(())
}

fn error_text(e: &gst::message::Error) -> String {
    let source = e
        .src()
        .map(|s| s.name().to_string())
        .unwrap_or_else(|| "pipeline".into());
    match e.debug() {
        Some(debug) => format!("{source}: {} ({debug})", e.error()),
        None => format!("{source}: {}", e.error()),
    }
}

fn is_source(message: &gst::message::Error) -> bool {
    message
        .src()
        .and_then(|s| s.downcast_ref::<gst::Element>())
        .is_some_and(|e| e.element_flags().contains(gst::ElementFlags::SOURCE))
}

impl Recorder {
    /// Plays the pipeline and waits for the first video frame. On error the
    /// pipeline is stopped (the caller removes the file).
    pub(crate) fn start(&self) -> anyhow::Result<()> {
        let result = self.start_inner();
        if result.is_err() {
            let _ = self.pipeline.set_state(gst::State::Null);
        }
        result
    }

    fn start_inner(&self) -> anyhow::Result<()> {
        let bus = self
            .pipeline
            .bus()
            .ok_or_else(|| err(ErrorCode::Failed, "the pipeline has no bus"))?;
        if self.pipeline.set_state(gst::State::Playing).is_err() {
            // The element that failed posted why.
            let why = bus
                .pop_filtered(&[gst::MessageType::Error])
                .and_then(|m| match m.view() {
                    gst::MessageView::Error(e) => Some(error_text(e)),
                    _ => None,
                })
                .unwrap_or_else(|| "cannot start the pipeline".into());
            return Err(err(ErrorCode::Failed, why));
        }
        let deadline = Instant::now() + FIRST_FRAME_TIMEOUT;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let Some(message) = bus.timed_pop_filtered(
                gst::ClockTime::from_nseconds(left.as_nanos() as u64),
                &[
                    gst::MessageType::Error,
                    gst::MessageType::Application,
                    gst::MessageType::Latency,
                ],
            ) else {
                let why = if self.times.audio_pending.load(Ordering::SeqCst) > 0 {
                    "no audio from PulseAudio"
                } else {
                    "no frames from the screen capture"
                };
                return Err(err(ErrorCode::Failed, why));
            };
            match message.view() {
                gst::MessageView::Latency(_) => {
                    let _ = self.pipeline.recalculate_latency();
                }
                gst::MessageView::Error(e) => return Err(err(ErrorCode::Failed, error_text(e))),
                gst::MessageView::Application(a)
                    if a.structure().is_some_and(|s| s.name() == FIRST_FRAME) =>
                {
                    return Ok(())
                }
                _ => {}
            }
        }
    }

    /// Stops the pipeline without finalizing the file.
    pub(crate) fn abort(&self) {
        let _ = self.pipeline.set_state(gst::State::Null);
    }

    /// From now on, captured frames and audio are dropped until
    /// [`Recorder::resume`]. Does nothing when already paused.
    pub(crate) fn pause(&self) {
        self.pauses.pause(super::host_time_now());
    }

    /// Ends the current pause. Does nothing when not paused.
    pub(crate) fn resume(&self) {
        self.pauses.resume(super::host_time_now());
    }

    /// Asks [`Recorder::run`] to finish the recording.
    pub(crate) fn request_stop(&self) {
        let _ = self.pipeline.post_message(
            gst::message::Application::builder(gst::Structure::new_empty(STOP)).build(),
        );
    }

    /// Handles the bus until the recording has ended (EOS reached the file),
    /// then stops the pipeline.
    pub(crate) fn run(&self) -> anyhow::Result<Ending> {
        let result = self.run_inner();
        let _ = self.pipeline.set_state(gst::State::Null);
        result
    }

    fn run_inner(&self) -> anyhow::Result<Ending> {
        let bus = self
            .pipeline
            .bus()
            .ok_or_else(|| err(ErrorCode::Failed, "the pipeline has no bus"))?;
        let mut ending: Option<Ending> = None;
        let mut deadline: Option<Instant> = None;
        loop {
            let timeout = deadline.map(|d| {
                gst::ClockTime::from_nseconds(
                    d.saturating_duration_since(Instant::now()).as_nanos() as u64,
                )
            });
            let Some(message) = bus.timed_pop_filtered(
                timeout,
                &[
                    gst::MessageType::Eos,
                    gst::MessageType::Error,
                    gst::MessageType::Application,
                    gst::MessageType::Latency,
                ],
            ) else {
                return Err(err(
                    ErrorCode::Failed,
                    "the recording did not finish in time",
                ));
            };
            match message.view() {
                gst::MessageView::Eos(_) => return Ok(ending.unwrap_or(Ending::Stopped)),
                // A live source's latency changed (Pulse adjusts its buffer).
                gst::MessageView::Latency(_) => {
                    let _ = self.pipeline.recalculate_latency();
                }
                gst::MessageView::Application(a)
                    if a.structure().is_some_and(|s| s.name() == STOP) =>
                {
                    if ending.is_none() {
                        self.times
                            .stop_host
                            .store(super::host_time_now().to_bits(), Ordering::SeqCst);
                        ending = Some(Ending::Stopped);
                        deadline = Some(Instant::now() + EOS_TIMEOUT);
                        self.pipeline.send_event(gst::event::Eos::new());
                    }
                }
                gst::MessageView::Error(e) if ending.is_none() && is_source(e) => {
                    // A source failed (it pushes EOS itself): finish the file
                    // with what was recorded.
                    ending = Some(Ending::SourceLost(error_text(e)));
                    deadline = Some(Instant::now() + EOS_TIMEOUT);
                    self.pipeline.send_event(gst::event::Eos::new());
                }
                gst::MessageView::Error(e) => {
                    return Err(err(ErrorCode::Failed, error_text(e)));
                }
                _ => {}
            }
        }
    }

    /// `CLOCK_MONOTONIC` seconds of the first frame.
    pub(crate) fn first_frame_host_time(&self) -> Option<f64> {
        self.times.first.lock().ok().and_then(|f| f.map(|(_, h)| h))
    }

    /// `CLOCK_MONOTONIC` seconds when the recorder acted on the stop request
    /// (the moment the recording's end is decided), for tests.
    #[cfg(test)]
    pub(crate) fn stop_host_time(&self) -> Option<f64> {
        match self.times.stop_host.load(Ordering::SeqCst) {
            0 => None,
            bits => Some(f64::from_bits(bits)),
        }
    }

    /// From the first frame to the end of the last one.
    pub(crate) fn duration_ms(&self) -> u64 {
        let first = self
            .times
            .first
            .lock()
            .ok()
            .and_then(|f| f.map(|(r, _)| r))
            .unwrap_or(0);
        self.times
            .last_end
            .load(Ordering::SeqCst)
            .saturating_sub(first)
            / 1_000_000
    }
}

/// Rewrites the fragmented MP4 at `path` as a normal MP4 (streams copied)
/// via `<path>.tmp`, then replaces `path`. On failure the fragmented file
/// stays (it plays too) and the error is returned.
pub(crate) fn remux_to_mp4(path: &str) -> anyhow::Result<()> {
    let tmp = format!("{path}.tmp");
    let result = copy_streams(path, &tmp)
        .and_then(|()| std::fs::rename(&tmp, path).map_err(anyhow::Error::from));
    if let Err(e) = result {
        let _ = std::fs::remove_file(&tmp);
        return Err(err(ErrorCode::Failed, format!("remux failed: {e}")));
    }
    Ok(())
}

/// `filesrc ! qtdemux`, each stream `! queue ! mp4mux ! filesink`.
fn copy_streams(from: &str, to: &str) -> anyhow::Result<()> {
    let pipeline = gst::Pipeline::new();
    let src = gst::ElementFactory::make("filesrc")
        .property("location", from)
        .build()?;
    let demux = make("qtdemux")?;
    let mux = make("mp4mux")?;
    let sink = gst::ElementFactory::make("filesink")
        .property("location", to)
        .build()?;
    pipeline.add_many([&src, &demux, &mux, &sink])?;
    src.link(&demux)?;
    mux.link(&sink)?;
    let weak = pipeline.downgrade();
    demux.connect_pad_added(move |_, pad| {
        let template = if pad.name().starts_with("video") {
            "video_%u"
        } else if pad.name().starts_with("audio") {
            "audio_%u"
        } else {
            return;
        };
        let Some(pipeline) = weak.upgrade() else {
            return;
        };
        // Unbounded: qtdemux reads fragment by fragment, so one stream can
        // run ahead of the other by up to a fragment; a full queue would
        // block it while mp4mux waits for the other stream.
        let Ok(queue) = gst::ElementFactory::make("queue")
            .property("max-size-buffers", 0u32)
            .property("max-size-bytes", 0u32)
            .property("max-size-time", 0u64)
            .build()
        else {
            return;
        };
        let Some(mux_pad) = mux.request_pad_simple(template) else {
            return;
        };
        let linked = pipeline.add(&queue).is_ok()
            && queue
                .static_pad("src")
                .is_some_and(|q| q.link(&mux_pad).is_ok())
            && queue
                .static_pad("sink")
                .is_some_and(|q| pad.link(&q).is_ok());
        if linked {
            let _ = queue.sync_state_with_parent();
        }
    });
    let bus = pipeline
        .bus()
        .ok_or_else(|| anyhow::anyhow!("the pipeline has no bus"))?;
    pipeline.set_state(gst::State::Playing)?;
    // Copying is disk-bound: allow 60 s plus 1 s per 20 MB.
    let size = std::fs::metadata(from).map(|m| m.len()).unwrap_or(0);
    let timeout = gst::ClockTime::from_seconds(60 + size / 20_000_000);
    let result =
        match bus.timed_pop_filtered(timeout, &[gst::MessageType::Eos, gst::MessageType::Error]) {
            Some(m) => match m.view() {
                gst::MessageView::Error(e) => Err(anyhow::anyhow!(error_text(e))),
                _ => Ok(()),
            },
            None => Err(anyhow::anyhow!("timed out")),
        };
    let _ = pipeline.set_state(gst::State::Null);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The nick of an enum property, e.g. "cbr".
    fn enum_nick(element: &gst::Element, property: &str) -> String {
        let value = element.property_value(property);
        let (_, v) = gst::glib::EnumValue::from_value(&value).expect("an enum property");
        v.nick().to_string()
    }

    /// The configured encoder, or `None` (printed) when it isn't installed.
    fn configured(name: &str) -> Option<gst::Element> {
        init().unwrap();
        if !available(name) {
            println!("SKIPPED: {name} is not in the GStreamer registry");
            return None;
        }
        Some(encoder(name, 5000, 30).unwrap())
    }

    fn setting(name: &str, property: &str) -> Option<String> {
        encoder_settings(name, 5000, 30)
            .into_iter()
            .find(|(p, _)| *p == property)
            .map(|(_, v)| v)
    }

    // VA encoders default to constant QP, which ignores `bitrate`.
    #[test]
    fn va_encoders_set_a_bitrate_rate_control() {
        for name in ["vah264enc", "vaapih264enc"] {
            assert_eq!(
                setting(name, "rate-control").as_deref(),
                Some("cbr"),
                "{name}"
            );
            assert_eq!(setting(name, "bitrate").as_deref(), Some("5000"), "{name}");
        }
    }

    #[test]
    fn rate_control_is_set_before_bitrate() {
        // Some encoders clamp or ignore bitrate set while in CQP mode.
        for name in ["vah264enc", "vaapih264enc"] {
            let order: Vec<_> = encoder_settings(name, 5000, 30)
                .into_iter()
                .map(|(p, _)| p)
                .collect();
            let rc = order.iter().position(|p| *p == "rate-control");
            let br = order.iter().position(|p| *p == "bitrate");
            assert!(rc.is_some() && rc < br, "{name}: {order:?}");
        }
    }

    #[test]
    fn vah264enc_uses_bitrate_rate_control() {
        let Some(enc) = configured("vah264enc") else {
            return;
        };
        assert_eq!(enum_nick(&enc, "rate-control"), "cbr");
        assert_eq!(enc.property::<u32>("bitrate"), 5000);
        assert_eq!(enc.property::<u32>("key-int-max"), 60);
    }

    #[test]
    fn vaapih264enc_uses_bitrate_rate_control() {
        let Some(enc) = configured("vaapih264enc") else {
            return;
        };
        assert_eq!(enum_nick(&enc, "rate-control"), "cbr");
        assert_eq!(enc.property::<u32>("bitrate"), 5000);
        assert_eq!(enc.property::<u32>("keyframe-period"), 60);
    }

    #[test]
    fn x264enc_gets_bitrate_and_gop() {
        let Some(enc) = configured("x264enc") else {
            return;
        };
        assert_eq!(enc.property::<u32>("bitrate"), 5000);
        assert_eq!(enc.property::<u32>("key-int-max"), 60);
        assert_eq!(enum_nick(&enc, "speed-preset"), "veryfast");
    }

    #[test]
    fn unknown_enum_value_is_skipped() {
        let Some(enc) = configured("x264enc") else {
            return;
        };
        set_if_present(&enc, "speed-preset", "no-such-preset");
        assert_eq!(enum_nick(&enc, "speed-preset"), "veryfast");
    }

    #[test]
    fn openh264enc_gets_bitrate_in_bits() {
        let Some(enc) = configured("openh264enc") else {
            return;
        };
        assert_eq!(enc.property::<u32>("bitrate"), 5_000_000);
        assert_eq!(enc.property::<u32>("gop-size"), 60);
    }
}
