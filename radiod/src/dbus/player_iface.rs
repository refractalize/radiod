use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{mpsc, Mutex};
use zbus::interface;
use zbus::object_server::SignalEmitter;
use zbus::zvariant::Value;

use crate::mpv_ipc::{MpvCommand, MpvEvent, MpvIpc};
use crate::player::{PlaybackStatus, PlayerState};

const OBJECT_PATH: &str = "/org/mpris/MediaPlayer2";

pub struct PlayerIface {
    pub state: Arc<Mutex<PlayerState>>,
}

#[interface(name = "org.mpris.MediaPlayer2.Player")]
impl PlayerIface {
    async fn next(&self) {}
    async fn previous(&self) {}
    async fn seek(&self, _offset: i64) {}

    async fn play(&self, #[zbus(signal_emitter)] emitter: SignalEmitter<'_>) {
        let task_args = {
            let mut guard = self.state.lock().await;
            if guard.status == PlaybackStatus::Paused {
                guard.resume().await;
                None
            } else {
                match guard.play().await {
                    Ok(()) => start_task_args(&mut guard),
                    Err(e) => {
                        tracing::warn!("Play failed: {e}");
                        return;
                    }
                }
            }
        };
        let _ = self.playback_status_changed(&emitter).await;
        if let Some((url, socket_path, cmd_rx)) = task_args {
            spawn_mpv_event_task(url, socket_path, cmd_rx, self.state.clone(), emitter.connection().clone());
        }
    }

    async fn pause(&self, #[zbus(signal_emitter)] emitter: SignalEmitter<'_>) {
        self.state.lock().await.pause().await;
        let _ = self.playback_status_changed(&emitter).await;
    }

    async fn stop(&self, #[zbus(signal_emitter)] emitter: SignalEmitter<'_>) {
        self.state.lock().await.stop().await;
        let _ = self.playback_status_changed(&emitter).await;
    }

    async fn play_pause(&self, #[zbus(signal_emitter)] emitter: SignalEmitter<'_>) {
        let task_args = {
            let mut guard = self.state.lock().await;
            match guard.status.clone() {
                PlaybackStatus::Playing => {
                    guard.pause().await;
                    None
                }
                PlaybackStatus::Paused => {
                    guard.resume().await;
                    None
                }
                PlaybackStatus::Stopped => match guard.play().await {
                    Ok(()) => start_task_args(&mut guard),
                    Err(e) => {
                        tracing::warn!("PlayPause play failed: {e}");
                        None
                    }
                },
            }
        };
        let _ = self.playback_status_changed(&emitter).await;
        if let Some((url, socket_path, cmd_rx)) = task_args {
            spawn_mpv_event_task(url, socket_path, cmd_rx, self.state.clone(), emitter.connection().clone());
        }
    }

    async fn open_uri(&self, uri: String, #[zbus(signal_emitter)] emitter: SignalEmitter<'_>) {
        let task_args = {
            let mut guard = self.state.lock().await;
            guard.url = Some(uri);
            match guard.play().await {
                Ok(()) => start_task_args(&mut guard),
                Err(e) => {
                    tracing::warn!("OpenUri play failed: {e}");
                    None
                }
            }
        };
        let _ = self.playback_status_changed(&emitter).await;
        if let Some((url, socket_path, cmd_rx)) = task_args {
            spawn_mpv_event_task(url, socket_path, cmd_rx, self.state.clone(), emitter.connection().clone());
        }
    }

    #[zbus(property)]
    async fn playback_status(&self) -> String {
        self.state.lock().await.playback_status().to_string()
    }

    #[zbus(property)]
    fn loop_status(&self) -> &str {
        "None"
    }

    #[zbus(property)]
    fn rate(&self) -> f64 {
        1.0
    }

    #[zbus(property)]
    fn shuffle(&self) -> bool {
        false
    }

    #[zbus(property)]
    async fn metadata(&self) -> HashMap<String, Value<'static>> {
        self.state.lock().await.metadata.clone()
    }

    #[zbus(property)]
    fn volume(&self) -> f64 {
        1.0
    }

    #[zbus(property)]
    fn position(&self) -> i64 {
        0
    }

    #[zbus(property)]
    fn minimum_rate(&self) -> f64 {
        1.0
    }

    #[zbus(property)]
    fn maximum_rate(&self) -> f64 {
        1.0
    }

    #[zbus(property)]
    fn can_go_next(&self) -> bool {
        false
    }

    #[zbus(property)]
    fn can_go_previous(&self) -> bool {
        false
    }

    #[zbus(property)]
    fn can_play(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn can_pause(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn can_seek(&self) -> bool {
        false
    }

    #[zbus(property)]
    fn can_control(&self) -> bool {
        true
    }
}

/// Extracts the arguments needed to spawn an mpv event task after a fresh play() call.
/// Creates the command channel and registers the sender in PlayerState.
fn start_task_args(
    guard: &mut PlayerState,
) -> Option<(String, PathBuf, mpsc::Receiver<MpvCommand>)> {
    let url = guard.url.clone()?;
    let socket_path = guard.socket_path()?.to_path_buf();
    let (tx, rx) = mpsc::channel(8);
    guard.set_command_sender(tx);
    Some((url, socket_path, rx))
}

pub fn spawn_mpv_event_task(
    url: String,
    socket_path: PathBuf,
    cmd_rx: mpsc::Receiver<MpvCommand>,
    state: Arc<Mutex<PlayerState>>,
    conn: zbus::Connection,
) {
    tokio::spawn(async move {
        let ipc = match MpvIpc::connect(&socket_path, 20, Duration::from_millis(50)).await {
            Ok(ipc) => ipc,
            Err(e) => {
                tracing::warn!("Failed to connect to mpv IPC: {e}");
                {
                    let mut g = state.lock().await;
                    if g.url.as_deref() == Some(&url) {
                        g.status = PlaybackStatus::Stopped;
                    }
                }
                emit_playback_status_changed(&conn).await;
                return;
            }
        };

        let mut rx = ipc.spawn_event_loop(url.clone(), cmd_rx);

        while let Some(event) = rx.recv().await {
            match event {
                MpvEvent::MetadataChanged(meta) => {
                    {
                        let mut g = state.lock().await;
                        if g.url.as_deref() != Some(&url)
                            || g.status != PlaybackStatus::Playing
                        {
                            return;
                        }
                        g.metadata = meta;
                    }
                    emit_metadata_changed(&conn).await;
                }
                MpvEvent::EndFile => {
                    {
                        let mut g = state.lock().await;
                        if g.url.as_deref() == Some(&url) {
                            g.status = PlaybackStatus::Stopped;
                        }
                    }
                    emit_playback_status_changed(&conn).await;
                    return;
                }
            }
        }

        // Channel closed = IPC disconnect (mpv crash / network drop)
        {
            let mut g = state.lock().await;
            if g.url.as_deref() == Some(&url) {
                g.status = PlaybackStatus::Stopped;
            }
        }
        emit_playback_status_changed(&conn).await;
    });
}

async fn emit_metadata_changed(conn: &zbus::Connection) {
    if let Ok(iface_ref) = conn
        .object_server()
        .interface::<_, PlayerIface>(OBJECT_PATH)
        .await
    {
        let signal_emitter = iface_ref.signal_emitter();
        let _ = iface_ref.get().await.metadata_changed(&signal_emitter).await;
    }
}

async fn emit_playback_status_changed(conn: &zbus::Connection) {
    if let Ok(iface_ref) = conn
        .object_server()
        .interface::<_, PlayerIface>(OBJECT_PATH)
        .await
    {
        let signal_emitter = iface_ref.signal_emitter();
        let _ = iface_ref
            .get()
            .await
            .playback_status_changed(&signal_emitter)
            .await;
    }
}
