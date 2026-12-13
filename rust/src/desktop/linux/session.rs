//! Which display server this process talks to.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SessionKind {
    X11,
    Wayland,
    Unknown,
}

/// The session kind of this process.
pub(crate) fn kind() -> SessionKind {
    kind_from(&|name| std::env::var(name).ok())
}

/// `XDG_SESSION_TYPE` decides when it says `x11` or `wayland`; otherwise
/// `WAYLAND_DISPLAY`, then `DISPLAY` (e.g. under `xvfb-run`).
pub(crate) fn kind_from(env: &dyn Fn(&str) -> Option<String>) -> SessionKind {
    let set = |name: &str| env(name).is_some_and(|v| !v.is_empty());
    match env("XDG_SESSION_TYPE")
        .map(|v| v.to_ascii_lowercase())
        .as_deref()
    {
        Some("x11") => return SessionKind::X11,
        Some("wayland") => return SessionKind::Wayland,
        _ => {}
    }
    if set("WAYLAND_DISPLAY") {
        SessionKind::Wayland
    } else if set("DISPLAY") {
        SessionKind::X11
    } else {
        SessionKind::Unknown
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kind_with(vars: &[(&str, &str)]) -> SessionKind {
        let vars: Vec<(String, String)> = vars
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        kind_from(&|name| vars.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone()))
    }

    #[test]
    fn session_kind_table() {
        let cases: &[(&[(&str, &str)], SessionKind)] = &[
            (
                &[("XDG_SESSION_TYPE", "x11"), ("DISPLAY", ":0")],
                SessionKind::X11,
            ),
            (
                &[
                    ("XDG_SESSION_TYPE", "wayland"),
                    ("WAYLAND_DISPLAY", "wayland-0"),
                    ("DISPLAY", ":0"),
                ],
                SessionKind::Wayland,
            ),
            (&[("WAYLAND_DISPLAY", "wayland-0")], SessionKind::Wayland),
            (
                &[("WAYLAND_DISPLAY", "wayland-0"), ("DISPLAY", ":0")],
                SessionKind::Wayland,
            ),
            (
                &[("XDG_SESSION_TYPE", "tty"), ("DISPLAY", ":99")],
                SessionKind::X11,
            ),
            (&[("DISPLAY", ":99")], SessionKind::X11),
            (&[("XDG_SESSION_TYPE", "X11")], SessionKind::X11),
            (
                &[("WAYLAND_DISPLAY", ""), ("DISPLAY", "")],
                SessionKind::Unknown,
            ),
            (&[], SessionKind::Unknown),
        ];
        for (vars, expected) in cases {
            assert_eq!(kind_with(vars), *expected, "{vars:?}");
        }
    }
}
