//! Configuration loading (`~/.config/backmystack/config.yaml`).

use crate::error::{BmsError, Result};
use crate::plugin::{presets, HookSet, PresetKind};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Root configuration file (config.yaml).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Stable identifier for this host inside the normalized target layout.
    pub host_id: Option<String>,
    /// Named targets (backup destinations).
    pub targets: BTreeMap<String, TargetConfig>,
    /// Target used when `--target` is omitted.
    pub default_target: Option<String>,
    /// Per-app manual overrides. Always applied last (supreme).
    pub apps: BTreeMap<String, AppOverride>,
    /// Additional directories searched for user plugin manifests.
    pub plugin_dirs: Vec<PathBuf>,
    /// Docker-compatible socket path (override for Podman or remote sockets).
    pub docker_socket: Option<PathBuf>,
    /// Extra environment passed into all hooks.
    pub env: BTreeMap<String, String>,
    /// In-app schedules executed by `bms serve`.
    #[serde(default)]
    pub schedules: BTreeMap<String, ScheduleConfig>,
    /// Global retention defaults applied to targets without their own policy.
    #[serde(default)]
    pub default_retention: RetentionConfig,
}

/// One schedule entry executed by `bms serve` (in-app scheduler).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ScheduleConfig {
    /// Cron expression: 5-field (min hour dom month dow) or 6-field with leading
    /// seconds. Evaluated in local time.
    pub cron: String,
    /// Apps to back up (empty = all resolved apps).
    pub apps: Vec<String>,
    /// Target name (defaults to default_target).
    pub target: Option<String>,
    /// Run as a dry-run.
    pub dry_run: bool,
    /// Whether the schedule is active.
    pub enabled: bool,
    /// If an occurrence was missed (daemon not running), fire once on startup
    /// instead of skipping it.
    pub catch_up: bool,
}

impl Default for ScheduleConfig {
    fn default() -> Self {
        Self {
            cron: "0 2 * * *".into(),
            apps: Vec::new(),
            target: None,
            dry_run: false,
            enabled: true,
            catch_up: true,
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            host_id: None,
            targets: BTreeMap::new(),
            default_target: None,
            apps: BTreeMap::new(),
            plugin_dirs: Vec::new(),
            docker_socket: None,
            env: BTreeMap::new(),
            schedules: BTreeMap::new(),
            default_retention: RetentionConfig::default(),
        }
    }
}

/// A backup destination.
///
/// `kind` selects the `SyncBackend` implementation (modular extension point for
/// future backends). It defaults to `restic`, which is the only kind exposed in
/// the web UI; `rclone`/`rsync` remain accepted for legacy targets and plain-file
/// backends.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TargetConfig {
    #[serde(default = "default_target_kind")]
    pub kind: String,
    /// Local repo path or restic repo URI (`rclone:remote:path`).
    pub path: String,
    /// Backend specific options: `password_env` (default `RESTIC_PASSWORD`),
    /// `password_file`, `password` (discouraged), `cache_dir`, `compression`
    /// (`auto`/`off`/`max`).
    #[serde(default)]
    pub options: BTreeMap<String, String>,
    /// Extra environment for backend subprocesses, e.g. cloud credentials
    /// (`AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY`, `B2_ACCOUNT_ID`, ...).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    /// Optional retention policy applied after a successful restic push.
    /// When empty, the global `default_retention` is used.
    #[serde(default)]
    pub retention: RetentionConfig,
}

fn default_target_kind() -> String {
    "restic".to_string()
}

impl Default for TargetConfig {
    fn default() -> Self {
        Self {
            kind: default_target_kind(),
            path: String::new(),
            options: BTreeMap::new(),
            env: BTreeMap::new(),
            retention: RetentionConfig::default(),
        }
    }
}

/// restic `forget` retention policy (per host), executed after a successful push.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct RetentionConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep_last: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep_daily: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep_weekly: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep_monthly: Option<u32>,
    /// Pass `--prune` to `restic forget`.
    #[serde(default = "default_true")]
    pub prune: bool,
}

fn default_true() -> bool {
    true
}

impl Default for RetentionConfig {
    fn default() -> Self {
        Self {
            keep_last: None,
            keep_daily: None,
            keep_weekly: None,
            keep_monthly: None,
            prune: true,
        }
    }
}

impl RetentionConfig {
    pub fn is_configured(&self) -> bool {
        self.keep_last.is_some()
            || self.keep_daily.is_some()
            || self.keep_weekly.is_some()
            || self.keep_monthly.is_some()
    }
}

/// Manual per-app override; overrides plugin/discovery values.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AppOverride {
    /// Pin a plugin id.
    pub plugin: Option<String>,
    /// Entity (container/LXC/host) name or id to pin to.
    pub entity: Option<String>,
    /// Manual include paths; when non-empty these are used verbatim.
    pub include_paths: Vec<PathBuf>,
    /// Manual exclude paths, appended to plugin excludes.
    pub exclude_paths: Vec<PathBuf>,
    /// Suppresses this app/entity: a disabled entity stays unmapped and shows
    /// up in Discover again so it can be re-added.
    #[serde(default)]
    pub disabled: bool,
    /// Full per-app hook override; when set it replaces the plugin's hook set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hooks: Option<HookSet>,
    /// Per-app preset option overrides keyed by preset name (`pg_dump`,
    /// `mysqldump`, `vzdump`). Merged over the plugin preset options.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub hook_options: BTreeMap<String, BTreeMap<String, String>>,
    /// Accepted plugin version (set when the user confirms a breaking major
    /// plugin upgrade for this app).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_version: Option<String>,
}

impl Config {
    pub fn path() -> PathBuf {
        config_dir().join("config.yaml")
    }

    /// Load configuration from the default (or env-overridden) location.
    pub fn load() -> Result<Self> {
        Self::load_from(&Self::path())
    }

    pub fn load_from(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let raw = std::fs::read_to_string(path)?;
        Self::from_yaml(&raw)
    }

    pub fn from_yaml(raw: &str) -> Result<Self> {
        let cfg: Config = serde_yml::from_str(raw)
            .map_err(|e| BmsError::Config(format!("failed to parse config: {e}")))?;
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn to_yaml(&self) -> Result<String> {
        serde_yml::to_string(self).map_err(|e| BmsError::Config(format!("serialize failed: {e}")))
    }

    pub fn validate(&self) -> Result<()> {
        for (name, target) in &self.targets {
            if !matches!(target.kind.as_str(), "restic" | "rclone" | "rsync") {
                return Err(BmsError::Config(format!(
                    "target '{name}' has unknown backend kind '{}' (expected restic; legacy rclone/rsync also accepted)",
                    target.kind
                )));
            }
            if target.path.trim().is_empty() {
                return Err(BmsError::Config(format!("target '{name}' has empty path")));
            }
        }
        if let Some(def) = &self.default_target {
            if !self.targets.contains_key(def) {
                return Err(BmsError::Config(format!(
                    "default_target '{def}' is not defined in targets"
                )));
            }
        }
        for (name, ov) in &self.apps {
            for (preset_name, opts) in &ov.hook_options {
                let kind = match preset_name.as_str() {
                    "pg_dump" => PresetKind::PgDump,
                    "mysqldump" => PresetKind::MysqlDump,
                    "vzdump" => PresetKind::Vzdump,
                    other => {
                        return Err(BmsError::Config(format!(
                            "app '{name}' hook_options: unknown preset '{other}' (expected pg_dump, mysqldump or vzdump)"
                        )))
                    }
                };
                presets::validate_preset(kind, opts).map_err(|e| {
                    BmsError::Config(format!("app '{name}' hook_options.{preset_name}: {e}"))
                })?;
            }
        }
        for (name, sched) in &self.schedules {
            if sched.cron.trim().is_empty() {
                return Err(BmsError::Config(format!(
                    "schedule '{name}' has an empty cron expression"
                )));
            }
            crate::scheduler::parse_cron(&sched.cron)
                .map_err(|e| BmsError::Config(format!("schedule '{name}': {e}")))?;
            if let Some(t) = &sched.target {
                if !self.targets.contains_key(t) {
                    return Err(BmsError::Config(format!(
                        "schedule '{name}' references unknown target '{t}'"
                    )));
                }
            }
        }
        Ok(())
    }

    /// Resolve the target to use (explicit name, else default, else the only target).
    pub fn resolve_target(&self, name: Option<&str>) -> Result<(String, TargetConfig)> {
        if let Some(n) = name {
            return self
                .targets
                .get(n)
                .cloned()
                .map(|t| (n.to_string(), t))
                .ok_or_else(|| BmsError::Config(format!("unknown target '{n}'")));
        }
        if let Some(def) = &self.default_target {
            if let Some(t) = self.targets.get(def) {
                return Ok((def.clone(), t.clone()));
            }
        }
        if self.targets.len() == 1 {
            let (k, v) = self.targets.iter().next().unwrap();
            return Ok((k.clone(), v.clone()));
        }
        Err(BmsError::Config(
            "no target configured: add targets to ~/.config/backmystack/config.yaml or pass --target"
                .into(),
        ))
    }

    /// Host id: configured value, else system hostname, else "localhost".
    pub fn host_id(&self) -> String {
        if let Some(h) = &self.host_id {
            if !h.trim().is_empty() {
                return sanitize_host_id(h);
            }
        }
        std::env::var("HOSTNAME")
            .ok()
            .filter(|h| !h.trim().is_empty())
            .or_else(|| {
                std::fs::read_to_string("/etc/hostname")
                    .ok()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
            })
            .map(|h| sanitize_host_id(&h))
            .unwrap_or_else(|| "localhost".into())
    }
}

fn sanitize_host_id(raw: &str) -> String {
    raw.chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' { c } else { '-' })
        .collect()
}

/// Config directory: `$BACKMYSTACK_CONFIG_DIR` else `~/.config/backmystack`.
pub fn config_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("BACKMYSTACK_CONFIG_DIR") {
        if !dir.trim().is_empty() {
            return PathBuf::from(dir);
        }
    }
    directories::BaseDirs::new()
        .map(|b| b.config_dir().join("backmystack"))
        .unwrap_or_else(|| PathBuf::from(".config/backmystack"))
}

/// Expand a leading `~` to the user's home directory.
pub fn expand_tilde(p: &str) -> PathBuf {
    if let Some(rest) = p.strip_prefix("~/") {
        if let Some(home) = directories::BaseDirs::new().map(|b| b.home_dir().to_path_buf()) {
            return home.join(rest);
        }
    }
    PathBuf::from(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_default_target() {
        let mut cfg = Config::default();
        cfg.targets.insert(
            "nas".into(),
            TargetConfig {
                kind: "restic".into(),
                path: "/tmp/x".into(),
                options: Default::default(),
                env: Default::default(),
                retention: Default::default(),
            },
        );
        cfg.default_target = Some("nas".into());
        let (name, _) = cfg.resolve_target(None).unwrap();
        assert_eq!(name, "nas");
    }

    #[test]
    fn target_env_and_default_retention_parse() {
        let yaml = "targets:\n  s3:\n    path: s3:https://s3.amazonaws.com/bucket/bms\n    env:\n      AWS_ACCESS_KEY_ID: abc\ndefault_retention:\n  keep_daily: 7\n  prune: true\n";
        let cfg = Config::from_yaml(yaml).unwrap();
        assert_eq!(cfg.targets["s3"].env["AWS_ACCESS_KEY_ID"], "abc");
        assert_eq!(cfg.default_retention.keep_daily, Some(7));
        assert!(cfg.default_retention.is_configured());
    }

    #[test]
    fn app_hook_options_and_hook_overrides_parse() {
        let yaml = "apps:\n  immich:\n    plugin: immich\n    hook_options:\n      pg_dump:\n        database: immich_prod\n    hooks:\n      pre_backup:\n        - kind: preset\n          name: pg_dump\n          options:\n            database: custom\n";
        let cfg = Config::from_yaml(yaml).unwrap();
        let ov = &cfg.apps["immich"];
        assert_eq!(
            ov.hook_options["pg_dump"]["database"],
            "immich_prod".to_string()
        );
        assert!(ov.hooks.is_some());
        let bad = "apps:\n  immich:\n    hook_options:\n      nope: {}\n";
        assert!(Config::from_yaml(bad).is_err());
    }

    #[test]
    fn target_kind_defaults_to_restic_and_retention_parses() {
        let yaml = "targets:\n  nas:\n    path: /srv/backups\n    retention:\n      keep_daily: 7\n      keep_weekly: 4\n";
        let cfg = Config::from_yaml(yaml).unwrap();
        let t = &cfg.targets["nas"];
        assert_eq!(t.kind, "restic");
        assert_eq!(t.retention.keep_daily, Some(7));
        assert_eq!(t.retention.keep_monthly, None);
        assert!(t.retention.prune);
    }

    #[test]
    fn validates_schedule_cron() {
        let yaml = "targets: {}\nschedules:\n  bad:\n    cron: '99 * * * *'\n";
        assert!(Config::from_yaml(yaml).is_err());
        let yaml = "targets: {}\nschedules:\n  ok:\n    cron: '30 2 * * *'\n";
        let cfg = Config::from_yaml(yaml).unwrap();
        assert!(cfg.schedules["ok"].enabled);
    }

    #[test]
    fn rejects_unknown_backend() {
        let yaml = "targets:\n  bad:\n    kind: ftp\n    path: x\n";
        assert!(Config::from_yaml(yaml).is_err());
    }
}
