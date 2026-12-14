//! The Wayland cursor track: cursor metadata from the PipeWire stream,
//! classified against the system's XCursor theme, written through
//! [`CursorTrackWriter`].

use super::pw_stream::{CursorBitmap, CursorMeta};
use super::spa_pod::VideoFormat;
use crate::desktop::cursor_track::{CursorClassifier, CursorKind, CursorTrackWriter, ThemeImage};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Theme cursor names for each kind, in lookup order.
const THEME_CURSORS: &[(CursorKind, &[&str])] = &[
    (CursorKind::Arrow, &["left_ptr"]),
    (CursorKind::IBeam, &["xterm", "text"]),
    (CursorKind::PointingHand, &["hand2", "pointer"]),
    (CursorKind::Crosshair, &["crosshair"]),
    (CursorKind::ResizeLeftRight, &["sb_h_double_arrow"]),
    (CursorKind::ResizeUpDown, &["sb_v_double_arrow"]),
    (CursorKind::ClosedHand, &["grabbing"]),
];

/// How often the track reaches the disk while recording.
const FLUSH_EVERY: Duration = Duration::from_secs(1);

/// `position` in stream pixels → 0–1 of the stream (top-left origin).
pub(crate) fn normalize(position: (i32, i32), stream_size: (u32, u32)) -> (f64, f64) {
    let (w, h) = (
        f64::from(stream_size.0.max(1)),
        f64::from(stream_size.1.max(1)),
    );
    (f64::from(position.0) / w, f64::from(position.1) / h)
}

/// The bitmap as RGBA rows without padding, or `None` for a format that
/// isn't 32-bit RGB.
pub(crate) fn bitmap_rgba(bitmap: &CursorBitmap<'_>) -> Option<Vec<u8>> {
    let format = VideoFormat::from_spa(bitmap.format)?;
    let ([r, g, b], a) = format.rgba_offsets();
    let (w, h) = (bitmap.width as usize, bitmap.height as usize);
    if bitmap.stride < w * 4 || bitmap.pixels.len() < bitmap.stride * h.saturating_sub(1) + w * 4 {
        return None;
    }
    let mut out = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        for x in 0..w {
            let p = &bitmap.pixels[y * bitmap.stride + x * 4..][..4];
            out.extend_from_slice(&[p[r], p[g], p[b], a.map_or(255, |a| p[a])]);
        }
    }
    Some(out)
}

/// Turns cursor metadata into track samples.
pub(crate) struct CursorLog {
    writer: CursorTrackWriter,
    classifier: CursorClassifier,
    kind: CursorKind,
    last: Option<(i32, i32, CursorKind)>,
    last_flush: Instant,
}

impl CursorLog {
    pub(crate) fn new(writer: CursorTrackWriter, theme: Vec<ThemeImage>) -> Self {
        Self {
            writer,
            classifier: CursorClassifier::new(theme),
            kind: CursorKind::Arrow,
            last: None,
            last_flush: Instant::now(),
        }
    }

    pub(crate) fn has_first_frame(&self) -> bool {
        self.writer.has_first_frame()
    }

    pub(crate) fn set_first_frame(&mut self, host_t: f64) {
        self.writer.set_first_frame(host_t);
    }

    /// Logs the cursor of one buffer (at `host_t`) of a stream of
    /// `stream_size` pixels. Unchanged position and shape add no line.
    pub(crate) fn cursor(&mut self, host_t: f64, meta: &CursorMeta<'_>, stream_size: (u32, u32)) {
        if let Some(bitmap) = &meta.bitmap {
            if let Some(rgba) = bitmap_rgba(bitmap) {
                let hotspot = (
                    bitmap.hotspot.0.max(0) as u32,
                    bitmap.hotspot.1.max(0) as u32,
                );
                self.kind = self
                    .classifier
                    .classify(&rgba, bitmap.width, bitmap.height, hotspot);
            }
        }
        let current = (meta.position.0, meta.position.1, self.kind);
        if self.last != Some(current) {
            self.last = Some(current);
            let (x, y) = normalize(meta.position, stream_size);
            self.writer.sample(host_t, x, y, self.kind);
        }
        if self.last_flush.elapsed() >= FLUSH_EVERY {
            self.flush();
        }
    }

    pub(crate) fn flush(&mut self) {
        self.writer.flush();
        self.last_flush = Instant::now();
    }
}

/// The XCursor theme's images for [`THEME_CURSORS`]: theme from
/// `XCURSOR_THEME`, else GNOME's setting, then `Adwaita`, then `default`.
pub(crate) fn load_theme() -> Vec<ThemeImage> {
    let mut themes: Vec<String> = Vec::new();
    if let Some(name) = configured_theme() {
        themes.push(name);
    }
    for fallback in ["Adwaita", "default"] {
        if !themes.iter().any(|t| t == fallback) {
            themes.push(fallback.to_string());
        }
    }
    theme_images(&search_dirs(), &themes)
}

fn configured_theme() -> Option<String> {
    if let Some(name) = std::env::var("XCURSOR_THEME")
        .ok()
        .filter(|v| !v.is_empty())
    {
        return Some(name);
    }
    let out = std::process::Command::new("gsettings")
        .args(["get", "org.gnome.desktop.interface", "cursor-theme"])
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    parse_gsettings_string(&String::from_utf8_lossy(&out.stdout))
}

/// `'Yaru'\n` → `Yaru`.
fn parse_gsettings_string(text: &str) -> Option<String> {
    let name = text.trim().trim_matches('\'').trim();
    (!name.is_empty()).then(|| name.to_string())
}

/// Where XCursor themes live (libXcursor's search path).
fn search_dirs() -> Vec<PathBuf> {
    if let Ok(path) = std::env::var("XCURSOR_PATH") {
        return path
            .split(':')
            .filter(|p| !p.is_empty())
            .map(expand_home)
            .collect();
    }
    let mut dirs = vec![expand_home("~/.icons")];
    let data_home = std::env::var("XDG_DATA_HOME")
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "~/.local/share".into());
    dirs.push(expand_home(&data_home).join("icons"));
    let data_dirs = std::env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    dirs.extend(
        data_dirs
            .split(':')
            .filter(|p| !p.is_empty())
            .map(|d| Path::new(d).join("icons")),
    );
    dirs.push(PathBuf::from("/usr/share/pixmaps"));
    dirs
}

fn expand_home(path: &str) -> PathBuf {
    match (path.strip_prefix("~/"), std::env::var("HOME")) {
        (Some(rest), Ok(home)) => Path::new(&home).join(rest),
        _ => PathBuf::from(path),
    }
}

/// The images of every [`THEME_CURSORS`] entry: for each kind, the first of
/// `themes` (following `Inherits=`) that has one of its names.
fn theme_images(dirs: &[PathBuf], themes: &[String]) -> Vec<ThemeImage> {
    let mut images = Vec::new();
    for (kind, names) in THEME_CURSORS {
        let file = themes.iter().find_map(|theme| {
            names
                .iter()
                .find_map(|name| find_cursor(dirs, theme, name, 0))
        });
        let Some(bytes) = file.and_then(|f| std::fs::read(f).ok()) else {
            continue;
        };
        for (width, height, hotspot, rgba) in parse_xcursor(&bytes) {
            images.push(ThemeImage {
                kind: *kind,
                width,
                height,
                hotspot,
                rgba,
            });
        }
    }
    images
}

/// `<dir>/<theme>/cursors/<name>` in the first dir that has it, else in a
/// theme that `theme` inherits from.
fn find_cursor(dirs: &[PathBuf], theme: &str, name: &str, depth: u32) -> Option<PathBuf> {
    if depth > 4 {
        return None;
    }
    for dir in dirs {
        let file = dir.join(theme).join("cursors").join(name);
        if file.is_file() {
            return Some(file);
        }
    }
    for dir in dirs {
        let Ok(index) = std::fs::read_to_string(dir.join(theme).join("index.theme")) else {
            continue;
        };
        for parent in inherits(&index) {
            if parent != theme {
                if let Some(file) = find_cursor(dirs, &parent, name, depth + 1) {
                    return Some(file);
                }
            }
        }
    }
    None
}

/// The themes listed in `Inherits=` of an `index.theme`.
fn inherits(index: &str) -> Vec<String> {
    index
        .lines()
        .filter_map(|l| l.trim().strip_prefix("Inherits"))
        .filter_map(|rest| rest.trim_start().strip_prefix('='))
        .flat_map(|v| v.split([',', ';']))
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .collect()
}

/// (width, height, hotspot, premultiplied RGBA).
pub(crate) type XcursorImage = (u32, u32, (u32, u32), Vec<u8>);

const XCURSOR_MAGIC: &[u8; 4] = b"Xcur";
const XCURSOR_IMAGE: u32 = 0xfffd_0002;

/// The images of an XCursor file, the first one of each nominal size.
pub(crate) fn parse_xcursor(bytes: &[u8]) -> Vec<XcursorImage> {
    let le = |at: usize| {
        bytes
            .get(at..at + 4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    };
    let mut images = Vec::new();
    if bytes.get(0..4) != Some(XCURSOR_MAGIC) {
        return images;
    }
    let (Some(header), Some(ntoc)) = (le(4), le(12)) else {
        return images;
    };
    let mut sizes_seen = Vec::new();
    for i in 0..ntoc.min(1024) as usize {
        let entry = header as usize + i * 12;
        let (Some(kind), Some(size), Some(pos)) = (le(entry), le(entry + 4), le(entry + 8)) else {
            break;
        };
        if kind != XCURSOR_IMAGE || sizes_seen.contains(&size) {
            continue;
        }
        let pos = pos as usize;
        let (Some(chunk_header), Some(w), Some(h), Some(xhot), Some(yhot)) = (
            le(pos),
            le(pos + 16),
            le(pos + 20),
            le(pos + 24),
            le(pos + 28),
        ) else {
            continue;
        };
        if w == 0 || h == 0 || w > 0x7fff || h > 0x7fff {
            continue;
        }
        let start = pos + chunk_header as usize;
        let Some(pixels) = bytes.get(start..start + (w * h * 4) as usize) else {
            continue;
        };
        // Each pixel is a little-endian ARGB word.
        let rgba = pixels
            .as_chunks::<4>()
            .0
            .iter()
            .flat_map(|p| [p[2], p[1], p[0], p[3]])
            .collect();
        sizes_seen.push(size);
        images.push((w, h, (xhot.min(w - 1), yhot.min(h - 1)), rgba));
    }
    images
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `(nominal size, width, height, hotspot, ARGB of every pixel)`.
    type TestImage = (u32, u32, u32, (u32, u32), u32);

    /// An XCursor file with one image per entry.
    fn xcursor(images: &[TestImage]) -> Vec<u8> {
        let mut out = Vec::new();
        let put = |v: u32, out: &mut Vec<u8>| out.extend_from_slice(&v.to_le_bytes());
        put(u32::from_le_bytes(*b"Xcur"), &mut out);
        put(16, &mut out);
        put(0x1_0000, &mut out);
        put(images.len() as u32, &mut out);
        let mut pos = 16 + 12 * images.len() as u32;
        for (size, w, h, _, _) in images {
            put(XCURSOR_IMAGE, &mut out);
            put(*size, &mut out);
            put(pos, &mut out);
            pos += 36 + w * h * 4;
        }
        for (size, w, h, (xh, yh), argb) in images {
            for v in [36, XCURSOR_IMAGE, *size, 1, *w, *h, *xh, *yh, 0] {
                put(v, &mut out);
            }
            for _ in 0..w * h {
                put(*argb, &mut out);
            }
        }
        out
    }

    #[test]
    fn parses_xcursor_images() {
        let file = xcursor(&[
            (24, 2, 3, (1, 2), 0x80ff_0000),
            (24, 2, 3, (1, 2), 0), // a second frame of the same size
            (48, 4, 6, (2, 4), 0xff00_ff00),
        ]);
        let images = parse_xcursor(&file);
        assert_eq!(images.len(), 2);
        let (w, h, hot, rgba) = &images[0];
        assert_eq!((*w, *h, *hot), (2, 3, (1, 2)));
        assert_eq!(&rgba[..4], &[0xff, 0, 0, 0x80]);
        assert_eq!(rgba.len(), 2 * 3 * 4);
        assert_eq!(&images[1].3[..4], &[0, 0xff, 0, 0xff]);
        assert!(parse_xcursor(b"not a cursor").is_empty());
        assert!(parse_xcursor(&file[..40]).is_empty());
    }

    #[test]
    fn normalizes_by_the_stream_size() {
        assert_eq!(normalize((960, 270), (1920, 1080)), (0.5, 0.25));
        assert_eq!(normalize((-192, 1188), (1920, 1080)), (-0.1, 1.1));
        assert_eq!(normalize((5, 5), (0, 0)), (5.0, 5.0));
    }

    #[test]
    fn converts_bitmaps_to_rgba() {
        // BGRA (12), 1×2 with 4 bytes of row padding.
        let pixels = [1, 2, 3, 4, 0, 0, 0, 0, 5, 6, 7, 8];
        let bitmap = CursorBitmap {
            format: 12,
            width: 1,
            height: 2,
            stride: 8,
            hotspot: (0, 0),
            pixels: &pixels,
        };
        assert_eq!(bitmap_rgba(&bitmap).unwrap(), vec![3, 2, 1, 4, 7, 6, 5, 8]);
        let rgbx = CursorBitmap {
            format: 7,
            stride: 4,
            height: 1,
            ..bitmap
        };
        assert_eq!(bitmap_rgba(&rgbx).unwrap(), vec![1, 2, 3, 255]);
        let unknown = CursorBitmap { format: 99, ..rgbx };
        assert!(bitmap_rgba(&unknown).is_none());
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("bixat_cursor_log_{}_{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn logs_normalized_positions_with_the_classified_kind() {
        let dir = temp_dir("log");
        let path = dir.join("cursor.ndjson");
        let writer = CursorTrackWriter::create(path.to_str().unwrap()).unwrap();
        // The theme's I-beam: a 2×2 opaque black square, hotspot (1, 1).
        let ibeam = ThemeImage {
            kind: CursorKind::IBeam,
            width: 2,
            height: 2,
            hotspot: (1, 1),
            rgba: [0, 0, 0, 255].repeat(4),
        };
        let mut log = CursorLog::new(writer, vec![ibeam]);
        log.set_first_frame(10.0);
        let pixels = [0u8, 0, 0, 255].repeat(4); // RGBA (11)
        let with_bitmap = CursorMeta {
            position: (960, 270),
            bitmap: Some(CursorBitmap {
                format: 11,
                width: 2,
                height: 2,
                stride: 8,
                hotspot: (1, 1),
                pixels: &pixels,
            }),
        };
        log.cursor(10.5, &with_bitmap, (1920, 1080));
        // Same position and shape: no new line.
        log.cursor(
            10.6,
            &CursorMeta {
                position: (960, 270),
                bitmap: None,
            },
            (1920, 1080),
        );
        log.cursor(
            11.0,
            &CursorMeta {
                position: (0, 1080),
                bitmap: None,
            },
            (1920, 1080),
        );
        log.flush();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "{\"t\":0.500000,\"x\":0.500000,\"y\":0.250000,\"k\":\"iBeam\"}\n\
             {\"t\":1.000000,\"x\":0.000000,\"y\":1.000000,\"k\":\"iBeam\"}\n"
        );
    }

    #[test]
    fn finds_cursors_through_inherited_themes() {
        let dir = temp_dir("themes");
        let cursors = dir.join("Base/cursors");
        std::fs::create_dir_all(&cursors).unwrap();
        std::fs::write(
            cursors.join("text"),
            xcursor(&[(24, 2, 2, (1, 1), 0xff00_0000)]),
        )
        .unwrap();
        std::fs::create_dir_all(dir.join("default")).unwrap();
        std::fs::write(
            dir.join("default/index.theme"),
            "[Icon Theme]\nInherits = Missing, Base\n",
        )
        .unwrap();
        let dirs = vec![dir.join("nowhere"), dir.clone()];
        assert_eq!(
            find_cursor(&dirs, "default", "text", 0),
            Some(cursors.join("text"))
        );
        assert_eq!(find_cursor(&dirs, "default", "xterm", 0), None);
        let images = theme_images(&dirs, &["Custom".into(), "default".into()]);
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].kind, CursorKind::IBeam);
    }

    #[test]
    fn reads_the_gsettings_value() {
        assert_eq!(parse_gsettings_string("'Yaru'\n"), Some("Yaru".into()));
        assert_eq!(parse_gsettings_string("''\n"), None);
        assert_eq!(
            inherits("Name=x\nInherits=Adwaita\n"),
            vec!["Adwaita".to_string()]
        );
    }
}
