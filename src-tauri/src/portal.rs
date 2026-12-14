//! The desktop portal on Wayland: the system dialog that lets Rekko record a
//! screen or window (ScreenCast), and screenshots (Screenshot).

use ashpd::desktop::screencast::{CursorMode, Screencast, SourceType};
use ashpd::desktop::screenshot::Screenshot;
use ashpd::desktop::PersistMode;
use std::os::fd::OwnedFd;
use std::path::PathBuf;
use tokio::sync::{mpsc, oneshot};

enum Ask {
    /// A new connection to PipeWire for one GStreamer process.
    Remote(oneshot::Sender<Result<OwnedFd, String>>),
}

/// A screen cast the user allowed. It stays open until dropped, so "Start
/// over" can record again without asking.
pub struct Cast {
    pub node: u32,
    /// The size of the chosen screen or window, when the portal says.
    pub size: Option<(u32, u32)>,
    asks: mpsc::Sender<Ask>,
    _close: oneshot::Sender<()>,
}

fn why(e: ashpd::Error) -> String {
    match e {
        ashpd::Error::Response(ashpd::desktop::ResponseError::Cancelled) => "Recording wasn't allowed.".into(),
        e => format!("The screen sharing dialog failed: {e}"),
    }
}

impl Cast {
    /// Shows the system dialog to choose a screen or window.
    pub async fn start() -> Result<Cast, String> {
        let (ready_tx, ready_rx) = oneshot::channel::<Result<(u32, Option<(u32, u32)>), String>>();
        let (ask_tx, mut ask_rx) = mpsc::channel::<Ask>(4);
        let (close_tx, close_rx) = oneshot::channel::<()>();
        tauri::async_runtime::spawn(async move {
            let run = async {
                let proxy = Screencast::new().await.map_err(why)?;
                let session = proxy.create_session().await.map_err(why)?;
                proxy
                    .select_sources(&session, CursorMode::Embedded, SourceType::Monitor | SourceType::Window, false, None, PersistMode::DoNot)
                    .await
                    .map_err(why)?;
                let streams = proxy.start(&session, None).await.map_err(why)?.response().map_err(why)?;
                let stream = streams.streams().first().ok_or("No screen was chosen.")?;
                let size = stream.size().map(|(w, h)| (w.max(2) as u32, h.max(2) as u32));
                Ok::<_, String>((proxy, session, stream.pipe_wire_node_id(), size))
            };
            let (proxy, session, node, size) = match run.await {
                Ok(v) => v,
                Err(e) => {
                    let _ = ready_tx.send(Err(e));
                    return;
                }
            };
            let _ = ready_tx.send(Ok((node, size)));
            let mut close_rx = close_rx;
            loop {
                tokio::select! {
                    ask = ask_rx.recv() => match ask {
                        Some(Ask::Remote(reply)) => {
                            let _ = reply.send(proxy.open_pipe_wire_remote(&session).await.map_err(why));
                        }
                        None => break,
                    },
                    _ = &mut close_rx => break,
                }
            }
            let _ = session.close().await;
        });
        let (node, size) = ready_rx.await.map_err(|_| "The screen sharing dialog closed.".to_string())??;
        Ok(Cast { node, size, asks: ask_tx, _close: close_tx })
    }

    /// A file descriptor for `pipewiresrc fd=…`.
    pub async fn remote(&self) -> Result<OwnedFd, String> {
        let (tx, rx) = oneshot::channel();
        self.asks.send(Ask::Remote(tx)).await.map_err(|_| "The screen sharing ended.".to_string())?;
        rx.await.map_err(|_| "The screen sharing ended.".to_string())?
    }
}

/// A screenshot of the whole screen through the portal; answers the file it wrote.
pub async fn screenshot() -> Result<PathBuf, String> {
    let shot = Screenshot::request()
        .interactive(false)
        .modal(false)
        .send()
        .await
        .map_err(|e| format!("Couldn't take the screenshot: {e}"))?
        .response()
        .map_err(|e| match e {
            ashpd::Error::Response(ashpd::desktop::ResponseError::Cancelled) => "The screenshot wasn't allowed.".to_string(),
            e => format!("Couldn't take the screenshot: {e}"),
        })?;
    shot.uri().to_file_path().map_err(|_| "The screenshot came back in a place Rekko can't read.".to_string())
}
