//! The cursor track file (`cursor.ndjson`) and cursor-shape matching.
//!
//! One JSON object per line, with `t` in seconds since the first video
//! frame and `x`/`y` normalized to the recorded display (top-left origin,
//! may fall outside 0–1):
//!
//! ```text
//! {"t":0.008333,"x":0.500000,"y":0.250000,"k":"iBeam"}   cursor sample
//! {"t":1.000000,"x":0.100000,"y":0.900000,"b":0}          click (0 left, 1 right, 2 middle)
//! {"t":1.000000,"key":"K","mods":["shift","cmd"]}          shortcut (see `keep_key`)
//! ```
//!
//! `t`, `x` and `y` always have 6 decimals. The macOS tracker
//! (`CursorTracker.swift`) writes the same bytes; both are checked against
//! `test/fixtures/cursor_lines.txt`.
//!
//! Plain Rust, shared by every backend.

use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::fs::File;
use std::hash::{Hash, Hasher};
use std::io::{BufWriter, Write};
use std::sync::Arc;

use super::common::pause::PauseClock;
use super::cursor_input::keep_key;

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

/// Fixed 6 decimals (`0.500000`), as the macOS tracker's `%.6f`; NaN and
/// infinities are `0.000000`.
fn num(v: f64) -> String {
    if v.is_finite() {
        format!("{v:.6}")
    } else {
        "0.000000".into()
    }
}

pub(crate) fn sample_line(t: f64, x: f64, y: f64, kind: CursorKind) -> String {
    format!(
        "{{\"t\":{},\"x\":{},\"y\":{},\"k\":\"{}\"}}",
        num(t),
        num(x),
        num(y),
        kind.name()
    )
}

pub(crate) fn click_line(t: f64, x: f64, y: f64, button: u8) -> String {
    format!(
        "{{\"t\":{},\"x\":{},\"y\":{},\"b\":{}}}",
        num(t),
        num(x),
        num(y),
        button
    )
}

/// A modifier held with a key. Ordered as written to the track: ctrl, alt,
/// shift, cmd (⌘ on macOS, Super/Win elsewhere).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Mod {
    Ctrl,
    Alt,
    Shift,
    Cmd,
}

impl Mod {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Mod::Ctrl => "ctrl",
            Mod::Alt => "alt",
            Mod::Shift => "shift",
            Mod::Cmd => "cmd",
        }
    }
}

/// `{"t":1.000000,"key":"K","mods":["shift","cmd"]}`. The key is JSON
/// escaped (punctuation keys include `"` and `\`).
pub(crate) fn key_line(t: f64, key: &str, mods: &[Mod]) -> String {
    let mut escaped = String::with_capacity(key.len());
    for c in key.chars() {
        match c {
            '"' => escaped.push_str("\\\""),
            '\\' => escaped.push_str("\\\\"),
            c if (c as u32) < 0x20 => escaped.push_str(&format!("\\u{:04x}", c as u32)),
            c => escaped.push(c),
        }
    }
    let mods: Vec<String> = mods.iter().map(|m| format!("\"{}\"", m.name())).collect();
    format!(
        "{{\"t\":{},\"key\":\"{escaped}\",\"mods\":[{}]}}",
        num(t),
        mods.join(",")
    )
}

#[derive(Debug, Clone)]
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
    Key {
        t: f64,
        key: String,
        mods: Vec<Mod>,
    },
}

impl Event {
    fn host_time(&self) -> f64 {
        match *self {
            Event::Sample { t, .. } | Event::Click { t, .. } | Event::Key { t, .. } => t,
        }
    }
}

/// Events kept while the first frame's time is unknown (about 80 s of
/// samples at 120 Hz); older ones are dropped.
const MAX_PENDING: usize = 10_000;

/// Writes the cursor track. Times passed in are host times (the clock of
/// `host_time_now`); lines hold `t = host_t − first frame`. Events before
/// [`CursorTrackWriter::set_first_frame`] wait in memory, and those earlier
/// than the first frame are dropped. With a [`PauseClock`], events inside a
/// pause are dropped and later ones move back by the time paused, like the
/// video. Write errors are ignored: the track is an extra, it never fails
/// the recording.
pub(crate) struct CursorTrackWriter {
    out: BufWriter<File>,
    first_frame: Option<f64>,
    pending: Vec<Event>,
    pauses: Option<Arc<PauseClock>>,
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
            pauses: None,
        })
    }

    /// Maps event times through the recording's pauses.
    pub(crate) fn with_pauses(mut self, pauses: Arc<PauseClock>) -> Self {
        self.pauses = Some(pauses);
        self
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

    pub(crate) fn click(&mut self, host_t: f64, x_norm: f64, y_norm: f64, button: u8) {
        self.push(Event::Click {
            t: host_t,
            x: x_norm,
            y: y_norm,
            button,
        });
    }

    /// A key press. Only shortcuts are recorded ([`keep_key`]); anything
    /// else is dropped here, so no caller can write a typed character.
    #[cfg_attr(not(any(target_os = "windows", target_os = "linux")), allow(dead_code))]
    pub(crate) fn key(&mut self, host_t: f64, key: &str, mods: &[Mod]) {
        if !keep_key(key, mods) {
            return;
        }
        self.push(Event::Key {
            t: host_t,
            key: key.to_string(),
            mods: mods.to_vec(),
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
        let host_t = event.host_time();
        let t = match &self.pauses {
            Some(pauses) => match pauses.media_time(first, host_t) {
                Some(t) => t,
                None => return,
            },
            None => host_t - first,
        };
        if t < 0.0 {
            return;
        }
        let line = match &event {
            Event::Key { key, mods, .. } => key_line(t, key, mods),
            Event::Sample { x, y, kind, .. } => sample_line(t, *x, *y, *kind),
            Event::Click { x, y, button, .. } => click_line(t, *x, *y, *button),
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
    fn key_line_format() {
        assert_eq!(
            key_line(1.0, "K", &[Mod::Shift, Mod::Cmd]),
            r#"{"t":1.000000,"key":"K","mods":["shift","cmd"]}"#
        );
        assert_eq!(
            key_line(0.5, "Esc", &[]),
            r#"{"t":0.500000,"key":"Esc","mods":[]}"#
        );
        assert_eq!(
            key_line(2.0, "F5", &[Mod::Ctrl, Mod::Alt, Mod::Shift, Mod::Cmd]),
            r#"{"t":2.000000,"key":"F5","mods":["ctrl","alt","shift","cmd"]}"#
        );
        // Punctuation is escaped as JSON.
        assert_eq!(
            key_line(1.0, "\"", &[Mod::Cmd]),
            r#"{"t":1.000000,"key":"\"","mods":["cmd"]}"#
        );
        assert_eq!(
            key_line(1.0, "\\", &[Mod::Cmd]),
            r#"{"t":1.000000,"key":"\\","mods":["cmd"]}"#
        );
    }

    #[test]
    fn writer_keeps_only_shortcuts_and_excludes_paused_time() {
        let path = temp_path("keys");
        let pauses = Arc::new(PauseClock::new());
        let mut w = CursorTrackWriter::create(&path)
            .unwrap()
            .with_pauses(pauses.clone());
        w.set_first_frame(100.0);
        w.key(101.0, "K", &[Mod::Cmd]);
        // Paused 101.8–102.5: a shortcut inside is dropped, later ones move
        // back by 0.7 s.
        pauses.pause(101.8);
        w.key(102.0, "J", &[Mod::Cmd]);
        pauses.resume(102.5);
        // Privacy: never written, even if a caller forgot to filter.
        w.key(101.5, "H", &[]);
        w.key(101.6, "A", &[Mod::Shift]);
        w.key(101.7, "Enter", &[]);
        w.key(103.0, "Esc", &[]);
        w.flush();
        assert_eq!(
            read(&path),
            "{\"t\":1.000000,\"key\":\"K\",\"mods\":[\"cmd\"]}\n\
             {\"t\":2.300000,\"key\":\"Esc\",\"mods\":[]}\n"
        );
    }

    #[test]
    fn lines_match_the_app_format() {
        assert_eq!(
            sample_line(0.008333, 0.5, 0.25, CursorKind::IBeam),
            r#"{"t":0.008333,"x":0.500000,"y":0.250000,"k":"iBeam"}"#
        );
        assert_eq!(
            click_line(1.0, 0.1, 0.9, 0),
            r#"{"t":1.000000,"x":0.100000,"y":0.900000,"b":0}"#
        );
        assert_eq!(
            sample_line(f64::NAN, f64::INFINITY, 1.0, CursorKind::Arrow),
            r#"{"t":0.000000,"x":0.000000,"y":1.000000,"k":"arrow"}"#
        );
    }

    /// `test/fixtures/cursor_lines.txt`, which the macOS tracker's tests
    /// check too: the same input gives the same bytes on every OS.
    #[test]
    fn lines_match_the_shared_golden_file() {
        let golden = include_str!("../../../test/fixtures/cursor_lines.txt");
        let mut cases = 0;
        for row in golden.lines() {
            if row.is_empty() || row.starts_with('#') {
                continue;
            }
            let f: Vec<&str> = row.split('\t').collect();
            assert_eq!(f.len(), 6, "{row}");
            let n = |i: usize| f[i].parse::<f64>().unwrap();
            let line = match f[0] {
                "s" => {
                    let kind = ALL_KINDS
                        .iter()
                        .copied()
                        .find(|k| k.name() == f[4])
                        .unwrap_or_else(|| panic!("unknown kind {}", f[4]));
                    sample_line(n(1), n(2), n(3), kind)
                }
                "c" => click_line(n(1), n(2), n(3), f[4].parse().unwrap()),
                // Key: f[2] is the key, f[3] the mods ("-" for none).
                "k" => {
                    let mods: Vec<Mod> = f[3]
                        .split(',')
                        .filter_map(|m| ALL_MODS.iter().copied().find(|x| x.name() == m))
                        .collect();
                    key_line(n(1), f[2], &mods)
                }
                other => panic!("unknown row type {other}"),
            };
            assert_eq!(line, f[5], "{row}");
            cases += 1;
        }
        assert!(cases >= 8, "the golden file has {cases} cases");
    }

    const ALL_MODS: [Mod; 4] = [Mod::Ctrl, Mod::Alt, Mod::Shift, Mod::Cmd];

    const ALL_KINDS: [CursorKind; 7] = [
        CursorKind::Arrow,
        CursorKind::PointingHand,
        CursorKind::IBeam,
        CursorKind::Crosshair,
        CursorKind::ResizeLeftRight,
        CursorKind::ResizeUpDown,
        CursorKind::ClosedHand,
    ];

    #[test]
    fn kind_names_match_the_app() {
        let names: Vec<_> = ALL_KINDS.iter().map(|k| k.name()).collect();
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
            "{\"t\":0.008333,\"x\":0.500000,\"y\":0.250000,\"k\":\"iBeam\"}\n\
             {\"t\":1.000000,\"x\":0.100000,\"y\":0.900000,\"b\":0}\n"
        );
    }

    #[test]
    fn events_in_pauses_drop_and_later_ones_move_back() {
        let path = temp_path("paused");
        let pauses = Arc::new(PauseClock::new());
        let mut w = CursorTrackWriter::create(&path)
            .unwrap()
            .with_pauses(pauses.clone());
        w.set_first_frame(100.0);
        w.sample(100.5, 0.1, 0.1, CursorKind::Arrow);
        pauses.pause(101.0);
        w.click(101.5, 0.2, 0.2, 0); // paused: dropped
        pauses.resume(103.0);
        w.sample(103.25, 0.3, 0.3, CursorKind::IBeam);
        w.flush();
        assert_eq!(
            read(&path),
            "{\"t\":0.500000,\"x\":0.100000,\"y\":0.100000,\"k\":\"arrow\"}\n\
             {\"t\":1.250000,\"x\":0.300000,\"y\":0.300000,\"k\":\"iBeam\"}\n"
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
            "{\"t\":0.250000,\"x\":0.300000,\"y\":0.300000,\"k\":\"pointingHand\"}\n\
             {\"t\":0.500000,\"x\":0.500000,\"y\":0.500000,\"k\":\"crosshair\"}\n"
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
