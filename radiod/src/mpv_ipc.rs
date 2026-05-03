use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

use serde::Deserialize;
use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::mpsc;
use zbus::zvariant::Value;

use crate::player::base_metadata;

pub enum MpvEvent {
    MetadataChanged(HashMap<String, Value<'static>>),
    EndFile,
}

pub enum MpvCommand {
    SetPause(bool),
}

pub struct MpvIpc {
    stream: UnixStream,
}

impl MpvIpc {
    pub async fn connect(
        socket_path: &Path,
        max_attempts: u32,
        retry_delay: Duration,
    ) -> Result<Self, String> {
        let mut last_err = String::new();
        for attempt in 0..max_attempts {
            match UnixStream::connect(socket_path).await {
                Ok(stream) => return Ok(Self { stream }),
                Err(e) => {
                    last_err = e.to_string();
                    tracing::debug!(
                        "mpv IPC not ready (attempt {}/{}): {e}",
                        attempt + 1,
                        max_attempts
                    );
                    tokio::time::sleep(retry_delay).await;
                }
            }
        }
        Err(format!(
            "Failed to connect to mpv IPC socket after {max_attempts} attempts: {last_err}"
        ))
    }

    pub fn spawn_event_loop(
        self,
        url: String,
        cmd_rx: mpsc::Receiver<MpvCommand>,
    ) -> mpsc::Receiver<MpvEvent> {
        let (tx, rx) = mpsc::channel(16);
        tokio::spawn(async move {
            if let Err(e) = run_event_loop(self.stream, url, cmd_rx, tx).await {
                tracing::warn!("mpv IPC event loop error: {e}");
            }
        });
        rx
    }
}

async fn run_event_loop(
    stream: UnixStream,
    url: String,
    mut cmd_rx: mpsc::Receiver<MpvCommand>,
    tx: mpsc::Sender<MpvEvent>,
) -> Result<(), Box<dyn std::error::Error>> {
    let (reader, mut writer) = tokio::io::split(stream);
    let mut lines = BufReader::new(reader).lines();

    let observe_cmd = json!({"command": ["observe_property", 1, "metadata"]});
    let mut cmd_bytes = serde_json::to_vec(&observe_cmd)?;
    cmd_bytes.push(b'\n');
    writer.write_all(&cmd_bytes).await?;

    loop {
        tokio::select! {
            result = lines.next_line() => {
                match result? {
                    None => break, // EOF — socket closed
                    Some(line) => {
                        let msg: MpvMessage = match serde_json::from_str(&line) {
                            Ok(m) => m,
                            Err(e) => {
                                tracing::debug!("Failed to parse mpv IPC message: {e}");
                                continue;
                            }
                        };
                        match msg.event.as_deref() {
                            Some("property-change") => {
                                if msg.name.as_deref() == Some("metadata") {
                                    if let Some(data) = msg.data {
                                        let meta = map_metadata(&data, &url);
                                        if tx.send(MpvEvent::MetadataChanged(meta)).await.is_err() {
                                            break;
                                        }
                                    }
                                }
                            }
                            Some("end-file") => {
                                let _ = tx.send(MpvEvent::EndFile).await;
                                break;
                            }
                            _ => {}
                        }
                    }
                }
            }
            cmd = cmd_rx.recv() => {
                let Some(cmd) = cmd else { break };
                let msg = match cmd {
                    MpvCommand::SetPause(paused) => {
                        json!({"command": ["set_property", "pause", paused]})
                    }
                };
                let mut bytes = serde_json::to_vec(&msg)?;
                bytes.push(b'\n');
                writer.write_all(&bytes).await?;
            }
        }
    }
    Ok(())
}

#[derive(Deserialize)]
struct MpvMessage {
    event: Option<String>,
    name: Option<String>,
    data: Option<serde_json::Value>,
}

fn map_metadata(data: &serde_json::Value, url: &str) -> HashMap<String, Value<'static>> {
    let mut meta = base_metadata(url);
    let Some(obj) = data.as_object() else {
        return meta;
    };

    let tags: HashMap<String, &str> = obj
        .iter()
        .filter_map(|(k, v)| v.as_str().map(|s| (k.to_lowercase(), s)))
        .collect();

    if let Some(icy_title) = tags.get("icy-title") {
        if let Some((artist, title)) = icy_title.split_once(" - ") {
            meta.insert("xesam:title".to_string(), Value::from(title.trim().to_string()));
            meta.insert(
                "xesam:artist".to_string(),
                Value::from(vec![artist.trim().to_string()]),
            );
        } else {
            meta.insert("xesam:title".to_string(), Value::from(icy_title.to_string()));
        }
    }

    if let Some(station) = tags.get("icy-name") {
        meta.insert(
            "xesam:albumArtist".to_string(),
            Value::from(vec![station.to_string()]),
        );
    }

    if let Some(genre) = tags.get("icy-genre") {
        let genres: Vec<String> = genre.split(',').map(|s| s.trim().to_string()).collect();
        meta.insert("xesam:genre".to_string(), Value::from(genres));
    }

    meta
}
