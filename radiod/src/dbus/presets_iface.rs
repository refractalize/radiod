use std::sync::Arc;

use tokio::sync::{Mutex, RwLock};
use zbus::interface;
use zbus::object_server::SignalEmitter;

use crate::config::Preset;
use crate::dbus::player_iface::play_preset_url;
use crate::player::PlayerState;

const OBJECT_PATH: &str = "/org/mpris/MediaPlayer2";

pub struct PresetsIface {
    pub state: Arc<Mutex<PlayerState>>,
    pub presets: Arc<RwLock<Vec<Preset>>>,
}

#[interface(name = "org.mpris.MediaPlayer2.radiod")]
impl PresetsIface {
    async fn play_preset(
        &self,
        name: String,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> zbus::fdo::Result<()> {
        let url = {
            let presets = self.presets.read().await;
            presets.iter().find(|p| p.name == name).map(|p| p.url.clone())
        };
        let Some(url) = url else {
            return Err(zbus::fdo::Error::InvalidArgs(format!("Preset not found: {name}")));
        };
        play_preset_url(name, url, self.state.clone(), emitter.connection()).await;
        Ok(())
    }

    #[zbus(property)]
    async fn presets(&self) -> Vec<(String, String)> {
        self.presets
            .read()
            .await
            .iter()
            .map(|p| (p.name.clone(), p.url.clone()))
            .collect()
    }

    #[zbus(property)]
    async fn current_preset(&self) -> String {
        self.state
            .lock()
            .await
            .current_preset
            .clone()
            .unwrap_or_default()
    }
}

pub async fn emit_presets_changed(conn: &zbus::Connection) {
    if let Ok(iface_ref) = conn
        .object_server()
        .interface::<_, PresetsIface>(OBJECT_PATH)
        .await
    {
        let emitter = iface_ref.signal_emitter();
        let _ = iface_ref.get().await.presets_changed(&emitter).await;
    }
}

pub async fn emit_current_preset_changed(conn: &zbus::Connection) {
    if let Ok(iface_ref) = conn
        .object_server()
        .interface::<_, PresetsIface>(OBJECT_PATH)
        .await
    {
        let emitter = iface_ref.signal_emitter();
        let _ = iface_ref.get().await.current_preset_changed(&emitter).await;
    }
}
