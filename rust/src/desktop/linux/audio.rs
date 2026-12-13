//! Audio through `pulsesrc` (PulseAudio, and PipeWire through pipewire-pulse):
//! the default sink's monitor for system audio, the default source for the
//! microphone, `audiomixer` for both. Encoded to AAC with `avenc_aac`.

use crate::api::recorder::AudioMode;
use gstreamer as gst;
use gstreamer::prelude::*;

/// AAC bitrate, bits per second.
const AAC_BITRATE: u32 = 160_000;

/// The Pulse name of the default sink's monitor source (`<default sink>.monitor`).
const DEFAULT_MONITOR: &str = "@DEFAULT_MONITOR@";

/// Elements an `audio` recording needs.
pub(crate) fn required_elements(audio: AudioMode) -> &'static [&'static str] {
    match audio {
        AudioMode::None => &[],
        AudioMode::System | AudioMode::Mic => {
            &["pulsesrc", "audioconvert", "audioresample", "avenc_aac"]
        }
        AudioMode::Both => &[
            "pulsesrc",
            "audioconvert",
            "audioresample",
            "audiomixer",
            "avenc_aac",
        ],
    }
}

/// Whether a Pulse server (or pipewire-pulse) answers.
pub(crate) fn pulse_available() -> bool {
    let Ok(src) = gst::ElementFactory::make("pulsesrc").build() else {
        return false;
    };
    // pulsesrc connects to the server on NULL -> READY.
    let ok = src.set_state(gst::State::Ready).is_ok();
    let _ = src.set_state(gst::State::Null);
    ok
}

fn make(factory: &str) -> anyhow::Result<gst::Element> {
    gst::ElementFactory::make(factory)
        .build()
        .map_err(|_| anyhow::anyhow!("cannot create {factory}"))
}

/// `pulsesrc ! audioconvert ! audioresample ! audio/x-raw,rate=48000,channels=2`
/// in `pipeline`; returns the pulsesrc and the capsfilter at the end.
fn source(
    pipeline: &gst::Pipeline,
    device: Option<&str>,
) -> anyhow::Result<(gst::Element, gst::Element)> {
    let src = make("pulsesrc")?;
    if let Some(device) = device {
        src.set_property("device", device);
    }
    let caps = gst::Caps::builder("audio/x-raw")
        .field("rate", 48_000i32)
        .field("channels", 2i32)
        .build();
    let elements = [
        src,
        make("audioconvert")?,
        make("audioresample")?,
        gst::ElementFactory::make("capsfilter")
            .property("caps", &caps)
            .build()?,
    ];
    pipeline.add_many(&elements)?;
    gst::Element::link_many(&elements)?;
    Ok((elements[0].clone(), elements[3].clone()))
}

/// The audio branch: its `pulsesrc` elements, the raw-audio element right
/// before the encoder, and its last element (AAC out).
pub(crate) struct Branch {
    pub sources: Vec<gst::Element>,
    pub encoder_input: gst::Element,
    pub output: gst::Element,
}

/// Adds the audio branch for `audio` to `pipeline`; `None` for
/// [`AudioMode::None`].
pub(crate) fn branch(pipeline: &gst::Pipeline, audio: AudioMode) -> anyhow::Result<Option<Branch>> {
    let (sources, raw) = match audio {
        AudioMode::None => return Ok(None),
        AudioMode::System => {
            let (src, out) = source(pipeline, Some(DEFAULT_MONITOR))?;
            (vec![src], out)
        }
        AudioMode::Mic => {
            let (src, out) = source(pipeline, None)?;
            (vec![src], out)
        }
        AudioMode::Both => {
            let mixer = make("audiomixer")?;
            pipeline.add(&mixer)?;
            let (system, system_out) = source(pipeline, Some(DEFAULT_MONITOR))?;
            let (mic, mic_out) = source(pipeline, None)?;
            system_out.link(&mixer)?;
            mic_out.link(&mixer)?;
            (vec![system, mic], mixer)
        }
    };
    let convert = make("audioconvert")?;
    let aac = make("avenc_aac")?;
    // gint64 in gst-libav; from a string so the integer type doesn't matter.
    aac.set_property_from_str("bitrate", &AAC_BITRATE.to_string());
    pipeline.add_many([&convert, &aac])?;
    gst::Element::link_many([&raw, &convert, &aac])?;
    Ok(Some(Branch {
        sources,
        encoder_input: convert,
        output: aac,
    }))
}
