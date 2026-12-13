//! Which GStreamer elements a recording needs, and which distro package
//! provides each one (we ship no codecs).

/// H.264 encoders in order of preference: VA (GStreamer 1.22+), VA-API
/// (gstreamer-vaapi), x264 (plugins-ugly), OpenH264 (plugins-bad).
pub(crate) const VIDEO_ENCODERS: [&str; 4] =
    ["vah264enc", "vaapih264enc", "x264enc", "openh264enc"];

/// The first available H.264 encoder.
pub(crate) fn pick_video(available: &dyn Fn(&str) -> bool) -> Option<&'static str> {
    VIDEO_ENCODERS.into_iter().find(|e| available(e))
}

/// The package that provides `element` on Ubuntu/Debian.
fn package_of(element: &str) -> &'static str {
    match element {
        "x264enc" => "gstreamer1.0-plugins-ugly",
        "vah264enc" | "openh264enc" | "h264parse" => "gstreamer1.0-plugins-bad",
        "vaapih264enc" => "gstreamer1.0-vaapi",
        "avenc_aac" => "gstreamer1.0-libav",
        "pulsesrc" => "gstreamer1.0-pulseaudio",
        "ximagesrc" | "mp4mux" | "qtdemux" => "gstreamer1.0-plugins-good",
        "pipewiresrc" => "gstreamer1.0-pipewire",
        "filesrc" | "filesink" | "queue" | "capsfilter" => "libgstreamer1.0-0",
        // videoconvert, videoscale, audioconvert, audioresample,
        // audiomixer, appsrc
        _ => "gstreamer1.0-plugins-base",
    }
}

/// `encoder_missing:` text for the missing elements: what is missing and
/// the packages to install.
/// A missing H.264 encoder is reported as `x264enc`, the one every
/// supported distro packages.
pub(crate) fn missing_packages_message(missing: &[&str]) -> String {
    let what: Vec<String> = missing
        .iter()
        .map(|e| {
            if VIDEO_ENCODERS.contains(e) {
                format!("an H.264 encoder ({e})")
            } else {
                (*e).to_string()
            }
        })
        .collect();
    let mut packages: Vec<&str> = Vec::new();
    for e in missing {
        let p = package_of(e);
        if !packages.contains(&p) {
            packages.push(p);
        }
    }
    format!(
        "missing GStreamer elements: {}. Install: {}",
        what.join(", "),
        packages.join(" ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefers_hardware_encoders() {
        assert_eq!(pick_video(&|_| true), Some("vah264enc"));
        assert_eq!(pick_video(&|e| e != "vah264enc"), Some("vaapih264enc"));
        assert_eq!(
            pick_video(&|e| e == "x264enc" || e == "openh264enc"),
            Some("x264enc")
        );
    }

    #[test]
    fn falls_back_to_openh264() {
        assert_eq!(pick_video(&|e| e == "openh264enc"), Some("openh264enc"));
    }

    #[test]
    fn no_encoder_is_none() {
        assert_eq!(pick_video(&|_| false), None);
        assert_eq!(pick_video(&|e| e == "avenc_aac"), None);
    }

    #[test]
    fn missing_encoder_names_plugins_ugly() {
        let m = missing_packages_message(&["x264enc"]);
        assert!(m.contains("gstreamer1.0-plugins-ugly"), "{m}");
        assert!(m.contains("H.264"), "{m}");
    }

    #[test]
    fn missing_aac_names_libav() {
        let m = missing_packages_message(&["avenc_aac"]);
        assert!(m.contains("gstreamer1.0-libav"), "{m}");
        assert!(!m.contains("plugins-ugly"), "{m}");
    }

    #[test]
    fn several_missing_packages_are_listed_once() {
        let m = missing_packages_message(&["x264enc", "avenc_aac", "h264parse", "openh264enc"]);
        assert!(m.contains("gstreamer1.0-plugins-ugly"), "{m}");
        assert!(m.contains("gstreamer1.0-libav"), "{m}");
        assert_eq!(m.matches("gstreamer1.0-plugins-bad").count(), 1, "{m}");
    }
}
