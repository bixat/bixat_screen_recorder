//! Media Foundation sink writer: H.264 (hardware MFT preferred) + AAC
//! 48 kHz stereo 160 kbps, written as fragmented MP4 while recording so a
//! crash leaves a playable file. [`remux_to_mp4`] turns it into a normal
//! MP4 on stop.

use super::audio::{CHANNELS, SAMPLE_RATE};
use crate::desktop::common::{err, ErrorCode};
use std::path::Path;
use windows::core::{GUID, HSTRING};
use windows::Win32::Media::MediaFoundation::{
    eAVEncH264VProfile_High, IMFAttributes, IMFByteStream, IMFMediaType, IMFSample, IMFSinkWriter,
    MFAudioFormat_AAC, MFAudioFormat_PCM, MFCreateAttributes, MFCreateMediaType,
    MFCreateMemoryBuffer, MFCreateSample, MFCreateSinkWriterFromURL, MFCreateSourceReaderFromURL,
    MFMediaType_Audio, MFMediaType_Video, MFTranscodeContainerType_FMPEG4,
    MFTranscodeContainerType_MPEG4, MFVideoFormat_H264, MFVideoFormat_RGB32,
    MFVideoInterlace_Progressive, MF_E_INVALIDMEDIATYPE, MF_E_TOPO_CODEC_NOT_FOUND,
    MF_MT_AUDIO_AVG_BYTES_PER_SECOND, MF_MT_AUDIO_BITS_PER_SAMPLE, MF_MT_AUDIO_BLOCK_ALIGNMENT,
    MF_MT_AUDIO_NUM_CHANNELS, MF_MT_AUDIO_SAMPLES_PER_SECOND, MF_MT_AVG_BITRATE,
    MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE,
    MF_MT_MAJOR_TYPE, MF_MT_MPEG2_PROFILE, MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE,
    MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, MF_SOURCE_READERF_ENDOFSTREAM,
    MF_SOURCE_READERF_ERROR, MF_SOURCE_READERF_STREAMTICK, MF_SOURCE_READER_ANY_STREAM,
    MF_TRANSCODE_CONTAINERTYPE,
};

/// AAC at 160 kbps (the attribute is in bytes per second).
const AAC_BYTES_PER_SECOND: u32 = 160_000 / 8;

#[derive(Clone)]
pub(crate) struct EncoderConfig {
    pub path: String,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate_kbps: u32,
    pub audio: bool,
}

/// Writer setups, best first. Hardware encoders may refuse system-memory
/// frames only once data flows, and the fragmented-MP4 sink may refuse the
/// encoder's output, so a later setup is also tried when the first video
/// sample fails.
const ATTEMPTS: [Attempt; 3] = [
    Attempt {
        fragmented: true,
        hardware: true,
    },
    Attempt {
        fragmented: true,
        hardware: false,
    },
    Attempt {
        fragmented: false,
        hardware: false,
    },
];

#[derive(Clone, Copy)]
struct Attempt {
    fragmented: bool,
    hardware: bool,
}

pub(crate) struct Encoder {
    cfg: EncoderConfig,
    /// `None` only while switching to the next setup.
    writer: Option<IMFSinkWriter>,
    video: u32,
    audio: Option<u32>,
    frame_bytes: usize,
    /// Index into [`ATTEMPTS`] of the current writer.
    attempt: usize,
    /// No video sample was accepted yet (a failure may still fall back).
    pristine: bool,
}

fn attributes(size: u32) -> windows::core::Result<IMFAttributes> {
    let mut attrs = None;
    // SAFETY: valid out slot.
    unsafe { MFCreateAttributes(&mut attrs, size)? };
    attrs.ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_FAIL))
}

fn pack(hi: u32, lo: u32) -> u64 {
    (u64::from(hi) << 32) | u64::from(lo)
}

fn media_type(major: &GUID, subtype: &GUID) -> windows::core::Result<IMFMediaType> {
    // SAFETY: plain MF calls on a fresh media type.
    unsafe {
        let t = MFCreateMediaType()?;
        t.SetGUID(&MF_MT_MAJOR_TYPE, major)?;
        t.SetGUID(&MF_MT_SUBTYPE, subtype)?;
        Ok(t)
    }
}

fn video_type(subtype: &GUID, cfg: &EncoderConfig) -> windows::core::Result<IMFMediaType> {
    let t = media_type(&MFMediaType_Video, subtype)?;
    // SAFETY: setting attributes on a valid media type.
    unsafe {
        t.SetUINT64(&MF_MT_FRAME_SIZE, pack(cfg.width, cfg.height))?;
        t.SetUINT64(&MF_MT_FRAME_RATE, pack(cfg.fps, 1))?;
        t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack(1, 1))?;
        t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
    }
    Ok(t)
}

fn audio_type(subtype: &GUID) -> windows::core::Result<IMFMediaType> {
    let t = media_type(&MFMediaType_Audio, subtype)?;
    let block = u32::from(CHANNELS) * 2;
    // SAFETY: setting attributes on a valid media type.
    unsafe {
        t.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        t.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, SAMPLE_RATE)?;
        t.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, u32::from(CHANNELS))?;
        if *subtype == MFAudioFormat_AAC {
            t.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, AAC_BYTES_PER_SECOND)?;
        } else {
            t.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, block)?;
            t.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, SAMPLE_RATE * block)?;
        }
    }
    Ok(t)
}

type Writer = (IMFSinkWriter, u32, Option<u32>);

fn create_writer(cfg: &EncoderConfig, attempt: Attempt) -> windows::core::Result<Writer> {
    let attrs = attributes(3)?;
    let container = if attempt.fragmented {
        MFTranscodeContainerType_FMPEG4
    } else {
        MFTranscodeContainerType_MPEG4
    };
    // SAFETY: MF is started by the caller; all objects are valid.
    unsafe {
        attrs.SetGUID(&MF_TRANSCODE_CONTAINERTYPE, &container)?;
        attrs.SetUINT32(
            &MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS,
            u32::from(attempt.hardware),
        )?;
        let writer = MFCreateSinkWriterFromURL(
            &HSTRING::from(cfg.path.as_str()),
            None::<&IMFByteStream>,
            &attrs,
        )?;

        let out = video_type(&MFVideoFormat_H264, cfg)?;
        out.SetUINT32(&MF_MT_AVG_BITRATE, cfg.bitrate_kbps.saturating_mul(1000))?;
        out.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_High.0 as u32)?;
        let video = writer.AddStream(&out)?;
        let input = video_type(&MFVideoFormat_RGB32, cfg)?;
        // Positive stride: rows are top-down (RGB defaults to bottom-up).
        input.SetUINT32(&MF_MT_DEFAULT_STRIDE, cfg.width * 4)?;
        writer.SetInputMediaType(video, &input, None)?;

        let audio = if cfg.audio {
            let stream = writer.AddStream(&audio_type(&MFAudioFormat_AAC)?)?;
            writer.SetInputMediaType(stream, &audio_type(&MFAudioFormat_PCM)?, None)?;
            Some(stream)
        } else {
            None
        };
        writer.BeginWriting()?;
        Ok((writer, video, audio))
    }
}

/// The first of `ATTEMPTS[from..]` that opens.
fn open_from(cfg: &EncoderConfig, from: usize) -> windows::core::Result<(usize, Writer)> {
    let mut last = windows::core::Error::from(windows::Win32::Foundation::E_FAIL);
    for (i, attempt) in ATTEMPTS.iter().enumerate().skip(from) {
        match create_writer(cfg, *attempt) {
            Ok(w) => return Ok((i, w)),
            Err(e) => last = e,
        }
    }
    Err(last)
}

impl Encoder {
    /// Opens `cfg.path` for writing with the first setup that works.
    pub(crate) fn create(cfg: EncoderConfig) -> anyhow::Result<Self> {
        let (attempt, (writer, video, audio)) = open_from(&cfg, 0).map_err(|e| {
            if e.code() == MF_E_TOPO_CODEC_NOT_FOUND || e.code() == MF_E_INVALIDMEDIATYPE {
                err(
                    ErrorCode::EncoderMissing,
                    format!("no H.264/AAC encoder: {e}"),
                )
            } else {
                err(ErrorCode::Failed, format!("cannot open {}: {e}", cfg.path))
            }
        })?;
        Ok(Encoder {
            frame_bytes: cfg.width as usize * cfg.height as usize * 4,
            cfg,
            writer: Some(writer),
            video,
            audio,
            attempt,
            pristine: true,
        })
    }

    fn writer(&self) -> windows::core::Result<&IMFSinkWriter> {
        self.writer
            .as_ref()
            .ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_UNEXPECTED))
    }

    /// Whether the file is fragmented MP4 (and needs [`remux_to_mp4`]).
    pub(crate) fn fragmented(&self) -> bool {
        ATTEMPTS[self.attempt].fragmented
    }

    fn sample(bytes: &[u8], time: i64, duration: i64) -> windows::core::Result<IMFSample> {
        // SAFETY: the buffer is locked while copying exactly its length.
        unsafe {
            let buffer = MFCreateMemoryBuffer(bytes.len() as u32)?;
            let mut data: *mut u8 = std::ptr::null_mut();
            buffer.Lock(&mut data, None, None)?;
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), data, bytes.len());
            buffer.Unlock()?;
            buffer.SetCurrentLength(bytes.len() as u32)?;
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime(time)?;
            sample.SetSampleDuration(duration)?;
            Ok(sample)
        }
    }

    /// One BGRA frame (tightly packed, video size) at `time` (100 ns units).
    pub(crate) fn write_video(
        &mut self,
        bgra: &[u8],
        time: i64,
        duration: i64,
    ) -> windows::core::Result<()> {
        if bgra.len() != self.frame_bytes {
            return Err(windows::core::Error::from(
                windows::Win32::Foundation::E_INVALIDARG,
            ));
        }
        let sample = Self::sample(bgra, time, duration)?;
        loop {
            // SAFETY: valid writer and stream index.
            match unsafe { self.writer()?.WriteSample(self.video, &sample) } {
                Ok(()) => {
                    self.pristine = false;
                    return Ok(());
                }
                Err(e) if !self.pristine || self.attempt + 1 >= ATTEMPTS.len() => return Err(e),
                Err(_) => {
                    // Nothing useful was written yet: release the file and
                    // start it over with the next setup.
                    self.writer = None;
                    let (attempt, (writer, video, audio)) = open_from(&self.cfg, self.attempt + 1)?;
                    self.attempt = attempt;
                    self.writer = Some(writer);
                    self.video = video;
                    self.audio = audio;
                }
            }
        }
    }

    /// Interleaved 48 kHz stereo PCM starting at `time` (100 ns units).
    pub(crate) fn write_audio(&self, pcm: &[i16], time: i64) -> windows::core::Result<()> {
        let Some(stream) = self.audio else {
            return Ok(());
        };
        if pcm.is_empty() {
            return Ok(());
        }
        let frames = (pcm.len() / usize::from(CHANNELS)) as i64;
        let duration = frames * 10_000_000 / i64::from(SAMPLE_RATE);
        let bytes: Vec<u8> = pcm.iter().flat_map(|s| s.to_le_bytes()).collect();
        let sample = Self::sample(&bytes, time, duration)?;
        // SAFETY: valid writer and stream index.
        unsafe { self.writer()?.WriteSample(stream, &sample) }
    }

    pub(crate) fn has_audio(&self) -> bool {
        self.audio.is_some()
    }

    /// Finishes the fragmented MP4.
    pub(crate) fn finish(self) -> windows::core::Result<()> {
        // SAFETY: valid writer; called once.
        unsafe { self.writer()?.Finalize() }
    }
}

/// Rewrites the fragmented MP4 at `path` as a normal MP4 (streams copied,
/// not re-encoded) via `<path>.tmp`, then replaces `path`. On failure the
/// fragmented file stays (it plays too) and the error is returned.
pub(crate) fn remux_to_mp4(path: &str) -> anyhow::Result<()> {
    let tmp = format!("{path}.tmp");
    let result = copy_streams(path, &tmp);
    if let Err(e) = result {
        let _ = std::fs::remove_file(&tmp);
        return Err(err(ErrorCode::Failed, format!("remux failed: {e}")));
    }
    std::fs::rename(&tmp, Path::new(path)).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        err(ErrorCode::Failed, format!("cannot replace {path}: {e}"))
    })
}

fn copy_streams(src: &str, dst: &str) -> windows::core::Result<()> {
    // SAFETY: MF is started by the caller; all objects are valid and used on
    // this thread only. Reader and writer are released before returning.
    unsafe {
        let reader = MFCreateSourceReaderFromURL(&HSTRING::from(src), None)?;
        let attrs = attributes(1)?;
        attrs.SetGUID(&MF_TRANSCODE_CONTAINERTYPE, &MFTranscodeContainerType_MPEG4)?;
        let writer =
            MFCreateSinkWriterFromURL(&HSTRING::from(dst), None::<&IMFByteStream>, &attrs)?;

        // Reader stream index → writer stream index.
        let mut streams: Vec<u32> = Vec::new();
        while let Ok(native) = reader.GetNativeMediaType(streams.len() as u32, 0) {
            reader.SetStreamSelection(streams.len() as u32, true)?;
            let index = writer.AddStream(&native)?;
            writer.SetInputMediaType(index, &native, None)?;
            streams.push(index);
        }
        if streams.is_empty() {
            return Err(windows::core::Error::from(
                windows::Win32::Foundation::E_FAIL,
            ));
        }
        writer.BeginWriting()?;

        let mut ended = vec![false; streams.len()];
        while ended.iter().any(|e| !e) {
            let mut index = 0u32;
            let mut flags = 0u32;
            let mut time = 0i64;
            let mut sample: Option<IMFSample> = None;
            reader.ReadSample(
                MF_SOURCE_READER_ANY_STREAM.0 as u32,
                0,
                Some(&mut index),
                Some(&mut flags),
                Some(&mut time),
                Some(&mut sample),
            )?;
            if flags & (MF_SOURCE_READERF_ERROR.0 as u32) != 0 {
                return Err(windows::core::Error::from(
                    windows::Win32::Foundation::E_FAIL,
                ));
            }
            let Some(&out) = streams.get(index as usize) else {
                continue;
            };
            if let Some(sample) = sample {
                writer.WriteSample(out, &sample)?;
            }
            if flags & (MF_SOURCE_READERF_STREAMTICK.0 as u32) != 0 {
                writer.SendStreamTick(out, time)?;
            }
            if flags & (MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 {
                ended[index as usize] = true;
            }
        }
        writer.Finalize()?;
    }
    Ok(())
}

/// Drives the encoder with synthetic frames and a tone, so the MF paths are
/// tested without capture or audio devices.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::windows::support::{Com, MediaFoundation};
    use windows::Win32::Media::MediaFoundation::{MF_PD_DURATION, MF_SOURCE_READER_MEDIASOURCE};

    /// Top-level MP4 box types, in order.
    fn top_level_boxes(path: &str) -> Vec<String> {
        let data = std::fs::read(path).expect("read MP4");
        let mut boxes = Vec::new();
        let mut at = 0usize;
        while at + 8 <= data.len() {
            let mut size = u32::from_be_bytes(data[at..at + 4].try_into().unwrap()) as usize;
            boxes.push(String::from_utf8_lossy(&data[at + 4..at + 8]).into_owned());
            if size == 1 && at + 16 <= data.len() {
                size = u64::from_be_bytes(data[at + 8..at + 16].try_into().unwrap()) as usize;
            } else if size == 0 {
                break;
            }
            if size < 8 {
                break;
            }
            at += size;
        }
        boxes
    }

    /// (duration in seconds, has an audio stream).
    fn probe(path: &str) -> (f64, bool) {
        // SAFETY: MF is started by the caller; plain reads.
        unsafe {
            let reader = MFCreateSourceReaderFromURL(&HSTRING::from(path), None).expect("open MP4");
            let duration = reader
                .GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION)
                .ok()
                .and_then(|v| u64::try_from(&v).ok())
                .unwrap_or(0);
            let mut has_audio = false;
            let mut i = 0;
            while let Ok(t) = reader.GetNativeMediaType(i, 0) {
                if t.GetGUID(&MF_MT_MAJOR_TYPE).ok() == Some(MFMediaType_Audio) {
                    has_audio = true;
                }
                i += 1;
            }
            (duration as f64 / 1e7, has_audio)
        }
    }

    #[test]
    fn synthetic_frames_and_tone_become_a_normal_mp4() {
        let _com = Com::init();
        let Ok(_mf) = MediaFoundation::start() else {
            println!("SKIPPED: Media Foundation is not available");
            return;
        };
        let path = std::env::temp_dir()
            .join(format!("bixat_encoder_test_{}.mp4", std::process::id()))
            .to_string_lossy()
            .into_owned();
        let (width, height, fps) = (320u32, 240u32, 30u32);
        let mut encoder = Encoder::create(EncoderConfig {
            path: path.clone(),
            width,
            height,
            fps,
            bitrate_kbps: 1000,
            audio: true,
        })
        .expect("create encoder");

        let frame_duration = 10_000_000 / i64::from(fps);
        let audio_per_frame = (SAMPLE_RATE / fps) as usize;
        for n in 0..60u32 {
            // A moving gradient, so frames differ.
            let frame: Vec<u8> = (0..width * height)
                .flat_map(|i| {
                    [
                        (i % width + n * 4) as u8,
                        (i / width) as u8,
                        (n * 4) as u8,
                        255,
                    ]
                })
                .collect();
            encoder
                .write_video(&frame, i64::from(n) * frame_duration, frame_duration)
                .expect("write video");
            // 440 Hz tone for this frame's span.
            let start = n as usize * audio_per_frame;
            let pcm: Vec<i16> = (start..start + audio_per_frame)
                .flat_map(|s| {
                    let v = ((s as f64 * 440.0 * std::f64::consts::TAU / f64::from(SAMPLE_RATE))
                        .sin()
                        * 8000.0) as i16;
                    [v, v]
                })
                .collect();
            encoder
                .write_audio(&pcm, start as i64 * 10_000_000 / i64::from(SAMPLE_RATE))
                .expect("write audio");
        }
        let fragmented = encoder.fragmented();
        println!(
            "encoder setup used: attempt {} (fragmented: {fragmented}, hardware: {})",
            encoder.attempt, ATTEMPTS[encoder.attempt].hardware
        );
        encoder.finish().expect("finalize");
        if fragmented {
            let before = top_level_boxes(&path);
            println!("fragmented boxes: {before:?}");
            assert!(
                before.iter().any(|b| b == "moof"),
                "expected fragments: {before:?}"
            );
            remux_to_mp4(&path).expect("remux");
        }

        let boxes = top_level_boxes(&path);
        println!("final boxes: {boxes:?}");
        assert!(boxes.iter().any(|b| b == "moov"), "{boxes:?}");
        assert!(
            !boxes.iter().any(|b| b == "moof"),
            "still fragmented: {boxes:?}"
        );
        assert!(
            !Path::new(&format!("{path}.tmp")).exists(),
            "left a .tmp file"
        );
        let (seconds, has_audio) = probe(&path);
        assert!((1.8..=2.2).contains(&seconds), "duration {seconds}");
        assert!(has_audio, "no audio stream");
        let _ = std::fs::remove_file(&path);
    }
}
