//! The xdg-desktop-portal ScreenCast session (D-Bus, through `ashpd`).
//!
//! The portal shows the system's "share your screen" dialog on every
//! start; the user picks the monitor. The session hands out one PipeWire
//! node and a remote fd to read it from.

use crate::desktop::common::{err, ErrorCode};
use ashpd::desktop::screencast::{CursorMode, Screencast, SelectSourcesOptions, SourceType};
use ashpd::desktop::{ResponseError, Session};
use futures_util::StreamExt;
use std::os::fd::OwnedFd;
use std::sync::Arc;
use std::time::Duration;
use tokio::runtime::Runtime;

/// How long a quick portal query (support check, closing) may take.
const QUERY_TIMEOUT: Duration = Duration::from_secs(3);

/// The cursor mode to ask for. `show_cursor` draws it into the video
/// (Embedded). Otherwise metadata when the portal offers it, which is what
/// the cursor track reads; without a track, Hidden is enough. Embedded is
/// the fallback every portal has.
pub(crate) fn choose_cursor_mode(
    show_cursor: bool,
    track: bool,
    available: CursorMode,
) -> CursorMode {
    if show_cursor {
        CursorMode::EMBEDDED
    } else if !track && available.contains(CursorMode::HIDDEN) {
        CursorMode::HIDDEN
    } else if available.contains(CursorMode::METADATA) {
        CursorMode::METADATA
    } else {
        CursorMode::EMBEDDED
    }
}

fn runtime() -> anyhow::Result<Runtime> {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .thread_name("bixat-portal")
        .enable_all()
        .build()
        .map_err(|e| {
            err(
                ErrorCode::Failed,
                format!("cannot start the portal runtime: {e}"),
            )
        })
}

/// Whether the ScreenCast portal is there and can share a monitor.
pub(crate) fn available() -> bool {
    let Ok(rt) = runtime() else {
        return false;
    };
    rt.block_on(async {
        tokio::time::timeout(QUERY_TIMEOUT, async {
            let proxy = Screencast::new().await.ok()?;
            proxy.available_source_types().await.ok()
        })
        .await
        .ok()
        .flatten()
        .is_some_and(|types| types.contains(SourceType::MONITOR))
    })
}

/// A started screen cast. Dropping it closes the session.
pub(crate) struct PortalSession {
    runtime: Runtime,
    session: Arc<Session<Screencast>>,
    fd: Option<OwnedFd>,
    pub node_id: u32,
    /// The stream size the portal announced, if any.
    pub size: Option<(u32, u32)>,
    pub cursor_mode: CursorMode,
}

fn portal_error(e: ashpd::Error) -> anyhow::Error {
    match e {
        ashpd::Error::Response(ResponseError::Cancelled) => {
            err(ErrorCode::Cancelled, "the screen share was cancelled")
        }
        e => err(ErrorCode::Failed, format!("screen cast portal: {e}")),
    }
}

/// Asks the user what to share (blocks until they answer) and opens the
/// PipeWire remote.
pub(crate) fn open(show_cursor: bool, track: bool) -> anyhow::Result<PortalSession> {
    let runtime = runtime()?;
    let (session, node_id, size, fd, cursor_mode) = runtime.block_on(async {
        let proxy = Screencast::new().await.map_err(|e| {
            err(
                ErrorCode::Unsupported,
                format!("no screen cast portal: {e}"),
            )
        })?;
        // Version 1 portals have no AvailableCursorModes; all have Embedded.
        let available = proxy
            .available_cursor_modes()
            .await
            .unwrap_or(CursorMode::EMBEDDED);
        let cursor_mode = choose_cursor_mode(show_cursor, track, available);
        let session = Arc::new(
            proxy
                .create_session(Default::default())
                .await
                .map_err(portal_error)?,
        );
        let started = async {
            proxy
                .select_sources(
                    &session,
                    SelectSourcesOptions::default()
                        .set_cursor_mode(cursor_mode)
                        .set_sources(SourceType::MONITOR)
                        .set_multiple(false),
                )
                .await?
                .response()?;
            let streams = proxy
                .start(&session, None, Default::default())
                .await?
                .response()?;
            let fd = proxy
                .open_pipe_wire_remote(&session, Default::default())
                .await?;
            Ok::<_, ashpd::Error>((streams, fd))
        }
        .await;
        let (streams, fd) = match started {
            Ok(v) => v,
            Err(e) => {
                let _ = tokio::time::timeout(QUERY_TIMEOUT, session.close()).await;
                return Err(portal_error(e));
            }
        };
        let Some(stream) = streams.streams().first() else {
            let _ = tokio::time::timeout(QUERY_TIMEOUT, session.close()).await;
            return Err(err(ErrorCode::Cancelled, "nothing was chosen to share"));
        };
        let size = stream
            .size()
            .filter(|(w, h)| *w > 0 && *h > 0)
            .map(|(w, h)| (w as u32, h as u32));
        Ok((session, stream.pipe_wire_node_id(), size, fd, cursor_mode))
    })?;
    Ok(PortalSession {
        runtime,
        session,
        fd: Some(fd),
        node_id,
        size,
        cursor_mode,
    })
}

impl PortalSession {
    /// The PipeWire remote's fd (once).
    pub(crate) fn take_fd(&mut self) -> Option<OwnedFd> {
        self.fd.take()
    }

    /// Calls `on_closed` when the portal closes the session (the user
    /// pressed "Stop sharing", the monitor went away, ...).
    pub(crate) fn on_closed(&self, on_closed: impl FnOnce() + Send + 'static) {
        let session = self.session.clone();
        self.runtime.spawn(async move {
            if let Ok(mut closed) = session.receive_closed().await {
                if closed.next().await.is_some() {
                    on_closed();
                }
            }
        });
    }
}

impl Drop for PortalSession {
    fn drop(&mut self) {
        let session = self.session.clone();
        let _ = self
            .runtime
            .block_on(async move { tokio::time::timeout(QUERY_TIMEOUT, session.close()).await });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_mode_table() {
        let all = CursorMode::HIDDEN | CursorMode::EMBEDDED | CursorMode::METADATA;
        let no_metadata = CursorMode::HIDDEN | CursorMode::EMBEDDED;
        let cases = [
            // (show_cursor, track, available, expected)
            (true, true, all, CursorMode::EMBEDDED),
            (true, false, all, CursorMode::EMBEDDED),
            (false, true, all, CursorMode::METADATA),
            (false, false, all, CursorMode::HIDDEN),
            (false, true, no_metadata, CursorMode::EMBEDDED),
            (false, false, no_metadata, CursorMode::HIDDEN),
            (false, false, CursorMode::EMBEDDED, CursorMode::EMBEDDED),
            (
                false,
                true,
                CursorMode::EMBEDDED | CursorMode::METADATA,
                CursorMode::METADATA,
            ),
        ];
        for (show, track, available, expected) in cases {
            assert_eq!(
                choose_cursor_mode(show, track, available),
                expected,
                "show={show} track={track} available={available:?}"
            );
        }
    }
}
