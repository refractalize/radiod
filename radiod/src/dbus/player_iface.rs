use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{mpsc, Mutex, RwLock};
use zbus::interface;
use zbus::object_server::SignalEmitter;
use zbus::zvariant::Value;

use crate::config::Preset;
use crate::dbus::presets_iface::emit_current_preset_changed;
use crate::mpv_ipc::{MpvCommand, MpvEvent, MpvIpc};
use crate::player::{PlaybackStatus, PlayerState};

const OBJECT_PATH: &str = "/org/mpris/MediaPlayer2";

pub struct PlayerIface {
    pub state: Arc<Mutex<PlayerState>>,
    pub presets: Arc<RwLock<Vec<Preset>>>,
}

#[interface(name = "org.mpris.MediaPlayer2.Player")]
impl PlayerIface {
    async fn next(&self, #[zbus(signal_emitter)] emitter: SignalEmitter<'_>) {
        let next = {
            let current = self.state.lock().await.current_preset.clone();
            let presets = self.presets.read().await;
            if presets.is_empty() {
                return;
            }
            let idx = current
                .and_then(|name| presets.iter().position(|p| p.name == name))
                .map(|i| (i + 1) % presets.len())
                .unwrap_or(0);
            let p = &presets[idx];
            (p.name.clone(), p.url.clone())
        };
        play_preset_url(next.0, next.1, self.state.clone(), emitter.connection()).await;
    }

    async fn previous(&self, #[zbus(signal_emitter)] emitter: SignalEmitter<'_>) {
        let prev = {
            let current = self.state.lock().await.current_preset.clone();
            let presets = self.presets.read().await;
            if presets.is_empty() {
                return;
            }
            let idx = current
                .and_then(|name| presets.iter().position(|p| p.name == name))
                .map(|i| (i + presets.len() - 1) % presets.len())
                .unwrap_or(0);
            let p = &presets[idx];
            (p.name.clone(), p.url.clone())
        };
        play_preset_url(prev.0, prev.1, self.state.clone(), emitter.connection()).await;
    }

    async fn seek(&self, _offset: i64) {}

    async fn play(&self, #[zbus(signal_emitter)] emitter: SignalEmitter<'_>) {
        let task_args = {
            let mut guard = self.state.lock().await;
            if guard.status == PlaybackStatus::Paused {
                guard.resume().await;
                None
            } else {
                match guard.play().await {
                    Ok(()) => guard.take_task_args(),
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
        emit_current_preset_changed(emitter.connection()).await;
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
                    Ok(()) => guard.take_task_args(),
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
            guard.current_preset = None;
            match guard.play().await {
                Ok(()) => guard.take_task_args(),
                Err(e) => {
                    tracing::warn!("OpenUri play failed: {e}");
                    None
                }
            }
        };
        let _ = self.playback_status_changed(&emitter).await;
        emit_current_preset_changed(emitter.connection()).await;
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
        true
    }

    #[zbus(property)]
    fn can_go_previous(&self) -> bool {
        true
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

/// Play a named preset: sets URL, starts mpv, updates current_preset, emits signals.
pub async fn play_preset_url(
    name: String,
    url: String,
    state: Arc<Mutex<PlayerState>>,
    conn: &zbus::Connection,
) {
    let task_args = {
        let mut guard = state.lock().await;
        guard.url = Some(url);
        match guard.play().await {
            Ok(()) => {
                guard.current_preset = Some(name);
                guard.take_task_args()
            }
            Err(e) => {
                tracing::warn!("Failed to play preset: {e}");
                None
            }
        }
    };
    emit_playback_status_changed(conn).await;
    emit_current_preset_changed(conn).await;
    if let Some((url, socket_path, cmd_rx)) = task_args {
        spawn_mpv_event_task(url, socket_path, cmd_rx, state, conn.clone());
    }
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

pub async fn emit_playback_status_changed(conn: &zbus::Connection) {
    if let Ok(iface_ref) = conn
        .object_server()
        .interface::<_, PlayerIface>(OBJECT_PATH)
        .await
    {
        let emitter = iface_ref.signal_emitter();
        let _ = iface_ref
            .get()
            .await
            .playback_status_changed(&emitter)
            .await;
    }
}

pub async fn emit_metadata_changed(conn: &zbus::Connection) {
    if let Ok(iface_ref) = conn
        .object_server()
        .interface::<_, PlayerIface>(OBJECT_PATH)
        .await
    {
        let emitter = iface_ref.signal_emitter();
        let _ = iface_ref.get().await.metadata_changed(&emitter).await;
    }
}

