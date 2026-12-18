//! Declarative plugin manifests: schema, loader (built-in + user), validator/lint.

pub mod effective;
pub mod presets;
pub mod versioning;

use crate::config::{config_dir, expand_tilde};
use crate::error::{BmsError, Result};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Built-in plugin manifests embedded at compile time.
pub const BUILTIN_PLUGINS: &[(&str, &str)] = &[
    ("postgres", include_str!("../../plugins/postgres/plugin.yaml")),
    ("immich", include_str!("../../plugins/immich/plugin.yaml")),
    ("proxmox-lxc", include_str!("../../plugins/proxmox-lxc/plugin.yaml")),
    ("nextcloud", include_str!("../../plugins/nextcloud/plugin.yaml")),
    ("jellyfin", include_str!("../../plugins/jellyfin/plugin.yaml")),
    ("paperless-ngx", include_str!("../../plugins/paperless-ngx/plugin.yaml")),
    ("docker-generic", include_str!("../../plugins/docker-generic/plugin.yaml")),
    ("vaultwarden", include_str!("../../plugins/vaultwarden/plugin.yaml")),
    ("gitea", include_str!("../../plugins/gitea/plugin.yaml")),
    ("grafana", include_str!("../../plugins/grafana/plugin.yaml")),
    ("home-assistant", include_str!("../../plugins/home-assistant/plugin.yaml")),
];

pub fn default_plugin_version() -> String {
    "1.0.0".to_string()
}

/// Parse the major component of a plugin version (`2.1.0` -> 2). Invalid or
/// empty versions are treated as major 0.
pub fn plugin_major(version: &str) -> u32 {
    version
        .trim()
        .split('.')
        .next()
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(0)
}

/// Whether `version` looks like `major[.minor[.patch]]`.
pub fn is_valid_version(version: &str) -> bool {
    let v = version.trim();
    !v.is_empty()
        && v.split('.').all(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_digit()))
        && v.split('.').count() <= 3
}

impl PluginManifest {
    /// Breaking-upgrade note for moving from `from` to `to`, if the plugin
    /// declared one (exact version, major version, or any key with that major).
    pub fn upgrade_note(&self, from: &str, to: &str) -> Option<String> {
        if plugin_major(to) <= plugin_major(from) {
            return None;
        }
        if let Some(note) = self.upgrade_notes.get(to) {
            return Some(note.clone());
        }
        let major = plugin_major(to).to_string();
        if let Some(note) = self.upgrade_notes.get(&major) {
            return Some(note.clone());
        }
        self.upgrade_notes
            .iter()
            .find(|(k, _)| plugin_major(k) == plugin_major(to))
            .map(|(_, v)| v.clone())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq)]
pub struct PluginManifest {
    pub api_version: String,
    pub id: String,
    pub name: String,
    /// Plugin recipe version (semver-ish `major[.minor[.patch]]`). Minor/patch
    /// changes must stay backwards compatible; major bumps require user
    /// confirmation and should carry an `upgrade_notes` entry.
    #[serde(default = "default_plugin_version")]
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Notes for breaking upgrades, keyed by target version (e.g. "2.0.0" or
    /// "2"). Shown to the user when an existing app crosses a major bump.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub upgrade_notes: BTreeMap<String, String>,
    pub matchers: Matchers,
    pub include_paths: Vec<PathBuf>,
    #[serde(default)]
    pub exclude_paths: Vec<PathBuf>,
    #[serde(default)]
    pub hooks: HookSet,
    /// Optional app-aware `bms restore <app>` entrypoint supplied by the plugin.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restore: Option<RestoreSpec>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema, PartialEq)]
pub struct Matchers {
    /// Image references (exact or prefix, tag-insensitive).
    #[serde(default)]
    pub images: Vec<String>,
    /// Container / entity names.
    #[serde(default)]
    pub container_names: Vec<String>,
    /// Host paths (AppStore OSes, Proxmox storage, bind-mount sources).
    #[serde(default)]
    pub host_paths: Vec<PathBuf>,
    /// Required entity labels.
    #[serde(default)]
    pub labels: BTreeMap<String, String>,
    /// AppStore flavour: casaos | umbrel | runtipi.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub appstore: Option<String>,
    /// Runtime kinds this plugin applies to: docker | podman | proxmox_lxc | proxmox_vm | host.
    #[serde(default)]
    pub runtimes: Vec<String>,
    /// When true this plugin is only used as a fallback for entities that no
    /// other plugin matched (deterministic: lowest plugin id wins).
    #[serde(default)]
    pub fallback: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema, PartialEq)]
pub struct HookSet {
    #[serde(default)]
    pub pre_backup: Vec<HookSpec>,
    #[serde(default)]
    pub post_backup: Vec<HookSpec>,
    #[serde(default)]
    pub pre_restore: Vec<HookSpec>,
    #[serde(default)]
    pub post_restore: Vec<HookSpec>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HookSpec {
    Preset {
        name: PresetKind,
        #[serde(default)]
        options: BTreeMap<String, String>,
    },
    Exec {
        argv: Vec<String>,
        context: ExecContext,
        #[serde(default)]
        env: BTreeMap<String, String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        timeout_secs: Option<u64>,
        /// Write the hook's stdout to this host file (supports `$BACKMYSTACK_*`
        /// vars), e.g. container DB dumps written into the snapshot stage dir.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stdout_file: Option<String>,
        /// Feed this host file into the hook's stdin.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stdin_file: Option<String>,
    },
    /// Escape hatch only; `bms plugin lint` warns about it.
    Shell {
        script: String,
        context: ExecContext,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        timeout_secs: Option<u64>,
    },
}

impl HookSpec {
    /// Short deterministic description used in logs and run records.
    pub fn describe(&self) -> String {
        match self {
            HookSpec::Preset { name, options } => {
                if options.is_empty() {
                    format!("preset:{}", name.as_str())
                } else {
                    let opts: Vec<String> = options.iter().map(|(k, v)| format!("{k}={v}")).collect();
                    format!("preset:{}[{}]", name.as_str(), opts.join(","))
                }
            }
            HookSpec::Exec { argv, context, .. } => {
                format!("exec:{}:{}", context.as_str(), argv.join(" "))
            }
            HookSpec::Shell { script, context, .. } => {
                format!("shell:{}:{}", context.as_str(), script.lines().next().unwrap_or(""))
            }
        }
    }

    pub fn timeout_secs(&self) -> Option<u64> {
        match self {
            HookSpec::Exec { timeout_secs, .. } | HookSpec::Shell { timeout_secs, .. } => *timeout_secs,
            HookSpec::Preset { .. } => None,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PresetKind {
    #[serde(rename = "pg_dump")]
    PgDump,
    #[serde(rename = "mysqldump")]
    MysqlDump,
    #[serde(rename = "vzdump")]
    Vzdump,
}

impl PresetKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            PresetKind::PgDump => "pg_dump",
            PresetKind::MysqlDump => "mysqldump",
            PresetKind::Vzdump => "vzdump",
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ExecContext {
    Container,
    Host,
}

impl ExecContext {
    pub fn as_str(&self) -> &'static str {
        match self {
            ExecContext::Container => "container",
            ExecContext::Host => "host",
        }
    }
}

/// Optional plugin-supplied restore entrypoint (`bms restore <app>`).
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, PartialEq)]
pub struct RestoreSpec {
    /// argv executed after data files are restored.
    pub command: Vec<String>,
    pub context: ExecContext,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

impl RestoreSpec {
    pub fn to_hook_spec(&self) -> HookSpec {
        HookSpec::Exec {
            argv: self.command.clone(),
            context: self.context,
            env: self.env.clone(),
            timeout_secs: self.timeout_secs,
            stdout_file: None,
            stdin_file: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Error,
    Warning,
}

#[derive(Debug, Clone, Serialize)]
pub struct LintIssue {
    pub severity: Severity,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plugin: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct LintReport {
    pub plugin: Option<String>,
    pub issues: Vec<LintIssue>,
}

impl LintReport {
    pub fn errors(&self) -> usize {
        self.issues.iter().filter(|i| i.severity == Severity::Error).count()
    }
    pub fn warnings(&self) -> usize {
        self.issues.iter().filter(|i| i.severity == Severity::Warning).count()
    }
    pub fn ok(&self) -> bool {
        self.errors() == 0
    }
}

/// Parse a manifest from YAML.
pub fn parse_manifest(yaml: &str) -> Result<PluginManifest> {
    serde_yml::from_str(yaml).map_err(|e| BmsError::PluginInvalid(format!("manifest parse error: {e}")))
}

pub fn to_yaml(m: &PluginManifest) -> Result<String> {
    serde_yml::to_string(m)
        .map_err(|e| BmsError::PluginInvalid(format!("manifest serialize error: {e}")))
}

/// Validate a manifest and return errors + warnings.
pub fn validate_manifest(m: &PluginManifest) -> Vec<LintIssue> {
    let mut issues = Vec::new();
    let mut push = |sev: Severity, msg: String| {
        issues.push(LintIssue { severity: sev, message: msg, plugin: Some(m.id.clone()) });
    };
    if m.api_version != "v1" {
        push(Severity::Error, format!("api_version must be 'v1', got '{}'", m.api_version));
    }
    if m.id.trim().is_empty()
        || !m
            .id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
    {
        push(
            Severity::Error,
            format!("id '{}' must be a lowercase slug (a-z, 0-9, '-', '_')", m.id),
        );
    }
    if m.name.trim().is_empty() {
        push(Severity::Error, "name must not be empty".into());
    }
    if !is_valid_version(&m.version) {
        push(
            Severity::Error,
            format!(
                "version '{}' must look like major[.minor[.patch]] (e.g. 1.0.0)",
                m.version
            ),
        );
    }
    for (ver, note) in &m.upgrade_notes {
        if !is_valid_version(ver) {
            push(
                Severity::Warning,
                format!("upgrade_notes key '{ver}' is not a version (use e.g. \"2.0.0\" or \"2\")"),
            );
        }
        if note.trim().is_empty() {
            push(
                Severity::Error,
                format!("upgrade_notes['{ver}'] must describe the breaking change"),
            );
        }
    }
    if m.include_paths.is_empty() {
        push(Severity::Error, "include_paths must contain at least one path (or \"*\")".into());
    }
    for rt in &m.matchers.runtimes {
        if !matches!(
            rt.as_str(),
            "docker" | "podman" | "proxmox_lxc" | "proxmox_vm" | "host"
        ) {
            push(
                Severity::Error,
                format!(
                    "unknown runtime matcher '{rt}' (allowed: docker, podman, proxmox_lxc, proxmox_vm, host)"
                ),
            );
        }
    }
    if m.matchers.fallback && m.matchers.runtimes.is_empty() {
        push(
            Severity::Error,
            "fallback plugins must declare matchers.runtimes".into(),
        );
    }
    if m.matchers.fallback {
        push(
            Severity::Warning,
            "fallback plugin matches any unmatched entity of its runtimes; pin explicit apps for databases"
                .into(),
        );
    }
    if m.matchers.images.is_empty()
        && m.matchers.container_names.is_empty()
        && m.matchers.host_paths.is_empty()
        && m.matchers.labels.is_empty()
        && m.matchers.appstore.is_none()
        && m.matchers.runtimes.is_empty()
    {
        push(
            Severity::Warning,
            "no matchers declared: app must be pinned explicitly via config or backmystack.plugin label"
                .into(),
        );
    }
    let mut seen = std::collections::BTreeSet::new();
    for p in &m.include_paths {
        if !seen.insert(p.clone()) {
            push(Severity::Warning, format!("duplicate include path {}", p.display()));
        }
    }
    for (phase, hooks) in [
        ("pre_backup", &m.hooks.pre_backup),
        ("post_backup", &m.hooks.post_backup),
        ("pre_restore", &m.hooks.pre_restore),
        ("post_restore", &m.hooks.post_restore),
    ] {
        for hook in hooks {
            match hook {
                HookSpec::Shell { .. } => push(
                    Severity::Warning,
                    format!("{phase} uses a 'shell' hook (escape hatch); prefer exec or preset"),
                ),
                HookSpec::Exec { argv, .. } => {
                    if argv.is_empty() {
                        push(Severity::Error, format!("{phase} has an exec hook with empty argv"));
                    }
                }
                HookSpec::Preset { name, options } => {
                    if let Err(e) = presets::validate_preset(*name, options) {
                        push(Severity::Error, format!("{phase}: {e}"));
                    }
                }
            }
        }
    }
    if let Some(restore) = &m.restore {
        if restore.command.is_empty() {
            push(Severity::Error, "restore.command must not be empty".into());
        }
    }
    issues
}

/// Lint a manifest file on disk (or a raw manifest).
pub fn lint_file(path: &Path) -> Result<LintReport> {
    let raw = std::fs::read_to_string(path)
        .map_err(|e| BmsError::PluginInvalid(format!("cannot read {}: {e}", path.display())))?;
    let manifest = parse_manifest(&raw)?;
    let mut report = LintReport { plugin: Some(manifest.id.clone()), issues: Vec::new() };
    report.issues = validate_manifest(&manifest);
    Ok(report)
}

/// Loaded plugin manifests keyed by id.
#[derive(Debug, Clone, Default)]
pub struct PluginRegistry {
    plugins: BTreeMap<String, PluginManifest>,
    /// Source paths of non-embedded plugins (for editing in the web UI).
    sources: BTreeMap<String, PathBuf>,
}

impl PluginRegistry {
    /// Load built-in plugins plus user plugins from default locations.
    ///
    /// Layering (later wins): embedded built-ins -> repo/source plugins dir ->
    /// user config dir (`~/.config/backmystack/plugins`) -> extra dirs.
    pub fn load(extra_dirs: &[PathBuf]) -> Result<Self> {
        let mut dirs: Vec<PathBuf> = Vec::new();
        // Repository-local plugins (or the user config dir when installed
        // outside the source tree).
        dirs.push(repo_plugins_dir());
        // User config plugins always win over the source tree.
        let config_plugins = config_dir().join("plugins");
        if !dirs.contains(&config_plugins) {
            dirs.push(config_plugins);
        }
        for d in extra_dirs {
            if !dirs.contains(d) {
                dirs.push(d.clone());
            }
        }
        Self::load_from_dirs(&dirs)
    }

    /// Load embedded built-ins, then each directory in order (later overrides
    /// earlier). Exposed for tests and programmatic registries.
    pub fn load_from_dirs(dirs: &[PathBuf]) -> Result<Self> {
        let mut reg = Self::default();
        for (name, yaml) in BUILTIN_PLUGINS {
            let manifest = parse_manifest(yaml)
                .map_err(|e| BmsError::PluginInvalid(format!("built-in plugin '{name}': {e}")))?;
            let errors: Vec<_> = validate_manifest(&manifest)
                .into_iter()
                .filter(|i| i.severity == Severity::Error)
                .map(|i| i.message)
                .collect();
            if !errors.is_empty() {
                return Err(BmsError::PluginInvalid(format!(
                    "built-in plugin '{name}' invalid: {}",
                    errors.join("; ")
                )));
            }
            reg.plugins.insert(manifest.id.clone(), manifest);
        }

        let mut seen: Vec<PathBuf> = Vec::new();
        for dir in dirs {
            if !dir.is_dir() {
                continue;
            }
            let canonical = dir.canonicalize().unwrap_or_else(|_| dir.clone());
            if seen.contains(&canonical) {
                continue;
            }
            seen.push(canonical);
            let entries = std::fs::read_dir(dir)
                .map_err(|e| BmsError::PluginInvalid(format!("read plugin dir {}: {e}", dir.display())))?;
            let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
            paths.sort();
            for entry in paths {
                let file = if entry.is_dir() { entry.join("plugin.yaml") } else { entry.clone() };
                if file.extension().and_then(|e| e.to_str()) != Some("yaml") {
                    continue;
                }
                if !file.exists() {
                    continue;
                }
                let raw = std::fs::read_to_string(&file)
                    .map_err(|e| BmsError::PluginInvalid(format!("read {}: {e}", file.display())))?;
                let manifest = parse_manifest(&raw).map_err(|e| {
                    BmsError::PluginInvalid(format!("{}: {e}", file.display()))
                })?;
                let errors: Vec<_> = validate_manifest(&manifest)
                    .into_iter()
                    .filter(|i| i.severity == Severity::Error)
                    .map(|i| i.message)
                    .collect();
                if !errors.is_empty() {
                    return Err(BmsError::PluginInvalid(format!(
                        "{}: {}",
                        file.display(),
                        errors.join("; ")
                    )));
                }
                reg.sources.insert(manifest.id.clone(), file);
                reg.plugins.insert(manifest.id.clone(), manifest);
            }
        }
        Ok(reg)
    }

    pub fn get(&self, id: &str) -> Option<&PluginManifest> {
        self.plugins.get(id)
    }

    pub fn all(&self) -> Vec<&PluginManifest> {
        self.plugins.values().collect()
    }

    pub fn ids(&self) -> Vec<String> {
        self.plugins.keys().cloned().collect()
    }

    pub fn source_of(&self, id: &str) -> Option<&PathBuf> {
        self.sources.get(id)
    }

    /// Lint all loaded plugins, including cross-plugin matcher overlap warnings.
    pub fn lint_all(&self) -> Vec<LintReport> {
        let builtin_versions: BTreeMap<String, String> = BUILTIN_PLUGINS
            .iter()
            .filter_map(|(_, yaml)| parse_manifest(yaml).ok())
            .map(|m| (m.id.clone(), m.version.clone()))
            .collect();
        let mut reports: Vec<LintReport> = self
            .plugins
            .values()
            .map(|m| {
                let mut issues = validate_manifest(m);
                if let Some(source) = self.sources.get(&m.id) {
                    if let Some(builtin_ver) = builtin_versions.get(&m.id) {
                        if plugin_major(&m.version) < plugin_major(builtin_ver) {
                            issues.push(LintIssue {
                                severity: Severity::Warning,
                                message: format!(
                                    "override at {} has version {} which is older than embedded built-in {}; new defaults will not apply",
                                    source.display(),
                                    m.version,
                                    builtin_ver
                                ),
                                plugin: Some(m.id.clone()),
                            });
                        }
                    }
                }
                LintReport {
                    plugin: Some(m.id.clone()),
                    issues,
                }
            })
            .collect();

        // Cross-plugin overlap detection: duplicate matchers are resolved
        // deterministically by lowest plugin id, but are usually a mistake.
        type MatcherFn = fn(&PluginManifest) -> Vec<String>;
        let checks: [(&str, MatcherFn); 4] = [
            ("image", |p| p.matchers.images.clone()),
            ("container name", |p| p.matchers.container_names.clone()),
            ("host path", |p| {
                p.matchers
                    .host_paths
                    .iter()
                    .map(|x| x.to_string_lossy().to_string())
                    .collect()
            }),
            ("appstore", |p| {
                p.matchers.appstore.iter().cloned().collect()
            }),
        ];
        for (label, getter) in checks {
            let mut owners: BTreeMap<String, Vec<String>> = BTreeMap::new();
            for plugin in self.plugins.values() {
                for value in getter(plugin) {
                    owners.entry(value).or_default().push(plugin.id.clone());
                }
            }
            for report in reports.iter_mut() {
                let Some(plugin) = self.plugins.get(report.plugin.as_deref().unwrap_or("")) else {
                    continue;
                };
                for value in getter(plugin) {
                    if let Some(ids) = owners.get(&value) {
                        if ids.len() > 1 {
                            report.issues.push(LintIssue {
                                severity: Severity::Warning,
                                message: format!(
                                    "{label} matcher '{value}' is also declared by plugin(s) {}; lowest plugin id wins",
                                    ids.iter()
                                        .filter(|id| *id != &plugin.id)
                                        .cloned()
                                        .collect::<Vec<_>>()
                                        .join(", ")
                                ),
                                plugin: Some(plugin.id.clone()),
                            });
                        }
                    }
                }
            }
        }
        reports
    }

    /// JSON Schema for plugin manifests.
    pub fn json_schema() -> serde_json::Value {
        let schema = schemars::schema_for!(PluginManifest);
        serde_json::to_value(&schema).unwrap_or(serde_json::Value::Null)
    }
}

/// Default location where a user plugin is stored for editing.
pub fn user_plugin_path(id: &str) -> PathBuf {
    config_dir().join("plugins").join(id).join("plugin.yaml")
}

/// Directory where plugins added/edited from the web view are written as
/// `<dir>/<id>/plugin.yaml`.
///
/// Resolution order:
/// 1. `BACKMYSTACK_PLUGINS_DIR` when set
/// 2. `<cwd>/plugins` when running from the backmystack source tree (a
///    `Cargo.toml` for package `backmystack` is present)
/// 3. `~/.config/backmystack/plugins` otherwise (e.g. after `cargo install`)
pub fn repo_plugins_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("BACKMYSTACK_PLUGINS_DIR") {
        if !dir.trim().is_empty() {
            return PathBuf::from(dir);
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        if is_backmystack_repo(&cwd) {
            return cwd.join("plugins");
        }
    }
    config_dir().join("plugins")
}

fn is_backmystack_repo(dir: &Path) -> bool {
    let cargo = dir.join("Cargo.toml");
    let Ok(raw) = std::fs::read_to_string(cargo) else {
        return false;
    };
    raw.lines()
        .any(|l| l.trim().replace(' ', "") == "name=\"backmystack\"")
}

/// Path of a plugin manifest inside the repository plugins directory.
pub fn repo_plugin_path(id: &str) -> PathBuf {
    repo_plugins_dir().join(id).join("plugin.yaml")
}

/// Resolve a plugin include/exclude spec relative to a manifest.
pub fn expand_manifest_paths(paths: &[PathBuf]) -> Vec<PathBuf> {
    paths.iter().map(|p| expand_tilde(&p.to_string_lossy())).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_plugins_are_valid() {
        let reg = PluginRegistry::load(&[]).unwrap();
        for id in [
            "postgres",
            "immich",
            "proxmox-lxc",
            "nextcloud",
            "jellyfin",
            "paperless-ngx",
            "docker-generic",
            "vaultwarden",
            "gitea",
            "grafana",
            "home-assistant",
        ] {
            assert!(reg.get(id).is_some(), "missing builtin {id}");
        }
        for report in reg.lint_all() {
            assert!(report.ok(), "lint failures: {:?}", report);
            // Only docker-generic carries the expected fallback warning.
            if report.plugin.as_deref() != Some("docker-generic") {
                assert_eq!(report.warnings(), 0, "unexpected warnings: {:?}", report);
            }
        }
    }

    #[test]
    fn later_dirs_override_earlier_ones() {
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        let manifest = |name: &str| {
            format!(
                "api_version: v1\nid: custom\nname: {name}\nmatchers:\n  images: [custom]\ninclude_paths: [/data]\n"
            )
        };
        std::fs::create_dir_all(a.path().join("custom")).unwrap();
        std::fs::write(a.path().join("custom/plugin.yaml"), manifest("From Repo")).unwrap();
        std::fs::create_dir_all(b.path().join("custom")).unwrap();
        std::fs::write(b.path().join("custom/plugin.yaml"), manifest("From Config")).unwrap();
        let reg = PluginRegistry::load_from_dirs(&[a.path().to_path_buf(), b.path().to_path_buf()]).unwrap();
        assert_eq!(reg.get("custom").unwrap().name, "From Config");
    }

    #[test]
    fn lint_warns_on_overlapping_matchers() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("dup")).unwrap();
        std::fs::write(
            dir.path().join("dup/plugin.yaml"),
            "api_version: v1\nid: dup\nname: Dup\nmatchers:\n  images: [postgres]\ninclude_paths: [/data]\n",
        )
        .unwrap();
        let reg = PluginRegistry::load_from_dirs(&[dir.path().to_path_buf()]).unwrap();
        let reports = reg.lint_all();
        let dup = reports.iter().find(|r| r.plugin.as_deref() == Some("dup")).unwrap();
        assert!(dup
            .issues
            .iter()
            .any(|i| i.severity == Severity::Warning && i.message.contains("also declared by")));
    }

    #[test]
    fn version_helpers_and_upgrade_notes() {
        assert_eq!(plugin_major("2.1.3"), 2);
        assert_eq!(plugin_major("bad"), 0);
        assert!(is_valid_version("1.0.0"));
        assert!(!is_valid_version("v1"));
        let m = parse_manifest(
            r#"api_version: v1
id: upd
name: Upd
version: 2.0.0
upgrade_notes:
  "2.0.0": "dump renamed to dump.sql"
matchers: {}
include_paths: ["/data"]
"#,
        )
        .unwrap();
        assert!(m.upgrade_note("1.9.0", "2.0.0").unwrap().contains("dump renamed"));
        assert!(m.upgrade_note("2.0.0", "2.1.0").is_none());
        assert!(m.upgrade_note("2.0.0", "3.0.0").is_none());
    }

    #[test]
    fn older_override_warns_against_embedded_builtin() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("postgres")).unwrap();
        std::fs::write(
            dir.path().join("postgres/plugin.yaml"),
            "api_version: v1\nid: postgres\nname: Old Pg\nversion: 0.9.0\nmatchers:\n  images: [postgres]\ninclude_paths: [/var/lib/postgresql]\n",
        )
        .unwrap();
        let reg = PluginRegistry::load_from_dirs(&[dir.path().to_path_buf()]).unwrap();
        let reports = reg.lint_all();
        let pg = reports.iter().find(|r| r.plugin.as_deref() == Some("postgres")).unwrap();
        assert!(pg
            .issues
            .iter()
            .any(|i| i.severity == Severity::Warning && i.message.contains("older than embedded")));
    }

    #[test]
    fn rejects_bad_api_version() {
        let yaml = r#"
api_version: v2
id: demo
name: Demo
matchers: {}
include_paths: ["/data"]
"#;
        let m = parse_manifest(yaml).unwrap();
        let issues = validate_manifest(&m);
        assert!(issues.iter().any(|i| i.severity == Severity::Error));
    }
}
