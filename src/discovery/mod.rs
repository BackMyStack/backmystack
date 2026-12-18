//! Deterministic auto-discovery: probes runtimes and host paths, then resolves them
//! against loaded plugin manifests.

pub mod docker;
pub mod host;
pub mod proxmox;

pub use docker::DockerDiscoverer;
pub use host::HostDiscoverer;
pub use proxmox::ProxmoxDiscoverer;

use crate::config::Config;
use crate::error::Result;
use crate::plugin::effective::effective_hooks;
use crate::plugin::{HookSet, PluginManifest, PluginRegistry};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeKind {
    Docker,
    Podman,
    ProxmoxLxc,
    ProxmoxVm,
    Host,
}

impl RuntimeKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            RuntimeKind::Docker => "docker",
            RuntimeKind::Podman => "podman",
            RuntimeKind::ProxmoxLxc => "proxmox_lxc",
            RuntimeKind::ProxmoxVm => "proxmox_vm",
            RuntimeKind::Host => "host",
        }
    }
}

fn slugify(raw: &str) -> String {
    let mut out = String::new();
    let mut last_dash = false;
    for c in raw.chars() {
        let lc = c.to_ascii_lowercase();
        if lc.is_ascii_alphanumeric() || lc == '_' {
            out.push(lc);
            last_dash = false;
        } else if !last_dash {
            out.push('-');
            last_dash = true;
        }
    }
    out.trim_matches('-').to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MountPoint {
    pub source: PathBuf,
    pub destination: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscoveredEntity {
    pub runtime: RuntimeKind,
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub image: Option<String>,
    #[serde(default)]
    pub labels: BTreeMap<String, String>,
    #[serde(default)]
    pub mounts: Vec<MountPoint>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UnmappedWarning {
    pub runtime: RuntimeKind,
    pub entity: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResolvedApp {
    pub app_id: String,
    pub entity: Option<DiscoveredEntity>,
    pub plugin: PluginManifest,
    pub include_paths: Vec<PathBuf>,
    pub exclude_paths: Vec<PathBuf>,
    /// Effective hooks for this app instance (plugin hooks merged with app
    /// override hooks / preset hook_options).
    #[serde(default)]
    pub hooks: HookSet,
    /// True when resolved by a fallback plugin (e.g. `docker-generic`).
    #[serde(default)]
    pub using_fallback: bool,
    /// Set when the plugin crossed a breaking (major) upgrade since this app's
    /// last successful backup and the user has not accepted it yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upgrade: Option<PluginUpgrade>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PluginUpgrade {
    pub from_version: String,
    pub to_version: String,
    pub note: String,
}

#[async_trait]
pub trait Discoverer: Send + Sync {
    fn name(&self) -> &'static str;
    async fn discover(&self) -> Result<Vec<DiscoveredEntity>>;
}

/// Run all discoverers, tolerating absent runtimes (each discoverer returns an
/// empty list when its runtime is not present on this host).
pub async fn discover_all(discoverers: &[Box<dyn Discoverer>]) -> Result<Vec<DiscoveredEntity>> {
    let mut entities = Vec::new();
    for d in discoverers {
        match d.discover().await {
            Ok(mut found) => entities.append(&mut found),
            Err(e) => return Err(e),
        }
    }
    entities.sort_by(|a, b| (a.runtime, &a.name).cmp(&(b.runtime, &b.name)));
    Ok(entities)
}

/// Deterministic plugin matcher.
///
/// Resolution order per entity:
/// 1. explicit `backmystack.plugin` label pin (or config entity pin)
/// 2. exact/prefix image matcher
/// 3. container/entity name matcher
/// 4. host-path matcher (AppStore / Proxmox / bind mounts)
///
/// Additionally, `config.apps` entries that declare a plugin without an entity
/// produce standalone apps backed purely by manual paths.
/// Slug used as an app id for auto-resolved entities.
fn entity_slug(entity: &DiscoveredEntity) -> String {
    let from_name = slugify(&entity.name);
    if !from_name.is_empty() {
        return from_name;
    }
    let from_id = slugify(&entity.id);
    if from_id.is_empty() {
        "app".to_string()
    } else {
        from_id
    }
}

/// Ensure a unique app id by appending `-2`, `-3`, ... on collision.
fn unique_app_id(base: &str, apps: &[ResolvedApp]) -> String {
    let mut candidate = base.to_string();
    let mut n = 2;
    while apps.iter().any(|a| a.app_id == candidate) {
        candidate = format!("{base}-{n}");
        n += 1;
    }
    candidate
}

pub struct PluginMatcher;

impl PluginMatcher {
    pub fn resolve(
        entities: &[DiscoveredEntity],
        plugins: &PluginRegistry,
        config: &Config,
    ) -> (Vec<ResolvedApp>, Vec<UnmappedWarning>) {
        let mut apps: Vec<ResolvedApp> = Vec::new();
        let mut warnings: Vec<UnmappedWarning> = Vec::new();
        let mut used_entities: Vec<usize> = Vec::new();
        let mut unmatched: Vec<usize> = Vec::new();

        // 1. Explicit config pins with an entity target.
        for (app_id, ov) in &config.apps {
            if ov.disabled {
                continue;
            }
            let Some(plugin_id) = &ov.plugin else { continue };
            let Some(plugin) = plugins.get(plugin_id) else { continue };
            match &ov.entity {
                Some(entity_name) => {
                    if let Some((idx, entity)) = entities.iter().enumerate().find(|(i, e)| {
                        !used_entities.contains(i)
                            && (e.name == *entity_name || e.id == *entity_name)
                    }) {
                        used_entities.push(idx);
                        apps.push(build_app(app_id, Some(entity.clone()), plugin, ov));
                    } else {
                        warnings.push(UnmappedWarning {
                            runtime: RuntimeKind::Host,
                            entity: entity_name.clone(),
                            message: format!(
                                "config app '{app_id}' pins entity '{entity_name}' which was not discovered"
                            ),
                        });
                    }
                }
                None => {
                    // Standalone manual app (host paths only).
                    apps.push(build_app(app_id, None, plugin, ov));
                }
            }
        }

        // 2. Auto-match remaining entities.
        for (idx, entity) in entities.iter().enumerate() {
            if used_entities.contains(&idx) {
                continue;
            }
            // Entities explicitly removed/disabled in config stay unmapped so
            // they show up in Discover again (and bypass fallback plugins).
            let suppressed = config.apps.values().any(|ov| {
                ov.disabled
                    && ov
                        .entity
                        .as_deref()
                        .map(|e| e == entity.name || e == entity.id)
                        .unwrap_or(false)
            });
            if suppressed {
                warnings.push(UnmappedWarning {
                    runtime: entity.runtime,
                    entity: entity.name.clone(),
                    message: "app removed (disabled in config); add it again to resume backups".into(),
                });
                continue;
            }
            if let Some(pin) = entity.labels.get("backmystack.plugin") {
                if let Some(plugin) = plugins.get(pin) {
                    let app_id = unique_app_id(&entity_slug(entity), &apps);
                    let ov = config.apps.get(&app_id).cloned().unwrap_or_default();
                    apps.push(build_app(&app_id, Some(entity.clone()), plugin, &ov));
                    continue;
                }
                warnings.push(UnmappedWarning {
                    runtime: entity.runtime,
                    entity: entity.name.clone(),
                    message: format!(
                        "label backmystack.plugin='{pin}' refers to an unknown plugin"
                    ),
                });
                continue;
            }
            if let Some(plugin) = match_entity(entity, plugins) {
                // Auto-resolved apps are always keyed by their entity name slug
                // (deduped) so instances never collide and manual config apps
                // (entity: none) are never silently bound to a container.
                let app_id = unique_app_id(&entity_slug(entity), &apps);
                let ov = config.apps.get(&app_id).cloned().unwrap_or_default();
                apps.push(build_app(&app_id, Some(entity.clone()), plugin, &ov));
            } else {
                unmatched.push(idx);
            }
        }

        // 3. Fallback plugins for still-unmatched entities that expose mounts.
        //    Deterministic: lowest plugin id wins; entities without mounts stay
        //    unmapped (nothing would be captured).
        for idx in unmatched {
            let entity = &entities[idx];
            let fallback = if entity.mounts.is_empty() {
                None
            } else {
                plugins
                    .all()
                    .into_iter()
                    .filter(|p| {
                        p.matchers.fallback
                            && p.matchers
                                .runtimes
                                .iter()
                                .any(|r| r == entity.runtime.as_str())
                    })
                    .min_by(|a, b| a.id.cmp(&b.id))
            };
            match fallback {
                Some(plugin) => {
                    let app_id = unique_app_id(&entity_slug(entity), &apps);
                    let ov = config.apps.get(&app_id).cloned().unwrap_or_default();
                    let mut app = build_app(&app_id, Some(entity.clone()), plugin, &ov);
                    app.using_fallback = true;
                    apps.push(app);
                }
                None => warnings.push(UnmappedWarning {
                    runtime: entity.runtime,
                    entity: entity.name.clone(),
                    message: if entity.mounts.is_empty() {
                        "no plugin matched this entity and it has no bind mounts to capture; pin it with label backmystack.plugin=<id> or add hooks for it".into()
                    } else {
                        "no plugin matched this entity; pin it with label backmystack.plugin=<id> or config apps.<name>.plugin".into()
                    },
                }),
            }
        }

        apps.sort_by(|a, b| a.app_id.cmp(&b.app_id));
        (apps, warnings)
    }
}

fn build_app(
    app_id: &str,
    entity: Option<DiscoveredEntity>,
    plugin: &PluginManifest,
    ov: &crate::config::AppOverride,
) -> ResolvedApp {
    let include_paths = if !ov.include_paths.is_empty() {
        // Manual include paths are supreme: used verbatim.
        ov.include_paths.clone()
    } else {
        resolve_include_paths(entity.as_ref(), plugin)
    };
    // Plugin excludes are declared in container/entity path space; map them onto
    // the matching host mount sources so they actually match staged paths.
    // Manual override excludes are host paths and stay verbatim.
    let mut exclude_paths = resolve_exclude_paths(entity.as_ref(), &plugin.exclude_paths);
    exclude_paths.extend(ov.exclude_paths.iter().cloned());
    ResolvedApp {
        app_id: app_id.to_string(),
        entity,
        plugin: plugin.clone(),
        include_paths,
        exclude_paths,
        hooks: effective_hooks(plugin, ov),
        using_fallback: false,
        upgrade: None,
    }
}

/// Map plugin exclude paths (declared relative to container destinations) onto
/// the entity's host mount sources. Paths that match no mount stay verbatim.
fn resolve_exclude_paths(entity: Option<&DiscoveredEntity>, excludes: &[PathBuf]) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    for ex in excludes {
        let mut mapped: Option<PathBuf> = None;
        if let Some(entity) = entity {
            for mount in &entity.mounts {
                if mount.destination == Path::new("/") {
                    continue;
                }
                if ex == &mount.destination || ex.starts_with(&mount.destination) {
                    let suffix = ex.strip_prefix(&mount.destination).unwrap_or(Path::new(""));
                    let host = if suffix.as_os_str().is_empty() {
                        mount.source.clone()
                    } else {
                        mount.source.join(suffix)
                    };
                    mapped = Some(host);
                    break;
                }
            }
        }
        let value = mapped.unwrap_or_else(|| ex.clone());
        if !out.contains(&value) {
            out.push(value);
        }
    }
    out
}

/// Resolve plugin include paths against the entity's mounts.
fn resolve_include_paths(entity: Option<&DiscoveredEntity>, plugin: &PluginManifest) -> Vec<PathBuf> {
    let wildcard = plugin
        .include_paths
        .iter()
        .any(|p| p.to_string_lossy() == "*");
    let mut out: Vec<PathBuf> = Vec::new();
    let mut push = |p: PathBuf| {
        if !out.contains(&p) {
            out.push(p);
        }
    };

    if let Some(entity) = entity {
        for mount in &entity.mounts {
            if wildcard {
                push(mount.source.clone());
                continue;
            }
            for inc in &plugin.include_paths {
                let dest = mount.destination.to_string_lossy();
                let inc_s = inc.to_string_lossy();
                if dest == inc_s {
                    push(mount.source.clone());
                } else if inc_s.starts_with(&format!("{dest}/")) {
                    // Include is a subpath inside the mounted destination: map to
                    // the host subpath instead of capturing the whole mount
                    // (e.g. /var/www/html/data -> <source>/data).
                    let suffix = inc.strip_prefix(&mount.destination).unwrap_or(Path::new(""));
                    if suffix.as_os_str().is_empty() {
                        push(mount.source.clone());
                    } else {
                        push(mount.source.join(suffix));
                    }
                } else if dest.starts_with(&format!("{inc_s}/")) {
                    push(mount.source.clone());
                }
            }
        }
    }
    // Literal host paths that already exist are included when nothing was resolved
    // from mounts (e.g. native packages / AppStore host entities).
    for inc in &plugin.include_paths {
        if inc.to_string_lossy() == "*" {
            continue;
        }
        if inc.is_absolute() && inc.exists() {
            push(inc.clone());
        }
    }
    out
}

fn match_entity<'a>(
    entity: &DiscoveredEntity,
    plugins: &'a PluginRegistry,
) -> Option<&'a PluginManifest> {
    // Image matcher.
    if let Some(image) = &entity.image {
        let image_no_tag = strip_tag(image);
        for plugin in plugins.all() {
            for pattern in &plugin.matchers.images {
                if image == pattern || image_no_tag == strip_tag(pattern) {
                    return Some(plugin);
                }
            }
        }
    }
    // Container / entity name matcher.
    for plugin in plugins.all() {
        if plugin
            .matchers
            .container_names
            .iter()
            .any(|n| n == &entity.name || n == &entity.id)
        {
            return Some(plugin);
        }
    }
    // Label matcher.
    for plugin in plugins.all() {
        if plugin.matchers.labels.is_empty() {
            continue;
        }
        if plugin
            .matchers
            .labels
            .iter()
            .all(|(k, v)| entity.labels.get(k) == Some(v))
        {
            return Some(plugin);
        }
    }
    // Host-path matcher.
    for plugin in plugins.all() {
        for hp in &plugin.matchers.host_paths {
            let matched = entity.mounts.iter().any(|m| path_matches(&m.source, hp))
                || entity.mounts.iter().any(|m| path_matches(hp, &m.source));
            if matched {
                return Some(plugin);
            }
        }
    }
    // AppStore flavour matcher.
    if let Some(store) = entity.labels.get("backmystack.appstore") {
        for plugin in plugins.all() {
            if plugin.matchers.appstore.as_deref() == Some(store.as_str()) {
                return Some(plugin);
            }
        }
    }
    None
}

fn strip_tag(image: &str) -> &str {
    let no_digest = image.split('@').next().unwrap_or(image);
    // Only strip a tag if the colon appears after the last slash (not a registry port).
    match no_digest.rfind(':') {
        Some(pos) if pos > no_digest.rfind('/').unwrap_or(0) => &no_digest[..pos],
        _ => no_digest,
    }
}

fn path_matches(path: &Path, prefix: &Path) -> bool {
    path == prefix || path.starts_with(prefix) || prefix.starts_with(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin::PluginRegistry;

    fn entity(name: &str, image: &str) -> DiscoveredEntity {
        DiscoveredEntity {
            runtime: RuntimeKind::Docker,
            id: format!("id-{name}"),
            name: name.into(),
            image: Some(image.into()),
            labels: BTreeMap::new(),
            mounts: vec![MountPoint {
                source: PathBuf::from("/srv/app/upload"),
                destination: PathBuf::from("/usr/src/app/upload"),
            }],
        }
    }

    #[test]
    fn matches_by_image_and_resolves_mount() {
        let reg = PluginRegistry::load(&[]).unwrap();
        let cfg = Config::default();
        let (apps, warnings) =
            PluginMatcher::resolve(&[entity("immich_server", "ghcr.io/immich-app/immich-server:release")], &reg, &cfg);
        assert!(warnings.is_empty());
        assert_eq!(apps.len(), 1);
        assert_eq!(apps[0].app_id, "immich_server");
        assert_eq!(apps[0].plugin.id, "immich");
        assert_eq!(apps[0].include_paths, vec![PathBuf::from("/srv/app/upload")]);
        // Plugin excludes are remapped from container destination to host source.
        assert_eq!(
            apps[0].exclude_paths,
            vec![
                PathBuf::from("/srv/app/upload/thumbs"),
                PathBuf::from("/srv/app/upload/encoded-video")
            ]
        );
    }

    #[test]
    fn label_pin_wins() {
        let reg = PluginRegistry::load(&[]).unwrap();
        let cfg = Config::default();
        let mut e = entity("weird", "unknown/image:1");
        e.labels.insert("backmystack.plugin".into(), "postgres".into());
        let (apps, _) = PluginMatcher::resolve(&[e], &reg, &cfg);
        assert_eq!(apps[0].app_id, "weird");
        assert_eq!(apps[0].plugin.id, "postgres");
    }

    #[test]
    fn nested_plugin_include_paths_map_to_host_subpaths() {
        let reg = PluginRegistry::load(&[]).unwrap();
        let cfg = Config::default();
        let mut e = entity("nextcloud", "nextcloud:apache");
        e.mounts = vec![MountPoint {
            source: PathBuf::from("/srv/nextcloud/html"),
            destination: PathBuf::from("/var/www/html"),
        }];
        let (apps, _) = PluginMatcher::resolve(&[e], &reg, &cfg);
        assert_eq!(apps[0].app_id, "nextcloud");
        assert_eq!(
            apps[0].include_paths,
            vec![
                PathBuf::from("/srv/nextcloud/html/data"),
                PathBuf::from("/srv/nextcloud/html/config"),
                PathBuf::from("/srv/nextcloud/html/custom_apps"),
            ]
        );
        // Excludes are remapped under the same mount.
        assert!(apps[0]
            .exclude_paths
            .iter()
            .any(|p| p.to_string_lossy().contains("cache")));
    }

    #[test]
    fn unmapped_entities_without_mounts_are_warned() {
        let reg = PluginRegistry::load(&[]).unwrap();
        let cfg = Config::default();
        let mut e = entity("x", "unknown/image:1");
        e.mounts.clear();
        let (apps, warnings) = PluginMatcher::resolve(&[e], &reg, &cfg);
        assert!(apps.is_empty());
        assert_eq!(warnings.len(), 1);
    }

    #[test]
    fn fallback_plugin_resolves_unknown_container_with_mounts() {
        let reg = PluginRegistry::load(&[]).unwrap();
        let cfg = Config::default();
        let (apps, warnings) =
            PluginMatcher::resolve(&[entity("my-service", "unknown/image:1")], &reg, &cfg);
        assert!(warnings.is_empty());
        assert_eq!(apps.len(), 1);
        assert_eq!(apps[0].app_id, "my-service");
        assert_eq!(apps[0].plugin.id, "docker-generic");
        assert!(apps[0].using_fallback);
        assert_eq!(apps[0].include_paths, vec![PathBuf::from("/srv/app/upload")]);
    }

    #[test]
    fn disabled_entity_is_suppressed_and_goes_back_to_discovery() {
        let reg = PluginRegistry::load(&[]).unwrap();
        let mut cfg = Config::default();
        cfg.apps.insert(
            "immich".into(),
            crate::config::AppOverride {
                plugin: Some("immich".into()),
                entity: Some("immich_server".into()),
                include_paths: Vec::new(),
                exclude_paths: Vec::new(),
                disabled: true,
                hooks: None,
                hook_options: Default::default(),
                plugin_version: None,
            },
        );
        let (apps, warnings) =
            PluginMatcher::resolve(&[entity("immich_server", "ghcr.io/immich-app/immich-server:release")], &reg, &cfg);
        assert!(apps.is_empty(), "disabled entity must not resolve: {:?}", apps);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].message.contains("disabled in config"));
    }

    #[test]
    fn multiple_instances_get_entity_derived_unique_app_ids() {
        let reg = PluginRegistry::load(&[]).unwrap();
        let cfg = Config::default();
        let (apps, _) = PluginMatcher::resolve(
            &[
                entity("postgres-main", "postgres:16"),
                entity("postgres-main", "postgres:15"),
            ],
            &reg,
            &cfg,
        );
        assert_eq!(apps.len(), 2);
        assert_eq!(apps[0].app_id, "postgres-main");
        assert_eq!(apps[1].app_id, "postgres-main-2");
        assert!(apps.iter().all(|a| a.plugin.id == "postgres"));
    }

    #[test]
    fn specific_plugin_wins_over_fallback() {
        let reg = PluginRegistry::load(&[]).unwrap();
        let cfg = Config::default();
        let (apps, _) =
            PluginMatcher::resolve(&[entity("immich_server", "ghcr.io/immich-app/immich-server:release")], &reg, &cfg);
        assert_eq!(apps[0].plugin.id, "immich");
        assert!(!apps[0].using_fallback);
    }

    #[test]
    fn explicit_config_pin_override_is_supreme() {
        let reg = PluginRegistry::load(&[]).unwrap();
        let mut cfg = Config::default();
        cfg.apps.insert(
            "pg-prod".into(),
            crate::config::AppOverride {
                plugin: Some("postgres".into()),
                entity: Some("postgres".into()),
                include_paths: vec![PathBuf::from("/custom/pg")],
                exclude_paths: vec![PathBuf::from("/custom/pg/junk")],
                disabled: false,
                hooks: None,
                hook_options: Default::default(),
                plugin_version: None,
            },
        );
        let (apps, _) =
            PluginMatcher::resolve(&[entity("postgres", "postgres:16")], &reg, &cfg);
        assert_eq!(apps.len(), 1);
        assert_eq!(apps[0].app_id, "pg-prod");
        assert_eq!(apps[0].include_paths, vec![PathBuf::from("/custom/pg")]);
        assert!(apps[0].exclude_paths.contains(&PathBuf::from("/custom/pg/junk")));
    }

    #[test]
    fn manual_config_app_is_not_bound_to_container() {
        let reg = PluginRegistry::load(&[]).unwrap();
        let mut cfg = Config::default();
        cfg.apps.insert(
            "postgres".into(),
            crate::config::AppOverride {
                plugin: Some("postgres".into()),
                entity: None,
                include_paths: vec![PathBuf::from("/custom/pg")],
                exclude_paths: Vec::new(),
                disabled: false,
                hooks: None,
                hook_options: Default::default(),
                plugin_version: None,
            },
        );
        let (apps, _) =
            PluginMatcher::resolve(&[entity("postgres", "postgres:16")], &reg, &cfg);
        assert_eq!(apps.len(), 2);
        let manual = apps.iter().find(|a| a.app_id == "postgres").unwrap();
        assert!(manual.entity.is_none());
        let discovered = apps.iter().find(|a| a.app_id == "postgres-2").unwrap();
        assert!(discovered.entity.is_some());
        assert_eq!(discovered.plugin.id, "postgres");
    }

    #[test]
    fn strips_tags_but_not_ports() {
        assert_eq!(strip_tag("postgres:16"), "postgres");
        assert_eq!(strip_tag("registry:5000/app:1"), "registry:5000/app");
        assert_eq!(strip_tag("registry:5000/app"), "registry:5000/app");
    }
}
