//! Default H.264 bitrate and output-size rules.

/// Default bitrate: 0.2 bits per pixel per frame, rounded to the nearest
/// 1000 kbps, at least 1000 and at most 50000.
pub(crate) fn default_kbps(width: u32, height: u32, fps: u32) -> u32 {
    let bps = f64::from(width) * f64::from(height) * f64::from(fps) * 0.2;
    let kbps = ((bps / 1000.0 / 1000.0).round() * 1000.0) as u32;
    kbps.clamp(1000, 50000)
}

/// The video size for a `width`×`height` source: scaled down (aspect kept)
/// so the shorter side is at most `max_shorter_side`, with both sides even
/// (H.264 needs even sizes). Never scales up.
pub(crate) fn fit_resolution(width: u32, height: u32, max_shorter_side: Option<u32>) -> (u32, u32) {
    let even = |v: u32| (v & !1).max(2);
    let shorter = width.min(height);
    match max_shorter_side {
        Some(max) if max > 0 && shorter > max => {
            let scale = f64::from(max) / f64::from(shorter);
            let w = (f64::from(width) * scale).round() as u32;
            let h = (f64::from(height) * scale).round() as u32;
            (even(w), even(h))
        }
        _ => (even(width), even(height)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_bitrate_is_point_two_bits_per_pixel_per_frame() {
        assert_eq!(default_kbps(1920, 1080, 30), 12000);
    }

    #[test]
    fn default_bitrate_is_capped() {
        assert_eq!(default_kbps(3840, 2160, 60), 50000);
    }

    #[test]
    fn default_bitrate_has_a_floor() {
        assert_eq!(default_kbps(160, 120, 1), 1000);
    }

    #[test]
    fn fit_scales_the_shorter_side_and_keeps_aspect() {
        assert_eq!(fit_resolution(3024, 1964, Some(1080)), (1662, 1080));
        assert_eq!(fit_resolution(1080, 1920, Some(720)), (720, 1280));
    }

    #[test]
    fn fit_never_scales_up() {
        assert_eq!(fit_resolution(1280, 720, Some(1080)), (1280, 720));
    }

    #[test]
    fn fit_makes_native_sizes_even() {
        assert_eq!(fit_resolution(1365, 767, None), (1364, 766));
        assert_eq!(fit_resolution(1365, 767, Some(2000)), (1364, 766));
    }
}
