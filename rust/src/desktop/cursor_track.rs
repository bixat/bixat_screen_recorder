//! The cursor track file (`cursor.ndjson`) and cursor-shape matching.
//!
//! One JSON object per line, with `t` in seconds since the first video
//! frame and `x`/`y` normalized to the recorded display (top-left origin,
//! may fall outside 0–1):
//!
//! ```text
//! {"t":0.008333,"x":0.5,"y":0.25,"k":"iBeam"}   cursor sample
//! {"t":1.000000,"x":0.1,"y":0.9,"b":0}          click (0 left, 1 right, 2 middle)
//! ```
//!
//! Plain Rust, shared by every backend.

use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::fs::File;
use std::hash::{Hash, Hasher};
use std::io::{BufWriter, Write};

/// The cursor shapes the app knows (its `CursorKind` names).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum CursorKind {
    Arrow,
    PointingHand,
    IBeam,
    Crosshair,
    ResizeLeftRight,
    ResizeUpDown,
    ClosedHand,
}

impl CursorKind {
    pub(crate) fn name(self) -> &'static str {
        match self {
            CursorKind::Arrow => "arrow",
            CursorKind::PointingHand => "pointingHand",
            CursorKind::IBeam => "iBeam",
            CursorKind::Crosshair => "crosshair",
            CursorKind::ResizeLeftRight => "resizeLeftRight",
            CursorKind::ResizeUpDown => "resizeUpDown",
            CursorKind::ClosedHand => "closedHand",
        }
    }
}

/// Seconds with 6 decimals.
fn time_text(t: f64) -> String {
    if t.is_finite() {
        format!("{t:.6}")
    } else {
        "0".into()
    }
}

/// Rounded to 6 decimals, without trailing zeros (`0.5`, `0.25`, `1`).
fn coord_text(v: f64) -> String {
    if !v.is_finite() {
        return "0".into();
    }
    let text = format!("{v:.6}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    match text {
        "-0" | "" => "0".into(),
        t => t.to_string(),
    }
}

pub(crate) fn sample_line(t: f64, x: f64, y: f64, kind: CursorKind) -> String {
    format!(
        "{{\"t\":{},\"x\":{},\"y\":{},\"k\":\"{}\"}}",
        time_text(t),
        coord_text(x),
        coord_text(y),
        kind.name()
    )
}

pub(crate) fn click_line(t: f64, x: f64, y: f64, button: u8) -> String {
    format!(
        "{{\"t\":{},\"x\":{},\"y\":{},\"b\":{}}}",
        time_text(t),
        coord_text(x),
        coord_text(y),
        button
    )
}

#[derive(Debug, Clone, Copy)]
enum Event {
    Sample {
        t: f64,
        x: f64,
        y: f64,
        kind: CursorKind,
    },
    Click {
        t: f64,
        x: f64,
        y: f64,
        button: u8,
    },
}

impl Event {
    fn host_time(&self) -> f64 {
        match *self {
            Event::Sample { t, .. } | Event::Click { t, .. } => t,
        }
    }
}

/// Events kept while the first frame's time is unknown (about 80 s of
/// samples at 120 Hz); older ones are dropped.
const MAX_PENDING: usize = 10_000;

/// Writes the cursor track. Times passed in are host times (the clock of
/// `host_time_now`); lines hold `t = host_t − first frame`. Events before
/// [`CursorTrackWriter::set_first_frame`] wait in memory, and those earlier
/// than the first frame are dropped. Write errors are ignored: the track is
/// an extra, it never fails the recording.
pub(crate) struct CursorTrackWriter {
    out: BufWriter<File>,
    first_frame: Option<f64>,
    pending: Vec<Event>,
}

impl CursorTrackWriter {
    /// Creates (or truncates) the file at `path`.
    pub(crate) fn create(path: &str) -> anyhow::Result<Self> {
        let file = File::create(path)
            .map_err(|e| anyhow::anyhow!("cannot create the cursor track {path}: {e}"))?;
        Ok(Self {
            out: BufWriter::new(file),
            first_frame: None,
            pending: Vec::new(),
        })
    }

    /// The first video frame's host time. Only the first call counts.
    pub(crate) fn set_first_frame(&mut self, host_t: f64) {
        if self.first_frame.is_some() {
            return;
        }
        self.first_frame = Some(host_t);
        for event in std::mem::take(&mut self.pending) {
            self.write(event);
        }
    }

    pub(crate) fn has_first_frame(&self) -> bool {
        self.first_frame.is_some()
    }

    pub(crate) fn sample(&mut self, host_t: f64, x_norm: f64, y_norm: f64, kind: CursorKind) {
        self.push(Event::Sample {
            t: host_t,
            x: x_norm,
            y: y_norm,
            kind,
        });
    }

    // Nothing on Wayland reports clicks; the X11, Windows and macOS input
    // trackers do.
    #[cfg_attr(target_os = "linux", allow(dead_code))]
    pub(crate) fn click(&mut self, host_t: f64, x_norm: f64, y_norm: f64, button: u8) {
        self.push(Event::Click {
            t: host_t,
            x: x_norm,
            y: y_norm,
            button,
        });
    }

    /// Puts every line written so far on disk.
    pub(crate) fn flush(&mut self) {
        let _ = self.out.flush();
    }

    fn push(&mut self, event: Event) {
        if self.first_frame.is_some() {
            self.write(event);
            return;
        }
        if self.pending.len() >= MAX_PENDING {
            self.pending.remove(0);
        }
        self.pending.push(event);
    }

    fn write(&mut self, event: Event) {
        let Some(first) = self.first_frame else {
            return;
        };
        let t = event.host_time() - first;
        if t < 0.0 {
            return;
        }
        let line = match event {
            Event::Sample { x, y, kind, .. } => sample_line(t, x, y, kind),
            Event::Click { x, y, button, .. } => click_line(t, x, y, button),
        };
        let _ = writeln!(self.out, "{line}");
    }
}

impl Drop for CursorTrackWriter {
    fn drop(&mut self) {
        self.flush();
    }
}

/// A cursor image of the system theme: premultiplied RGBA, `width * height
/// * 4` bytes.
#[derive(Debug, Clone)]
pub(crate) struct ThemeImage {
    pub kind: CursorKind,
    pub width: u32,
    pub height: u32,
    pub hotspot: (u32, u32),
    pub rgba: Vec<u8>,
}

/// Mean difference per channel (0–255) up to which two cursor images are
/// the same shape. Covers premultiplied vs. straight alpha and filtering
/// when the compositor scales the cursor.
const MATCH_TOLERANCE: f64 = 10.0;
/// How far (in pixels of the bitmap) the hotspots may differ.
const HOTSPOT_TOLERANCE: f64 = 2.0;

/// The kind of the theme image that `rgba` (RGBA, `w * h * 4` bytes, with
/// its hotspot) looks like; [`CursorKind::Arrow`] when none does. Theme
/// images of another size are scaled to the bitmap's size first.
pub(crate) fn classify_bitmap(
    rgba: &[u8],
    w: u32,
    h: u32,
    hotspot: (u32, u32),
    theme_images: &[ThemeImage],
) -> CursorKind {
    let pixels = (w as usize) * (h as usize);
    if pixels == 0 || rgba.len() < pixels * 4 {
        return CursorKind::Arrow;
    }
    let mut best: Option<(f64, CursorKind)> = None;
    for image in theme_images {
        let Some(score) = difference(rgba, w, h, hotspot, image) else {
            continue;
        };
        if score <= MATCH_TOLERANCE && best.is_none_or(|(s, _)| score < s) {
            best = Some((score, image.kind));
        }
    }
    best.map(|(_, kind)| kind).unwrap_or(CursorKind::Arrow)
}

/// Mean absolute difference per channel between the bitmap and `image`
/// scaled to the bitmap's size, or `None` when the hotspots don't line up.
fn difference(rgba: &[u8], w: u32, h: u32, hotspot: (u32, u32), image: &ThemeImage) -> Option<f64> {
    if image.width == 0
        || image.height == 0
        || image.rgba.len() < (image.width as usize) * (image.height as usize) * 4
    {
        return None;
    }
    let sx = f64::from(image.width) / f64::from(w);
    let sy = f64::from(image.height) / f64::from(h);
    let hx = f64::from(image.hotspot.0) / sx;
    let hy = f64::from(image.hotspot.1) / sy;
    if (hx - f64::from(hotspot.0)).abs() > HOTSPOT_TOLERANCE
        || (hy - f64::from(hotspot.1)).abs() > HOTSPOT_TOLERANCE
    {
        return None;
    }
    let mut total: u64 = 0;
    for y in 0..h {
        let ty = (((f64::from(y) + 0.5) * sy) as u32).min(image.height - 1);
        for x in 0..w {
            let tx = (((f64::from(x) + 0.5) * sx) as u32).min(image.width - 1);
            let a = ((y * w + x) * 4) as usize;
            let b = ((ty * image.width + tx) * 4) as usize;
            for c in 0..4 {
                total += u64::from(rgba[a + c].abs_diff(image.rgba[b + c]));
            }
        }
    }
    Some(total as f64 / (f64::from(w) * f64::from(h) * 4.0))
}

/// [`classify_bitmap`] against a fixed theme, cached per bitmap.
pub(crate) struct CursorClassifier {
    theme: Vec<ThemeImage>,
    cache: HashMap<u64, CursorKind>,
    hits: u64,
}

impl CursorClassifier {
    pub(crate) fn new(theme: Vec<ThemeImage>) -> Self {
        Self {
            theme,
            cache: HashMap::new(),
            hits: 0,
        }
    }

    pub(crate) fn classify(
        &mut self,
        rgba: &[u8],
        w: u32,
        h: u32,
        hotspot: (u32, u32),
    ) -> CursorKind {
        let mut hasher = DefaultHasher::new();
        (w, h, hotspot).hash(&mut hasher);
        rgba.hash(&mut hasher);
        let key = hasher.finish();
        if let Some(kind) = self.cache.get(&key) {
            self.hits += 1;
            return *kind;
        }
        let kind = classify_bitmap(rgba, w, h, hotspot, &self.theme);
        self.cache.insert(key, kind);
        kind
    }

    /// How many lookups were answered from the cache.
    #[cfg(test)]
    pub(crate) fn cache_hits(&self) -> u64 {
        self.hits
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(name: &str) -> String {
        let dir =
            std::env::temp_dir().join(format!("bixat_cursor_track_{}_{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("cursor.ndjson").to_string_lossy().into_owned()
    }

    fn read(path: &str) -> String {
        std::fs::read_to_string(path).unwrap()
    }

    #[test]
    fn lines_match_the_app_format() {
        assert_eq!(
            sample_line(0.008333, 0.5, 0.25, CursorKind::IBeam),
            r#"{"t":0.008333,"x":0.5,"y":0.25,"k":"iBeam"}"#
        );
        assert_eq!(
            click_line(1.0, 0.1, 0.9, 0),
            r#"{"t":1.000000,"x":0.1,"y":0.9,"b":0}"#
        );
        assert_eq!(
            sample_line(2.5, 1.0, -0.0000001, CursorKind::Arrow),
            r#"{"t":2.500000,"x":1,"y":0,"k":"arrow"}"#
        );
        assert_eq!(
            sample_line(0.0, 0.1234567, -0.25, CursorKind::ResizeLeftRight),
            r#"{"t":0.000000,"x":0.123457,"y":-0.25,"k":"resizeLeftRight"}"#
        );
    }

    #[test]
    fn kind_names_match_the_app() {
        let names: Vec<_> = [
            CursorKind::Arrow,
            CursorKind::PointingHand,
            CursorKind::IBeam,
            CursorKind::Crosshair,
            CursorKind::ResizeLeftRight,
            CursorKind::ResizeUpDown,
            CursorKind::ClosedHand,
        ]
        .iter()
        .map(|k| k.name())
        .collect();
        assert_eq!(
            names,
            [
                "arrow",
                "pointingHand",
                "iBeam",
                "crosshair",
                "resizeLeftRight",
                "resizeUpDown",
                "closedHand"
            ]
        );
    }

    #[test]
    fn times_are_relative_to_the_first_frame() {
        let path = temp_path("relative");
        let mut w = CursorTrackWriter::create(&path).unwrap();
        w.set_first_frame(100.0);
        w.sample(100.008333, 0.5, 0.25, CursorKind::IBeam);
        w.click(101.0, 0.1, 0.9, 0);
        w.flush();
        assert_eq!(
            read(&path),
            "{\"t\":0.008333,\"x\":0.5,\"y\":0.25,\"k\":\"iBeam\"}\n\
             {\"t\":1.000000,\"x\":0.1,\"y\":0.9,\"b\":0}\n"
        );
    }

    #[test]
    fn events_before_the_first_frame_wait_and_earlier_ones_drop() {
        let path = temp_path("buffered");
        let mut w = CursorTrackWriter::create(&path).unwrap();
        w.sample(9.5, 0.1, 0.1, CursorKind::Arrow); // before the first frame
        w.click(9.9, 0.2, 0.2, 1); // before the first frame
        w.sample(10.25, 0.3, 0.3, CursorKind::PointingHand); // arrives early, is after
        w.flush();
        assert_eq!(read(&path), "", "nothing is written before the first frame");
        w.set_first_frame(10.0);
        w.set_first_frame(5.0); // ignored
        w.sample(9.0, 0.4, 0.4, CursorKind::Arrow); // late but before: dropped
        w.sample(10.5, 0.5, 0.5, CursorKind::Crosshair);
        w.flush();
        assert_eq!(
            read(&path),
            "{\"t\":0.250000,\"x\":0.3,\"y\":0.3,\"k\":\"pointingHand\"}\n\
             {\"t\":0.500000,\"x\":0.5,\"y\":0.5,\"k\":\"crosshair\"}\n"
        );
    }

    #[test]
    fn flush_writes_everything_so_far() {
        let path = temp_path("flush");
        let mut w = CursorTrackWriter::create(&path).unwrap();
        w.set_first_frame(0.0);
        for i in 0..1000 {
            w.sample(f64::from(i) / 120.0, 0.5, 0.5, CursorKind::Arrow);
        }
        w.flush();
        assert_eq!(read(&path).lines().count(), 1000);
        w.click(10.0, 0.5, 0.5, 2);
        w.flush();
        let text = read(&path);
        assert_eq!(text.lines().count(), 1001);
        assert!(text.ends_with("\"b\":2}\n"));
    }

    #[test]
    fn create_truncates() {
        let path = temp_path("truncate");
        std::fs::write(&path, "old\n").unwrap();
        let w = CursorTrackWriter::create(&path).unwrap();
        drop(w);
        assert_eq!(read(&path), "");
    }

    /// A 24×24 I-beam: a vertical bar with serifs, hotspot in the middle.
    fn ibeam() -> ThemeImage {
        let (w, h) = (24u32, 24u32);
        let mut rgba = vec![0u8; (w * h * 4) as usize];
        for y in 2..22 {
            for x in 0..w {
                let bar = (11..13).contains(&x);
                let serif = !(4..20).contains(&y) && (8..16).contains(&x);
                if bar || serif {
                    let i = ((y * w + x) * 4) as usize;
                    rgba[i..i + 4].copy_from_slice(&[0, 0, 0, 255]);
                }
            }
        }
        ThemeImage {
            kind: CursorKind::IBeam,
            width: w,
            height: h,
            hotspot: (12, 12),
            rgba,
        }
    }

    /// A 24×24 hand-ish blob with its hotspot at the top.
    fn hand() -> ThemeImage {
        let (w, h) = (24u32, 24u32);
        let mut rgba = vec![0u8; (w * h * 4) as usize];
        for y in 0..24 {
            for x in 4..20 {
                if y > 10 || (8..12).contains(&x) {
                    let i = ((y * w + x) * 4) as usize;
                    rgba[i..i + 4].copy_from_slice(&[255, 255, 255, 255]);
                }
            }
        }
        ThemeImage {
            kind: CursorKind::PointingHand,
            width: w,
            height: h,
            hotspot: (10, 0),
            rgba,
        }
    }

    /// Deterministic noise.
    fn noise(len: usize) -> Vec<u8> {
        let mut state = 0x2545_f491_4f6c_dd1du64;
        (0..len)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                state as u8
            })
            .collect()
    }

    #[test]
    fn an_exact_theme_image_is_matched() {
        let theme = vec![hand(), ibeam()];
        let i = ibeam();
        assert_eq!(
            classify_bitmap(&i.rgba, 24, 24, (12, 12), &theme),
            CursorKind::IBeam
        );
        let h = hand();
        assert_eq!(
            classify_bitmap(&h.rgba, 24, 24, (10, 0), &theme),
            CursorKind::PointingHand
        );
    }

    #[test]
    fn a_scaled_theme_image_is_matched() {
        // The compositor sends the 48 px cursor (scale 2); the theme has 24 px.
        let small = ibeam();
        let mut big = vec![0u8; 48 * 48 * 4];
        for y in 0..48 {
            for x in 0..48 {
                let s = ((y / 2) * 24 + x / 2) * 4;
                let d = (y * 48 + x) * 4;
                big[d..d + 4].copy_from_slice(&small.rgba[s..s + 4]);
            }
        }
        assert_eq!(
            classify_bitmap(&big, 48, 48, (24, 24), &[hand(), small]),
            CursorKind::IBeam
        );
    }

    #[test]
    fn an_unknown_bitmap_is_an_arrow() {
        let theme = vec![hand(), ibeam()];
        assert_eq!(
            classify_bitmap(&noise(24 * 24 * 4), 24, 24, (12, 12), &theme),
            CursorKind::Arrow
        );
        // Same shape, hotspot elsewhere: not the same cursor.
        assert_eq!(
            classify_bitmap(&ibeam().rgba, 24, 24, (0, 0), &theme),
            CursorKind::Arrow
        );
        assert_eq!(
            classify_bitmap(&[], 0, 0, (0, 0), &theme),
            CursorKind::Arrow
        );
    }

    #[test]
    fn the_same_bitmap_twice_hits_the_cache() {
        let mut classifier = CursorClassifier::new(vec![hand(), ibeam()]);
        let bitmap = ibeam().rgba;
        assert_eq!(
            classifier.classify(&bitmap, 24, 24, (12, 12)),
            CursorKind::IBeam
        );
        assert_eq!(classifier.cache_hits(), 0);
        assert_eq!(
            classifier.classify(&bitmap, 24, 24, (12, 12)),
            CursorKind::IBeam
        );
        assert_eq!(classifier.cache_hits(), 1);
        let other = noise(24 * 24 * 4);
        assert_eq!(
            classifier.classify(&other, 24, 24, (12, 12)),
            CursorKind::Arrow
        );
        assert_eq!(classifier.cache_hits(), 1);
    }
}
