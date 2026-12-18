//! Per-app record of the last plugin version used for a successful backup.
//! Used to detect breaking (major) plugin upgrades and gate them on user input.

use crate::state::StateStore;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppPluginVersion {
    pub plugin: String,
    pub version: String,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PluginVersionStore {
    #[serde(default)]
    apps: BTreeMap<String, AppPluginVersion>,
}

impl PluginVersionStore {
    pub fn path(state: &StateStore) -> PathBuf {
        state.root().join("plugin_versions.json")
    }

    pub fn load(state: &StateStore) -> Self {
        fs::read_to_string(Self::path(state))
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, state: &StateStore) {
        let path = Self::path(state);
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = fs::write(path, json);
        }
    }

    pub fn get(&self, app_id: &str) -> Option<&AppPluginVersion> {
        self.apps.get(app_id)
    }

    pub fn record(&mut self, state: &StateStore, app_id: &str, plugin: &str, version: &str) {
        self.apps.insert(
            app_id.to_string(),
            AppPluginVersion {
                plugin: plugin.to_string(),
                version: version.to_string(),
                updated_at: Utc::now(),
            },
        );
        self.save(state);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_and_reloads_plugin_versions() {
        let dir = tempfile::tempdir().unwrap();
        let state = StateStore::new(dir.path().join("state"));
        let mut store = PluginVersionStore::load(&state);
        store.record(&state, "immich_server", "immich", "1.0.0");
        let reloaded = PluginVersionStore::load(&state);
        let entry = reloaded.get("immich_server").unwrap();
        assert_eq!(entry.plugin, "immich");
        assert_eq!(entry.version, "1.0.0");
    }
}
