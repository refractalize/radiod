mod config;
mod dbus;
mod mpv_ipc;
mod player;

use std::path::PathBuf;
use std::sync::Arc;

use clap::Parser;
use tokio::sync::{Mutex, RwLock};
use tracing::info;
use zbus::connection;

use config::Config;
use dbus::{
    player_iface::PlayerIface,
    presets_iface::{self, PresetsIface},
    MediaPlayer2,
};
use player::PlayerState;

const BUS_NAME: &str = "org.mpris.MediaPlayer2.radiod";
const OBJECT_PATH: &str = "/org/mpris/MediaPlayer2";

#[derive(Parser)]
#[command(name = "radiod", about = "Internet radio daemon")]
struct Args {
    /// Path to config file (default: $XDG_CONFIG_HOME/radiod/config.toml)
    #[arg(short, long)]
    config: Option<PathBuf>,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::from_default_env()
                .add_directive(tracing::Level::INFO.into()),
        )
        .init();

    let args = Args::parse();
    let config_path = args.config.unwrap_or_else(config::config_path);
    let config = Config::load(&config_path);
    let presets = Arc::new(RwLock::new(config.preset));
    let state = Arc::new(Mutex::new(PlayerState::new()));
    let (shutdown_tx, mut shutdown_rx) = tokio::sync::watch::channel(false);

    info!("Connecting to session D-Bus");
    let conn = connection::Builder::session()?
        .name(BUS_NAME)?
        .serve_at(OBJECT_PATH, MediaPlayer2 { shutdown_tx })?
        .serve_at(OBJECT_PATH, PlayerIface { state: state.clone(), presets: presets.clone() })?
        .serve_at(OBJECT_PATH, PresetsIface { state: state.clone(), presets: presets.clone() })?
        .build()
        .await?;

    info!("radiod running on {BUS_NAME}");

    let mut sigterm = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let mut sigint = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?;
    let mut sighup = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::hangup())?;

    loop {
        tokio::select! {
            _ = sigterm.recv() => { info!("Received SIGTERM, shutting down"); break; }
            _ = sigint.recv() => { info!("Received SIGINT, shutting down"); break; }
            _ = shutdown_rx.changed() => { info!("Quit requested via D-Bus"); break; }
            _ = sighup.recv() => {
                info!("Received SIGHUP, reloading config");
                let new_presets = Config::load(&config_path).preset;
                let preset_cleared = {
                    let mut s = state.lock().await;
                    if let Some(ref name) = s.current_preset.clone() {
                        if !new_presets.iter().any(|p| &p.name == name) {
                            s.current_preset = None;
                            true
                        } else {
                            false
                        }
                    } else {
                        false
                    }
                };
                *presets.write().await = new_presets;
                presets_iface::emit_presets_changed(&conn).await;
                if preset_cleared {
                    presets_iface::emit_current_preset_changed(&conn).await;
                }
            }
        }
    }

    state.lock().await.stop().await;
    drop(conn);
    Ok(())
}
