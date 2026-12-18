//! Configuration bundle: `config.yaml` plus user plugin manifests stored inside
//! every backup snapshot under `bms-config/`, and restored onto this host.

use crate::config::{config_dir, Config};
use crate::error::{BmsError, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;

pub const BUNDLE_DIR: &str = "bms-config";
pub const CONFIG_FILE: &str = "config.yaml";
pub const PLUGINS_DIR: &str = "plugins";

/// Metadata stored in the snapshot manifest about the bundled configuration.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct ConfigBundleInfo {
    pub config_yaml: bool,
    #[serde(default)]
    pub plugins: Vec<String>,
}

pub struct RestoredBundle {
    pub config_yaml: bool,
    pub plugins: Vec<String>,
}

/// Write the current configuration bundle into `stage_root/bms-config`.
///
/// Includes `config.yaml` (from disk when present, otherwise the effective
/// in-memory config) and every manifest under `~/.config/backmystack/plugins/`.
pub fn write_bundle(stage_root: &Path, config: &Config) -> Result<ConfigBundleInfo> {
    let dest = stage_root.join(BUNDLE_DIR);
    let dest_plugins = dest.join(PLUGINS_DIR);
    std::fs::create_dir_all(&dest_plugins)?;

    let config_path = Config::path();
    let yaml = if config_path.exists() {
        std::fs::read_to_string(&config_path)?
    } else {
        config.to_yaml()?
    };
    std::fs::write(dest.join(CONFIG_FILE), yaml)?;

    let mut included = Vec::new();
    let src_plugins = config_dir().join(PLUGINS_DIR);
    if src_plugins.is_dir() {
        let mut entries: Vec<_> = std::fs::read_dir(&src_plugins)?
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .collect();
        entries.sort();
        for entry in entries {
            let name = entry
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            if entry.is_dir() {
                let manifest = entry.join("plugin.yaml");
                if manifest.is_file() {
                    let target_dir = dest_plugins.join(&name);
                    std::fs::create_dir_all(&target_dir)?;
                    std::fs::copy(&manifest, target_dir.join("plugin.yaml"))?;
                    included.push(name);
                }
            } else if entry.extension().and_then(|e| e.to_str()) == Some("yaml") {
                std::fs::copy(&entry, dest_plugins.join(&name))?;
                included.push(name);
            }
        }
    }
    Ok(ConfigBundleInfo {
        config_yaml: true,
        plugins: included,
    })
}

/// Whether the host currently has user configuration (config file or user plugins).
pub fn existing_user_config() -> bool {
    if Config::path().exists() {
        return true;
    }
    let plugins = config_dir().join(PLUGINS_DIR);
    plugins
        .is_dir()
        .then(|| {
            std::fs::read_dir(&plugins)
                .map(|mut it| it.next().is_some())
                .unwrap_or(false)
        })
        .unwrap_or(false)
}

/// Restore `bms-config` from a materialized snapshot root onto this host.
///
/// Validates the bundled config first, then overwrites `config.yaml` and
/// mirrors the bundled user plugins directory.
pub fn restore_bundle(snapshot_root: &Path) -> Result<(Config, RestoredBundle)> {
    let src = snapshot_root.join(BUNDLE_DIR);
    let src_config = src.join(CONFIG_FILE);
    if !src_config.is_file() {
        return Err(BmsError::Config(format!(
            "snapshot does not contain a configuration bundle ({})",
            src_config.display()
        )));
    }
    let raw = std::fs::read_to_string(&src_config)?;
    let parsed = Config::from_yaml(&raw)?;

    let config_path = Config::path();
    if let Some(parent) = config_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&config_path, &raw)?;

    // Mirror user plugins from the bundle.
    let dest_plugins = config_dir().join(PLUGINS_DIR);
    if dest_plugins.exists() {
        std::fs::remove_dir_all(&dest_plugins)?;
    }
    let mut restored_plugins = Vec::new();
    let src_plugins = src.join(PLUGINS_DIR);
    if src_plugins.is_dir() {
        std::fs::create_dir_all(&dest_plugins)?;
        let mut entries: Vec<_> = std::fs::read_dir(&src_plugins)?
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .collect();
        entries.sort();
        for entry in entries {
            let name = entry
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            if entry.is_dir() {
                let manifest = entry.join("plugin.yaml");
                if manifest.is_file() {
                    let target_dir = dest_plugins.join(&name);
                    std::fs::create_dir_all(&target_dir)?;
                    std::fs::copy(&manifest, target_dir.join("plugin.yaml"))?;
                    restored_plugins.push(name);
                }
            } else if entry.extension().and_then(|e| e.to_str()) == Some("yaml") {
                std::fs::copy(&entry, dest_plugins.join(&name))?;
                restored_plugins.push(name);
            }
        }
    }
    Ok((
        parsed,
        RestoredBundle {
            config_yaml: true,
            plugins: restored_plugins,
        },
    ))
}

/// Whether a materialized snapshot root contains the config bundle.
pub fn has_bundle(snapshot_root: &Path) -> bool {
    snapshot_root.join(BUNDLE_DIR).join(CONFIG_FILE).is_file()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundle_requires_config_file() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!has_bundle(dir.path()));
        assert!(restore_bundle(dir.path()).is_err());
    }
}
