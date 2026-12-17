//! Proxmox LXC / VM scanner (`pct list`, `qm list`).

use super::{DiscoveredEntity, Discoverer, MountPoint, RuntimeKind};
use crate::error::Result;
use async_trait::async_trait;
use std::collections::BTreeMap;
use std::path::PathBuf;

pub struct ProxmoxDiscoverer;

#[async_trait]
impl Discoverer for ProxmoxDiscoverer {
    fn name(&self) -> &'static str {
        "proxmox"
    }

    async fn discover(&self) -> Result<Vec<DiscoveredEntity>> {
        let mut entities = Vec::new();
        if let Some(out) = run_if_present("pct", &["list"]).await {
            for line in out.lines().skip(1) {
                if let Some(entity) = parse_list_line(line, RuntimeKind::ProxmoxLxc) {
                    entities.push(entity);
                }
            }
            // Enrich with bind mounts discovered from `pct config <vmid>`.
            for entity in &mut entities {
                if let Some(cfg) = run_if_present("pct", &["config", &entity.id]).await {
                    entity.mounts = parse_pct_mounts(&cfg);
                }
            }
        }
        if let Some(out) = run_if_present("qm", &["list"]).await {
            for line in out.lines().skip(1) {
                if let Some(entity) = parse_list_line(line, RuntimeKind::ProxmoxVm) {
                    entities.push(entity);
                }
            }
        }
        Ok(entities)
    }
}

async fn run_if_present(bin: &str, args: &[&str]) -> Option<String> {
    let output = tokio::process::Command::new(bin).args(args).output().await.ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).to_string())
}

fn parse_list_line(line: &str, runtime: RuntimeKind) -> Option<DiscoveredEntity> {
    let mut parts = line.split_whitespace();
    let vmid = parts.next()?;
    if !vmid.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let name = parts.next()?.to_string();
    Some(DiscoveredEntity {
        runtime,
        id: vmid.to_string(),
        name,
        image: None,
        labels: BTreeMap::new(),
        mounts: Vec::new(),
    })
}

/// Parse `rootfs:` / `mpN:` bind-mount source paths from `pct config`.
fn parse_pct_mounts(config: &str) -> Vec<MountPoint> {
    let mut mounts = Vec::new();
    for line in config.lines() {
        let line = line.trim();
        let Some((key, value)) = line.split_once(':') else { continue };
        if !(key == "rootfs" || key.starts_with("mp")) {
            continue;
        }
        let value = value.trim();
        let mut segments = value.split(',');
        let source = segments.next().unwrap_or("");
        let mut destination = None;
        for seg in segments {
            if let Some(mp) = seg.trim().strip_prefix("mp=") {
                destination = Some(PathBuf::from(mp));
            }
        }
        if !source.starts_with('/') {
            // storage-backed volumes cannot be mapped without storage config.
            continue;
        }
        let dst = destination.unwrap_or_else(|| {
            if key == "rootfs" {
                PathBuf::from("/")
            } else {
                PathBuf::from(format!("/{}", key.trim_start_matches("mp")))
            }
        });
        mounts.push(MountPoint { source: PathBuf::from(source), destination: dst });
    }
    mounts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_pct_config_bind_mounts() {
        let cfg = "rootfs: local-lvm:vm-100-disk-0,size=8G\nmp0: /srv/data,mp=/data\n";
        let mounts = parse_pct_mounts(cfg);
        assert_eq!(mounts.len(), 1);
        assert_eq!(mounts[0].source, PathBuf::from("/srv/data"));
        assert_eq!(mounts[0].destination, PathBuf::from("/data"));
    }

    #[test]
    fn parses_pct_list_line() {
        let e = parse_list_line("100   immich   running", RuntimeKind::ProxmoxLxc).unwrap();
        assert_eq!(e.id, "100");
        assert_eq!(e.name, "immich");
    }
}
