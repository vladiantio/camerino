use ashpd::desktop::screencast::{CursorMode, Screencast, SelectSourcesOptions, SourceType};
use ashpd::desktop::PersistMode;
use std::os::fd::OwnedFd;
use std::sync::mpsc::Sender;
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug)]
pub enum PortalSource {
    Monitor,
    Window,
}

pub struct PortalStarted {
    pub fd: OwnedFd,
    pub node_id: u32,
    pub serial: Option<u64>,
    pub width: u32,
    pub height: u32,
    pub restore_token: Option<String>,
    pub session_stop: tokio::sync::oneshot::Sender<()>,
}

pub enum PortalEvent {
    Finished {
        user_id: String,
        result: Result<PortalStarted, String>,
    },
}

struct PortalJob {
    kind: PortalSource,
    restore_token: Option<String>,
    user_id: String,
    tx: Sender<PortalEvent>,
}

// ashpd caches one zbus connection in a process-wide static. Its background
// tasks run on the Tokio runtime that created it, so every portal request must
// share a single runtime that lives for the whole process. A per-request
// runtime dies with its session and leaves the cached connection unusable for
// subsequent selections.
static PORTAL_JOBS: OnceLock<Result<tokio::sync::mpsc::UnboundedSender<PortalJob>, String>> =
    OnceLock::new();

fn portal_sender() -> Result<&'static tokio::sync::mpsc::UnboundedSender<PortalJob>, String> {
    PORTAL_JOBS
        .get_or_init(|| {
            let (job_tx, mut job_rx) = tokio::sync::mpsc::unbounded_channel::<PortalJob>();
            let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();
            std::thread::Builder::new()
                .name("camerino-portal".to_string())
                .spawn(move || {
                    let runtime = match tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                    {
                        Ok(rt) => rt,
                        Err(e) => {
                            let _ =
                                ready_tx.send(Err(format!("Failed to start async runtime: {e}")));
                            return;
                        }
                    };
                    if ready_tx.send(Ok(())).is_err() {
                        return;
                    }
                    runtime.block_on(async move {
                        while let Some(job) = job_rx.recv().await {
                            tokio::spawn(run_request(job));
                        }
                    });
                })
                .map_err(|e| format!("Failed to start portal thread: {e}"))?;
            match ready_rx.recv() {
                Ok(Ok(())) => Ok(job_tx),
                Ok(Err(e)) => Err(e),
                Err(_) => Err("Portal thread exited before starting".to_string()),
            }
        })
        .as_ref()
        .map_err(Clone::clone)
}

pub fn request_screencast(
    kind: PortalSource,
    restore_token: Option<String>,
    user_id: String,
    tx: Sender<PortalEvent>,
) {
    let sender = match portal_sender() {
        Ok(sender) => sender,
        Err(e) => {
            let _ = tx.send(PortalEvent::Finished {
                user_id,
                result: Err(e),
            });
            return;
        }
    };
    let job = PortalJob {
        kind,
        restore_token,
        user_id,
        tx,
    };
    if let Err(err) = sender.send(job) {
        let PortalJob { user_id, tx, .. } = err.0;
        let _ = tx.send(PortalEvent::Finished {
            user_id,
            result: Err("Portal worker is not running".to_string()),
        });
    }
}

async fn run_request(job: PortalJob) {
    let PortalJob {
        kind,
        restore_token,
        user_id,
        tx,
    } = job;
    let setup: Result<_, String> = async {
        let proxy = Screencast::new().await.map_err(|e| e.to_string())?;
        let session = proxy
            .create_session(Default::default())
            .await
            .map_err(|e| e.to_string())?;
        let sources = match kind {
            PortalSource::Monitor => SourceType::MONITOR,
            PortalSource::Window => SourceType::WINDOW,
        };
        let mut options = SelectSourcesOptions::default()
            .set_sources(sources)
            .set_multiple(false)
            .set_cursor_mode(CursorMode::EMBEDDED)
            .set_persist_mode(PersistMode::ExplicitlyRevoked);
        if let Some(token) = restore_token.as_deref() {
            if !token.is_empty() {
                options = options.set_restore_token(Some(token));
            }
        }
        proxy
            .select_sources(&session, options)
            .await
            .map_err(|e| e.to_string())?;
        let response = proxy
            .start(&session, None, Default::default())
            .await
            .map_err(|e| e.to_string())?
            .response()
            .map_err(|e| format!("Screen cast selection failed: {e}"))?;
        let stream = response
            .streams()
            .first()
            .ok_or_else(|| "The portal returned no stream".to_string())?;
        let node_id = stream.pipe_wire_node_id();
        let serial = stream.pipewire_serial();
        let (width, height) = stream.size().unwrap_or((1920, 1080));
        let restore = response.restore_token().map(|s| s.to_string());
        let fd = proxy
            .open_pipe_wire_remote(&session, Default::default())
            .await
            .map_err(|e| e.to_string())?;
        Ok((
            proxy,
            session,
            fd,
            node_id,
            serial,
            width.max(0) as u32,
            height.max(0) as u32,
            restore,
        ))
    }
    .await;
    match setup {
        Ok((_proxy, session, fd, node_id, serial, width, height, restore)) => {
            let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
            let started = PortalStarted {
                fd,
                node_id,
                serial,
                width,
                height,
                restore_token: restore,
                session_stop: stop_tx,
            };
            if tx
                .send(PortalEvent::Finished {
                    user_id,
                    result: Ok(started),
                })
                .is_ok()
            {
                let _ = stop_rx.await;
            }
            let _ = session.close().await;
        }
        Err(e) => {
            let _ = tx.send(PortalEvent::Finished {
                user_id,
                result: Err(e),
            });
        }
    }
}
