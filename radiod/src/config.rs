use std::path::{Path, PathBuf};

use serde::Deserialize;

#[derive(Deserialize, Clone, Default)]
pub struct Preset {
    pub name: String,
    pub url: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct Config {
    pub preset: Vec<Preset>,
}

impl Config {
    pub fn load(path: &Path) -> Self {
        match std::fs::read_to_string(path) {
            Ok(content) => match toml::from_str(&content) {
                Ok(config) => config,
                Err(e) => {
                    tracing::warn!("Failed to parse {}: {e}", path.display());
                    Self::default()
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Self::default(),
            Err(e) => {
                tracing::warn!("Failed to read {}: {e}", path.display());
                Self::default()
            }
        }
    }
}

pub fn config_path() -> PathBuf {
    let base = std::env::var("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
            PathBuf::from(home).join(".config")
        });
    base.join("radiod/config.toml")
}
