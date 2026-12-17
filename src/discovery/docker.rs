//! Docker / Podman socket scanner (bollard).

use super::{DiscoveredEntity, Discoverer, MountPoint, RuntimeKind};
use crate::error::{BmsError, Result};
use async_trait::async_trait;
use bollard::query_parameters::ListContainersOptionsBuilder;
use bollard::Docker;
use std::collections::BTreeMap;
use std::path::PathBuf;

pub struct DockerDiscoverer {
    socket: Option<PathBuf>,
    runtime: RuntimeKind,
    name: &'static str,
}

impl DockerDiscoverer {
    pub fn new(socket: Option<PathBuf>, runtime: RuntimeKind, name: &'static str) -> Self {
        Self { socket, runtime, name }
    }

    pub fn docker(socket_override: Option<PathBuf>) -> Self {
        Self::new(socket_override, RuntimeKind::Docker, "docker")
    }

    pub fn podman() -> Self {
        Self::new(Some(PathBuf::from("/run/podman/podman.sock")), RuntimeKind::Podman, "podman")
    }
}

#[async_trait]
impl Discoverer for DockerDiscoverer {
    fn name(&self) -> &'static str {
        self.name
    }

    async fn discover(&self) -> Result<Vec<DiscoveredEntity>> {
        let Some(socket) = &self.socket else {
            return Ok(Vec::new());
        };
        if !socket.exists() {
            // Runtime not present on this host: not an error.
            return Ok(Vec::new());
        }
        let socket_str = socket.to_string_lossy().to_string();
        let docker = Docker::connect_with_socket(
            &socket_str,
            120,
            bollard::API_DEFAULT_VERSION,
        )
        .map_err(|e| BmsError::Discovery(format!("connect {} socket: {e}", self.name)))?;

        let opts = ListContainersOptionsBuilder::new().all(false).build();
        let containers = docker
            .list_containers(Some(opts))
            .await
            .map_err(|e| BmsError::Discovery(format!("list containers via {}: {e}", self.name)))?;

        let mut entities = Vec::new();
        for c in containers {
            let id = c.id.unwrap_or_default();
            let name = c
                .names
                .unwrap_or_default()
                .into_iter()
                .next()
                .map(|n| n.trim_start_matches('/').to_string())
                .unwrap_or_else(|| id.chars().take(12).collect());
            let labels: BTreeMap<String, String> = c.labels.unwrap_or_default().into_iter().collect();
            let mounts = c
                .mounts
                .unwrap_or_default()
                .into_iter()
                .filter_map(|m| {
                    let src = m.source?;
                    let dst = m.destination?;
                    if src.is_empty() || dst.is_empty() {
                        return None;
                    }
                    Some(MountPoint {
                        source: PathBuf::from(src),
                        destination: PathBuf::from(dst),
                    })
                })
                .collect();
            entities.push(DiscoveredEntity {
                runtime: self.runtime,
                id,
                name,
                image: c.image,
                labels,
                mounts,
            });
        }
        Ok(entities)
    }
}
