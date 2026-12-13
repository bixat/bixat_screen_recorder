//! WASAPI input: loopback of the default playback device (system audio) and
//! the default microphone, each on its own thread, delivered as 48 kHz
//! stereo i16. `Both` mixes the two with `mix_i16`.

use super::support::{device_enumerator, Com};
use crate::api::recorder::AudioMode;
use crate::desktop::common::audio_mix::mix_i16;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;
use windows::Win32::Media::Audio::{
    eCapture, eConsole, eRender, IAudioCaptureClient, IAudioClient, AUDCLNT_BUFFERFLAGS_SILENT,
    AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_LOOPBACK,
    AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, WAVEFORMATEX, WAVE_FORMAT_PCM,
};
use windows::Win32::System::Com::CLSCTX_ALL;

pub(crate) const SAMPLE_RATE: u32 = 48_000;
pub(crate) const CHANNELS: u16 = 2;

/// At most this much unread audio is kept per source (oldest dropped).
const MAX_QUEUED_SAMPLES: usize = SAMPLE_RATE as usize * CHANNELS as usize * 2;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// What the default playback device plays.
    Loopback,
    /// The default microphone.
    Mic,
}

/// One WASAPI capture thread and the samples it has produced.
struct Source {
    stop: Arc<AtomicBool>,
    queue: Arc<Mutex<VecDeque<i16>>>,
    thread: Option<JoinHandle<()>>,
}

impl Source {
    /// Starts the thread and waits until WASAPI is running (or failed).
    fn start(kind: Kind) -> anyhow::Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let queue = Arc::new(Mutex::new(VecDeque::new()));
        let (ready_tx, ready_rx) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name(match kind {
                Kind::Loopback => "bixat-audio-system".into(),
                Kind::Mic => "bixat-audio-mic".into(),
            })
            .spawn({
                let stop = stop.clone();
                let queue = queue.clone();
                move || run(kind, &stop, &queue, ready_tx)
            })?;
        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Source {
                stop,
                queue,
                thread: Some(thread),
            }),
            Ok(Err(e)) => {
                let _ = thread.join();
                Err(anyhow::anyhow!(
                    "{} audio: {e}",
                    if kind == Kind::Loopback {
                        "system"
                    } else {
                        "microphone"
                    }
                ))
            }
            Err(_) => {
                let _ = thread.join();
                Err(anyhow::anyhow!("audio thread ended during start"))
            }
        }
    }

    /// Takes exactly `n` samples, padding with silence when fewer arrived.
    fn take(&self, n: usize) -> Vec<i16> {
        let mut out = Vec::with_capacity(n);
        if let Ok(mut queue) = self.queue.lock() {
            let available = queue.len().min(n);
            out.extend(queue.drain(..available));
        }
        out.resize(n, 0);
        out
    }

    fn clear(&self) {
        if let Ok(mut queue) = self.queue.lock() {
            queue.clear();
        }
    }
}

impl Drop for Source {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn run(
    kind: Kind,
    stop: &AtomicBool,
    queue: &Mutex<VecDeque<i16>>,
    ready: mpsc::Sender<windows::core::Result<()>>,
) {
    let _com = Com::init();
    let (client, capture) = match open(kind) {
        Ok(v) => v,
        Err(e) => {
            let _ = ready.send(Err(e));
            return;
        }
    };
    let _ = ready.send(Ok(()));
    while !stop.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(10));
        if drain(&capture, queue).is_err() {
            // Device removed or format changed: the track goes silent
            // (the writer pads it) instead of failing the recording.
            break;
        }
    }
    // SAFETY: the client was started in `open`.
    let _ = unsafe { client.Stop() };
}

/// Opens the default endpoint in shared mode as 48 kHz stereo i16 (Windows
/// converts from the mix format) and starts it.
fn open(kind: Kind) -> windows::core::Result<(IAudioClient, IAudioCaptureClient)> {
    let enumerator = device_enumerator()?;
    let flow = if kind == Kind::Loopback {
        eRender
    } else {
        eCapture
    };
    let block_align = CHANNELS * 2;
    let format = WAVEFORMATEX {
        wFormatTag: WAVE_FORMAT_PCM as u16,
        nChannels: CHANNELS,
        nSamplesPerSec: SAMPLE_RATE,
        nAvgBytesPerSec: SAMPLE_RATE * u32::from(block_align),
        nBlockAlign: block_align,
        wBitsPerSample: 16,
        cbSize: 0,
    };
    let mut flags = AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
    if kind == Kind::Loopback {
        flags |= AUDCLNT_STREAMFLAGS_LOOPBACK;
    }
    // SAFETY: COM is initialized on this thread; `format` outlives the call.
    unsafe {
        let device = enumerator.GetDefaultAudioEndpoint(flow, eConsole)?;
        let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
        // 200 ms buffer (in 100 ns units); polled every 10 ms.
        client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 2_000_000, 0, &format, None)?;
        let capture: IAudioCaptureClient = client.GetService()?;
        client.Start()?;
        Ok((client, capture))
    }
}

/// Moves every available packet into `queue`.
fn drain(capture: &IAudioCaptureClient, queue: &Mutex<VecDeque<i16>>) -> windows::core::Result<()> {
    loop {
        // SAFETY: `capture` belongs to a started client on this thread.
        let packet = unsafe { capture.GetNextPacketSize()? };
        if packet == 0 {
            return Ok(());
        }
        let mut data: *mut u8 = std::ptr::null_mut();
        let mut frames = 0u32;
        let mut flags = 0u32;
        // SAFETY: out-pointers are valid; the buffer is released below.
        unsafe { capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None)? };
        let samples = frames as usize * usize::from(CHANNELS);
        if let Ok(mut queue) = queue.lock() {
            if flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0 || data.is_null() {
                queue.extend(std::iter::repeat_n(0i16, samples));
            } else {
                // SAFETY: WASAPI hands out `frames` frames of the format we
                // asked for (16-bit stereo), suitably aligned for i16.
                let pcm = unsafe { std::slice::from_raw_parts(data as *const i16, samples) };
                queue.extend(pcm.iter().copied());
            }
            let excess = queue.len().saturating_sub(MAX_QUEUED_SAMPLES);
            queue.drain(..excess);
        }
        // SAFETY: releases the buffer obtained above.
        unsafe { capture.ReleaseBuffer(frames)? };
    }
}

/// The audio sources of one recording.
pub(crate) struct AudioInput {
    sources: Vec<Source>,
}

impl AudioInput {
    /// `None` for [`AudioMode::None`].
    pub(crate) fn start(mode: AudioMode) -> anyhow::Result<Option<Self>> {
        let kinds: &[Kind] = match mode {
            AudioMode::None => return Ok(None),
            AudioMode::System => &[Kind::Loopback],
            AudioMode::Mic => &[Kind::Mic],
            AudioMode::Both => &[Kind::Loopback, Kind::Mic],
        };
        let sources = kinds
            .iter()
            .map(|&kind| Source::start(kind))
            .collect::<anyhow::Result<Vec<_>>>()?;
        Ok(Some(AudioInput { sources }))
    }

    /// Drops what was captured so far (before the first video frame).
    pub(crate) fn clear(&self) {
        for s in &self.sources {
            s.clear();
        }
    }

    /// The next `frames` stereo frames, mixed, padded with silence.
    pub(crate) fn read(&self, frames: usize) -> Vec<i16> {
        let n = frames * usize::from(CHANNELS);
        self.sources
            .iter()
            .map(|s| s.take(n))
            .reduce(|a, b| mix_i16(&a, &b))
            .unwrap_or_else(|| vec![0; n])
    }
}
