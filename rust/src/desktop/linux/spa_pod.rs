//! The few SPA pods the screen-cast stream needs, built and parsed by hand
//! (pw_stream.rs explains why there are no PipeWire bindings). Values are
//! from the SPA 0.2 headers; the layouts are PipeWire's stable wire format,
//! checked against bytes made by the C `spa_pod_builder` in the tests.

// SPA basic types
const TYPE_ID: u32 = 3;
const TYPE_INT: u32 = 4;
const TYPE_RECTANGLE: u32 = 10;
const TYPE_FRACTION: u32 = 11;
const TYPE_OBJECT: u32 = 15;
const TYPE_CHOICE: u32 = 19;

const CHOICE_RANGE: u32 = 1;
const CHOICE_ENUM: u32 = 3;
const CHOICE_FLAGS: u32 = 4;

// Object types and param ids
const OBJECT_FORMAT: u32 = 0x40003;
const OBJECT_PARAM_BUFFERS: u32 = 0x40004;
const OBJECT_PARAM_META: u32 = 0x40005;
pub(crate) const PARAM_ENUM_FORMAT: u32 = 3;
pub(crate) const PARAM_FORMAT: u32 = 4;
const PARAM_BUFFERS: u32 = 5;
const PARAM_META: u32 = 6;

// Keys
const FORMAT_MEDIA_TYPE: u32 = 1;
const FORMAT_MEDIA_SUBTYPE: u32 = 2;
const FORMAT_VIDEO_FORMAT: u32 = 0x20001;
const FORMAT_VIDEO_SIZE: u32 = 0x20003;
const FORMAT_VIDEO_FRAMERATE: u32 = 0x20004;
const BUFFERS_DATA_TYPE: u32 = 6;
const META_TYPE: u32 = 1;
const META_SIZE: u32 = 2;

const MEDIA_TYPE_VIDEO: u32 = 2;
const MEDIA_SUBTYPE_RAW: u32 = 1;

pub(crate) const DATA_MEM_PTR: u32 = 1;
pub(crate) const DATA_MEM_FD: u32 = 2;
pub(crate) const META_HEADER: u32 = 1;
pub(crate) const META_CURSOR: u32 = 5;

/// `sizeof(struct spa_meta_header)`.
pub(crate) const META_HEADER_SIZE: u32 = 32;
/// `sizeof(struct spa_meta_cursor)`.
pub(crate) const META_CURSOR_SIZE: u32 = 28;
/// `sizeof(struct spa_meta_bitmap)`.
pub(crate) const META_BITMAP_SIZE: u32 = 20;

/// Room for the cursor meta with a `w`×`h` 32-bit bitmap.
pub(crate) const fn cursor_meta_size(w: u32, h: u32) -> u32 {
    META_CURSOR_SIZE + META_BITMAP_SIZE + w * h * 4
}

/// The 32-bit `spa_video_format`s we accept (all have 4 bytes per pixel).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum VideoFormat {
    Rgbx,
    Bgrx,
    Rgba,
    Bgra,
    Argb,
    Abgr,
}

impl VideoFormat {
    pub(crate) fn from_spa(value: u32) -> Option<Self> {
        Some(match value {
            7 => VideoFormat::Rgbx,
            8 => VideoFormat::Bgrx,
            11 => VideoFormat::Rgba,
            12 => VideoFormat::Bgra,
            13 => VideoFormat::Argb,
            14 => VideoFormat::Abgr,
            _ => return None,
        })
    }

    fn spa(self) -> u32 {
        match self {
            VideoFormat::Rgbx => 7,
            VideoFormat::Bgrx => 8,
            VideoFormat::Rgba => 11,
            VideoFormat::Bgra => 12,
            VideoFormat::Argb => 13,
            VideoFormat::Abgr => 14,
        }
    }

    /// The GStreamer `video/x-raw` format name.
    pub(crate) fn gst_name(self) -> &'static str {
        match self {
            VideoFormat::Rgbx => "RGBx",
            VideoFormat::Bgrx => "BGRx",
            VideoFormat::Rgba => "RGBA",
            VideoFormat::Bgra => "BGRA",
            VideoFormat::Argb => "ARGB",
            VideoFormat::Abgr => "ABGR",
        }
    }

    /// Byte positions of R, G, B, A in a pixel (A = `None` for padding).
    pub(crate) fn rgba_offsets(self) -> ([usize; 3], Option<usize>) {
        match self {
            VideoFormat::Rgbx => ([0, 1, 2], None),
            VideoFormat::Bgrx => ([2, 1, 0], None),
            VideoFormat::Rgba => ([0, 1, 2], Some(3)),
            VideoFormat::Bgra => ([2, 1, 0], Some(3)),
            VideoFormat::Argb => ([1, 2, 3], Some(0)),
            VideoFormat::Abgr => ([3, 2, 1], Some(0)),
        }
    }
}

/// Video formats offered for the stream, preferred first.
const STREAM_FORMATS: [VideoFormat; 4] = [
    VideoFormat::Bgrx,
    VideoFormat::Rgbx,
    VideoFormat::Bgra,
    VideoFormat::Rgba,
];

/// Builds pods into a byte vector, 8-byte aligned like `spa_pod_builder`.
struct Builder {
    bytes: Vec<u8>,
}

impl Builder {
    fn u32(&mut self, v: u32) {
        self.bytes.extend_from_slice(&v.to_ne_bytes());
    }

    fn pad(&mut self) {
        while !self.bytes.len().is_multiple_of(8) {
            self.bytes.push(0);
        }
    }

    /// Starts an object; returns the offset of its size field.
    fn begin_object(&mut self, object_type: u32, id: u32) -> usize {
        let at = self.bytes.len();
        self.u32(0);
        self.u32(TYPE_OBJECT);
        self.u32(object_type);
        self.u32(id);
        at
    }

    fn end_object(&mut self, at: usize) {
        let size = (self.bytes.len() - at - 8) as u32;
        self.bytes[at..at + 4].copy_from_slice(&size.to_ne_bytes());
    }

    fn key(&mut self, key: u32) {
        self.u32(key);
        self.u32(0); // flags
    }

    /// A pod of `pod_type` with one 32-bit-word body.
    fn value(&mut self, pod_type: u32, words: &[u32]) {
        self.u32((words.len() * 4) as u32);
        self.u32(pod_type);
        for w in words {
            self.u32(*w);
        }
        self.pad();
    }

    /// A choice of `values`, each `words` long, of `child_type`.
    fn choice(&mut self, choice: u32, child_type: u32, values: &[&[u32]]) {
        let child_size = values.first().map_or(0, |v| v.len() * 4) as u32;
        self.u32(16 + child_size * values.len() as u32);
        self.u32(TYPE_CHOICE);
        self.u32(choice);
        self.u32(0); // flags
        self.u32(child_size);
        self.u32(child_type);
        for v in values {
            for w in *v {
                self.u32(*w);
            }
        }
        self.pad();
    }
}

fn build(f: impl FnOnce(&mut Builder)) -> Vec<u8> {
    let mut b = Builder { bytes: Vec::new() };
    f(&mut b);
    b.bytes
}

/// `EnumFormat`: raw video in [`STREAM_FORMATS`], any size, any frame rate
/// (0/1 means variable; most compositors send frames on damage). No
/// modifiers are offered, so the compositor sends mappable memory.
pub(crate) fn enum_format(default_size: (u32, u32)) -> Vec<u8> {
    build(|b| {
        let at = b.begin_object(OBJECT_FORMAT, PARAM_ENUM_FORMAT);
        b.key(FORMAT_MEDIA_TYPE);
        b.value(TYPE_ID, &[MEDIA_TYPE_VIDEO]);
        b.key(FORMAT_MEDIA_SUBTYPE);
        b.value(TYPE_ID, &[MEDIA_SUBTYPE_RAW]);
        b.key(FORMAT_VIDEO_FORMAT);
        let first = [STREAM_FORMATS[0].spa()];
        let all: Vec<[u32; 1]> = STREAM_FORMATS.iter().map(|f| [f.spa()]).collect();
        let mut values: Vec<&[u32]> = vec![&first];
        values.extend(all.iter().map(|v| v.as_slice()));
        b.choice(CHOICE_ENUM, TYPE_ID, &values);
        b.key(FORMAT_VIDEO_SIZE);
        b.choice(
            CHOICE_RANGE,
            TYPE_RECTANGLE,
            &[&[default_size.0, default_size.1], &[1, 1], &[16384, 16384]],
        );
        b.key(FORMAT_VIDEO_FRAMERATE);
        b.choice(CHOICE_RANGE, TYPE_FRACTION, &[&[60, 1], &[0, 1], &[360, 1]]);
        b.end_object(at);
    })
}

/// `Buffers`: plain or fd-backed memory (mapped by the stream).
pub(crate) fn buffers() -> Vec<u8> {
    build(|b| {
        let at = b.begin_object(OBJECT_PARAM_BUFFERS, PARAM_BUFFERS);
        b.key(BUFFERS_DATA_TYPE);
        b.choice(
            CHOICE_FLAGS,
            TYPE_INT,
            &[&[(1 << DATA_MEM_PTR) | (1 << DATA_MEM_FD)]],
        );
        b.end_object(at);
    })
}

/// `Buffers` of a producer: 4 buffers of one `size`-byte block in fd
/// memory (the test video source in pw_stream.rs).
#[cfg(test)]
pub(crate) fn producer_buffers(size: u32, stride: u32) -> Vec<u8> {
    build(|b| {
        let at = b.begin_object(OBJECT_PARAM_BUFFERS, PARAM_BUFFERS);
        for (key, value) in [(1, 4), (2, 1), (3, size), (4, stride)] {
            b.key(key);
            b.value(TYPE_INT, &[value]);
        }
        b.key(BUFFERS_DATA_TYPE);
        b.choice(CHOICE_FLAGS, TYPE_INT, &[&[1 << DATA_MEM_FD]]);
        b.end_object(at);
    })
}

/// `Meta` asking for `spa_meta_header` (timestamps).
pub(crate) fn meta_header() -> Vec<u8> {
    build(|b| {
        let at = b.begin_object(OBJECT_PARAM_META, PARAM_META);
        b.key(META_TYPE);
        b.value(TYPE_ID, &[META_HEADER]);
        b.key(META_SIZE);
        b.value(TYPE_INT, &[META_HEADER_SIZE]);
        b.end_object(at);
    })
}

/// `Meta` asking for `spa_meta_cursor` with a bitmap of up to 1024².
pub(crate) fn meta_cursor() -> Vec<u8> {
    build(|b| {
        let at = b.begin_object(OBJECT_PARAM_META, PARAM_META);
        b.key(META_TYPE);
        b.value(TYPE_ID, &[META_CURSOR]);
        b.key(META_SIZE);
        b.choice(
            CHOICE_RANGE,
            TYPE_INT,
            &[
                &[cursor_meta_size(64, 64)],
                &[cursor_meta_size(1, 1)],
                &[cursor_meta_size(1024, 1024)],
            ],
        );
        b.end_object(at);
    })
}

/// The negotiated raw video format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct VideoInfo {
    pub format: VideoFormat,
    pub width: u32,
    pub height: u32,
}

fn word(bytes: &[u8], at: usize) -> Option<u32> {
    bytes
        .get(at..at + 4)
        .map(|b| u32::from_ne_bytes([b[0], b[1], b[2], b[3]]))
}

/// The value of a property (its pod header at `at`): the words of a plain
/// value of `want` type, or of the first value of a choice of it.
fn prop_value(bytes: &[u8], at: usize, want: u32) -> Option<Vec<u32>> {
    let size = word(bytes, at)? as usize;
    let pod_type = word(bytes, at + 4)?;
    let body = at + 8;
    let (value_type, first, len) = if pod_type == TYPE_CHOICE {
        let child_size = word(bytes, body + 8)? as usize;
        let child_type = word(bytes, body + 12)?;
        (child_type, body + 16, child_size)
    } else {
        (pod_type, body, size)
    };
    if value_type != want || len == 0 || first + len > body + size {
        return None;
    }
    (0..len / 4).map(|i| word(bytes, first + i * 4)).collect()
}

/// Reads a `Format` object (as passed to `param_changed`). `None` when it
/// isn't raw video in a format we take.
pub(crate) fn parse_video_format(bytes: &[u8]) -> Option<VideoInfo> {
    let size = word(bytes, 0)? as usize;
    if word(bytes, 4)? != TYPE_OBJECT || word(bytes, 8)? != OBJECT_FORMAT {
        return None;
    }
    let end = (8 + size).min(bytes.len());
    let mut at = 16;
    let (mut media_type, mut subtype, mut format, mut dims) = (None, None, None, None);
    while at + 16 <= end {
        let key = word(bytes, at)?;
        let value_at = at + 8;
        let value_size = word(bytes, value_at)? as usize;
        match key {
            FORMAT_MEDIA_TYPE => media_type = prop_value(bytes, value_at, TYPE_ID),
            FORMAT_MEDIA_SUBTYPE => subtype = prop_value(bytes, value_at, TYPE_ID),
            FORMAT_VIDEO_FORMAT => format = prop_value(bytes, value_at, TYPE_ID),
            FORMAT_VIDEO_SIZE => dims = prop_value(bytes, value_at, TYPE_RECTANGLE),
            _ => {}
        }
        at = value_at + 8 + value_size.div_ceil(8) * 8;
    }
    if media_type?.first() != Some(&MEDIA_TYPE_VIDEO)
        || subtype?.first() != Some(&MEDIA_SUBTYPE_RAW)
    {
        return None;
    }
    let format = VideoFormat::from_spa(*format?.first()?)?;
    let dims = dims?;
    let (width, height) = (*dims.first()?, *dims.get(1)?);
    if width == 0 || height == 0 {
        return None;
    }
    Some(VideoInfo {
        format,
        width,
        height,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    fn unhex(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    // Golden bytes from the C spa_pod_builder (PipeWire 0.3.48 headers,
    // little-endian), built with the same values.
    const ENUM_FORMAT: &str = "e00000000f000000030004000300000001000000000000000400000003000000020000000000000002000000000000000400000003000000010000000000000001000200000000002400000013000000030000000000000004000000030000000800000008000000070000000c0000000b00000000000000030002000000000028000000130000000100000000000000080000000a000000800700003804000001000000010000000040000000400000040002000000000028000000130000000100000000000000080000000b0000003c0000000100000000000000010000006801000001000000";
    const BUFFERS: &str = "300000000f000000040004000500000006000000000000001400000013000000040000000000000004000000040000000600000000000000";
    const META_HEADER_POD: &str = "380000000f0000000500040006000000010000000000000004000000030000000100000000000000020000000000000004000000040000002000000000000000";
    const META_CURSOR_POD: &str = "500000000f000000050004000600000001000000000000000400000003000000050000000000000002000000000000001c000000130000000100000000000000040000000400000030400000340000003000400000000000";
    /// A fixed Format: BGRx 2560×1440, 0/1 fps.
    const FORMAT: &str = "800000000f00000003000400040000000100000000000000040000000300000002000000000000000200000000000000040000000300000001000000000000000100020000000000040000000300000008000000000000000300020000000000080000000a000000000a0000a00500000400020000000000080000000b0000000000000001000000";

    #[test]
    fn pods_match_the_c_builder() {
        assert_eq!(hex(&enum_format((1920, 1080))), ENUM_FORMAT);
        assert_eq!(hex(&buffers()), BUFFERS);
        assert_eq!(hex(&meta_header()), META_HEADER_POD);
        assert_eq!(hex(&meta_cursor()), META_CURSOR_POD);
    }

    #[test]
    fn parses_a_fixed_format() {
        assert_eq!(
            parse_video_format(&unhex(FORMAT)),
            Some(VideoInfo {
                format: VideoFormat::Bgrx,
                width: 2560,
                height: 1440
            })
        );
    }

    #[test]
    fn parses_choices_by_their_default() {
        assert_eq!(
            parse_video_format(&enum_format((1280, 720))),
            Some(VideoInfo {
                format: VideoFormat::Bgrx,
                width: 1280,
                height: 720
            })
        );
    }

    #[test]
    fn rejects_other_pods() {
        assert_eq!(parse_video_format(&meta_header()), None);
        assert_eq!(parse_video_format(&[]), None);
        let mut truncated = unhex(FORMAT);
        truncated.truncate(60);
        assert_eq!(parse_video_format(&truncated), None);
    }
}
