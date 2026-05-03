use std::collections::HashMap;
use std::path::{Path, PathBuf};
use tokio::process::{Child, Command};
use tokio::sync::mpsc;
use tracing::{info, warn};
use zbus::zvariant::{ObjectPath, Value};

use crate::mpv_ipc::MpvCommand;

#[derive(Debug, Clone, PartialEq, Default)]
pub enum PlaybackStatus {
    Playing,
    Paused,
    #[default]
    Stopped,
}

impl PlaybackStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            PlaybackStatus::Playing => "Playing",
            PlaybackStatus::Paused => "Paused",
            PlaybackStatus::Stopped => "Stopped",
        }
    }
}

#[derive(Default)]
pub struct PlayerState {
    pub url: Option<String>,
    pub status: PlaybackStatus,
    pub metadata: HashMap<String, Value<'static>>,
    pub current_preset: Option<String>,
    child: Option<Child>,
    socket_path: Option<PathBuf>,
    command_tx: Option<mpsc::Sender<MpvCommand>>,
}

impl PlayerState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn playback_status(&self) -> &'static str {
        self.status.as_str()
    }

    pub fn socket_path(&self) -> Option<&Path> {
        self.socket_path.as_deref()
    }

    pub fn set_command_sender(&mut self, tx: mpsc::Sender<MpvCommand>) {
        self.command_tx = Some(tx);
    }

    /// Creates the mpv command channel and returns the args needed to spawn an event task.
    /// Call this immediately after a successful `play()`.
    pub fn take_task_args(&mut self) -> Option<(String, PathBuf, mpsc::Receiver<MpvCommand>)> {
        let url = self.url.clone()?;
        let socket_path = self.socket_path()?.to_path_buf();
        let (tx, rx) = mpsc::channel(8);
        self.set_command_sender(tx);
        Some((url, socket_path, rx))
    }

    /// Start playing the current URL. Always spawns a fresh mpv process.
    pub async fn play(&mut self) -> Result<(), String> {
        let url = self.url.clone().ok_or_else(|| "No URL set".to_string())?;
        self.stop_child().await;
        let socket_path = runtime_socket_path();
        let _ = std::fs::remove_file(&socket_path);
        info!("Starting mpv: {url}");
        let child = Command::new("mpv")
            .args([
                "--no-video",
                "--idle=no",
                "--really-quiet",
                &format!("--input-ipc-server={}", socket_path.display()),
                &url,
            ])
            .kill_on_drop(true)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|e| format!("Failed to spawn mpv: {e}"))?;
        self.child = Some(child);
        self.socket_path = Some(socket_path);
        self.status = PlaybackStatus::Playing;
        self.metadata = base_metadata(&url);
        Ok(())
    }

    /// Resume a paused stream via IPC. No-op if not paused.
    pub async fn resume(&mut self) {
        if self.status != PlaybackStatus::Paused {
            return;
        }
        if let Some(tx) = &self.command_tx {
            if tx.send(MpvCommand::SetPause(false)).await.is_ok() {
                info!("Resuming playback");
                self.status = PlaybackStatus::Playing;
            }
        }
    }

    /// Stop the stream and reset to Stopped.
    pub async fn stop(&mut self) {
        if self.status != PlaybackStatus::Stopped {
            info!("Stopping playback");
        }
        self.stop_child().await;
        self.status = PlaybackStatus::Stopped;
        self.current_preset = None;
    }

    /// Pause via IPC, keeping mpv alive.
    pub async fn pause(&mut self) {
        if self.status == PlaybackStatus::Playing {
            if let Some(tx) = &self.command_tx {
                if tx.send(MpvCommand::SetPause(true)).await.is_ok() {
                    info!("Pausing playback");
                    self.status = PlaybackStatus::Paused;
                }
            }
        }
    }

    async fn stop_child(&mut self) {
        self.command_tx = None;
        if let Some(mut child) = self.child.take() {
            if let Err(e) = child.kill().await {
                warn!("Failed to kill mpv: {e}");
            }
            let _ = child.wait().await;
        }
        if let Some(path) = self.socket_path.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn runtime_socket_path() -> PathBuf {
    let base = std::env::var("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/tmp"));
    base.join(format!("radiod-mpv-{}.sock", std::process::id()))
}

pub fn base_metadata(url: &str) -> HashMap<String, Value<'static>> {
    let mut map = HashMap::new();
    map.insert(
        "mpris:trackid".to_string(),
        Value::from(
            ObjectPath::try_from("/org/mpris/MediaPlayer2/TrackList/NoTrack").unwrap(),
        ),
    );
    map.insert("xesam:url".to_string(), Value::from(url.to_string()));
    map
}
