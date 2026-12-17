//! Host-path & AppStore OS (CasaOS, Umbrel, Runtipi) scanner.

use super::{DiscoveredEntity, Discoverer, MountPoint, RuntimeKind};
use crate::error::Result;
use async_trait::async_trait;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub struct HostDiscoverer;

#[async_trait]
impl Discoverer for HostDiscoverer {
    fn name(&self) -> &'static str {
        "host"
    }

    async fn discover(&self) -> Result<Vec<DiscoveredEntity>> {
        let mut entities = Vec::new();
        let home = directories::BaseDirs::new().map(|b| b.home_dir().to_path_buf());

        // Known AppStore OSes.
        let candidates: Vec<(&str, &str, PathBuf)> = {
            let mut v = vec![("casaos", "casaos", PathBuf::from("/var/lib/casaos"))];
            if let Some(home) = &home {
                v.push(("umbrel", "umbrel", home.join("umbrel")));
                v.push(("runtipi", "runtipi", home.join("runtipi")));
            }
            v
        };
        for (appstore, name, root) in candidates {
            if !root.is_dir() {
                continue;
            }
            let mut labels = BTreeMap::new();
            labels.insert("backmystack.appstore".to_string(), appstore.to_string());
            let mounts = discover_app_dirs(&root)
                .into_iter()
                .map(|data| MountPoint {
                    source: data.clone(),
                    destination: PathBuf::from("/"),
                })
                .collect();
            entities.push(DiscoveredEntity {
                runtime: RuntimeKind::Host,
                id: format!("host-{appstore}"),
                name: name.to_string(),
                image: None,
                labels,
                mounts,
            });
        }
        Ok(entities)
    }
}

/// Find app data directories below an AppStore root (`.../AppData/<app>`, `.../apps/<app>/data`).
fn discover_app_dirs(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for rel in ["AppData", "apps", "app-data"] {
        let dir = root.join(rel);
        if !dir.is_dir() {
            continue;
        }
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if !path.is_dir() {
                    continue;
                }
                let data = path.join("data");
                if data.is_dir() {
                    out.push(data);
                } else {
                    out.push(path);
                }
            }
        }
    }
    out.sort();
    out.truncate(200);
    out
}
