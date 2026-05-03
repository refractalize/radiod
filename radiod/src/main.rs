mod dbus;
mod mpv_ipc;
mod player;

use std::sync::Arc;

use tokio::sync::Mutex;
use tracing::info;
use zbus::connection;

use dbus::{player_iface::PlayerIface, MediaPlayer2};
use player::PlayerState;

const BUS_NAME: &str = "org.mpris.MediaPlayer2.radiod";
const OBJECT_PATH: &str = "/org/mpris/MediaPlayer2";

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::from_default_env()
                .add_directive(tracing::Level::INFO.into()),
        )
        .init();

    let state = Arc::new(Mutex::new(PlayerState::new()));
    let (shutdown_tx, mut shutdown_rx) = tokio::sync::watch::channel(false);

    info!("Connecting to session D-Bus");
    let conn = connection::Builder::session()?
        .name(BUS_NAME)?
        .serve_at(OBJECT_PATH, MediaPlayer2 { shutdown_tx })?
        .serve_at(OBJECT_PATH, PlayerIface { state: state.clone() })?
        .build()
        .await?;

    info!("radiod running on {BUS_NAME}");

    let mut sigterm = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let mut sigint = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?;

    tokio::select! {
        _ = sigterm.recv() => info!("Received SIGTERM, shutting down"),
        _ = sigint.recv() => info!("Received SIGINT, shutting down"),
        _ = shutdown_rx.changed() => info!("Quit requested via D-Bus"),
    }

    state.lock().await.stop().await;
    drop(conn);
    Ok(())
}
