use assert_cmd::Command;
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

struct Env {
    dir: TempDir,
}

impl Env {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("config");
        let state = dir.path().join("state");
        fs::create_dir_all(&cfg).unwrap();
        fs::create_dir_all(&state).unwrap();
        // A minimal user plugin with no hooks, to prove user plugin loading works.
        let plugin_dir = cfg.join("plugins/demo");
        fs::create_dir_all(&plugin_dir).unwrap();
        fs::write(
            plugin_dir.join("plugin.yaml"),
            r#"api_version: v1
id: demo
name: Demo App
version: 0.1.0
matchers: {}
include_paths:
  - /data
restore:
  context: host
  command:
    - sh
    - -c
    - echo restored
"#,
        )
        .unwrap();
        Self { dir }
    }

    fn config_dir(&self) -> PathBuf {
        self.dir.path().join("config")
    }

    fn state_dir(&self) -> PathBuf {
        self.dir.path().join("state")
    }

    fn home_dir(&self) -> PathBuf {
        self.dir.path().join("home")
    }

    fn write_config(&self, yaml: &str) {
        fs::write(self.config_dir().join("config.yaml"), yaml).unwrap();
    }

    /// Prepend config + target for a local rsync target.
    fn write_target_config(&self, target: &Path, apps_yaml: &str) {
        let cfg = format!(
            "host_id: testhost\ntargets:\n  local:\n    kind: rsync\n    path: {}\ndefault_target: local\n{}",
            target.display(),
            apps_yaml
        );
        self.write_config(&cfg);
    }

    fn cmd(&self) -> Command {
        let mut cmd = Command::cargo_bin("bms").unwrap();
        cmd.env("BACKMYSTACK_CONFIG_DIR", self.config_dir())
            .env("BACKMYSTACK_STATE_DIR", self.state_dir())
            .env("HOME", self.home_dir())
            .env(
                "BACKMYSTACK_DOCKER_SOCKET",
                self.dir.path().join("no-docker.sock"),
            );
        cmd
    }

    fn run_json(&self, args: &[&str]) -> (Value, i32) {
        let output = self.cmd().args(args).arg("--json").output().unwrap();
        let code = output.status.code().unwrap_or(-1);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let value: Value = serde_json::from_str(&stdout).unwrap_or_else(|e| {
            panic!(
                "invalid json (exit {code}): {e}\nstdout: {stdout}\nstderr: {}",
                String::from_utf8_lossy(&output.stderr)
            )
        });
        (value, code)
    }
}

#[test]
fn plugin_lint_builtin_plugins() {
    let env = Env::new();
    let (value, code) = env.run_json(&["plugin", "lint"]);
    assert_eq!(code, 0, "lint errors: {value}");
    assert_eq!(value["errors"], 0);
    let reports = value["reports"].as_array().unwrap();
    assert!(reports.iter().any(|r| r["plugin"] == "postgres"));
}

#[test]
fn plugin_list_includes_user_plugin_and_restore_info() {
    let env = Env::new();
    let (value, code) = env.run_json(&["plugin", "list"]);
    assert_eq!(code, 0);
    let plugins = value["plugins"].as_array().unwrap();
    let demo = plugins.iter().find(|p| p["id"] == "demo").unwrap();
    assert_eq!(demo["has_restore"], true);
    let pg = plugins.iter().find(|p| p["id"] == "postgres").unwrap();
    assert_eq!(pg["has_restore"], true);
}

#[test]
fn plugin_lint_invalid_manifest_exits_2() {
    let env = Env::new();
    let bad = env.dir.path().join("bad.yaml");
    fs::write(
        &bad,
        r#"api_version: v2
id: Bad_ID
name: ""
matchers: {}
include_paths: []
"#,
    )
    .unwrap();
    let (value, code) = env.run_json(&["plugin", "lint", bad.to_str().unwrap()]);
    assert_eq!(code, 2);
    assert!(value["errors"].as_u64().unwrap() > 0);
}

#[test]
fn discover_without_runtimes_reports_manual_apps() {
    let env = Env::new();
    env.write_target_config(
        env.dir.path(),
        &format!(
            "apps:\n  demo:\n    plugin: demo\n    include_paths:\n      - {}\n",
            env.dir.path().display()
        ),
    );
    let (value, code) = env.run_json(&["discover"]);
    assert_eq!(code, 0);
    assert_eq!(value["host_id"], "testhost");
    assert!(value["entities"].as_array().unwrap().is_empty());
    let apps = value["apps"].as_array().unwrap();
    assert_eq!(apps.len(), 1);
    assert_eq!(apps[0]["app_id"], "demo");
    assert_eq!(apps[0]["plugin"]["id"], "demo");
}

#[test]
fn backup_dry_run_prints_plan_without_writing() {
    let env = Env::new();
    let target = env.dir.path().join("backups");
    let src = env.dir.path().join("source");
    fs::create_dir_all(&src).unwrap();
    fs::write(src.join("file.txt"), b"hello").unwrap();
    env.write_target_config(
        &target,
        &format!(
            "apps:\n  demo:\n    plugin: demo\n    include_paths:\n      - {}\n    exclude_paths:\n      - {}\n",
            src.display(),
            src.join("ignored").display()
        ),
    );

    let (value, code) = env.run_json(&["backup", "--dry-run"]);
    assert_eq!(code, 0, "dry-run failed: {value}");
    assert_eq!(value["host_id"], "testhost");
    assert_eq!(value["target"], "local");
    assert!(value["snapshot_path"]
        .as_str()
        .unwrap()
        .starts_with(&target.to_string_lossy().to_string()));
    let apps = value["apps"].as_array().unwrap();
    assert_eq!(apps[0]["app_id"], "demo");
    assert_eq!(apps[0]["include_paths"][0], src.to_string_lossy().as_ref());
    assert_eq!(apps[0]["restore_command"][0], "sh");
    assert!(!target.exists(), "dry-run must not create the target");
}

#[test]
fn backup_and_restore_round_trip() {
    let env = Env::new();
    let target = env.dir.path().join("backups");
    let src = env.dir.path().join("source");
    fs::create_dir_all(src.join("sub")).unwrap();
    fs::write(src.join("sub/data.txt"), b"original-content").unwrap();
    fs::create_dir_all(src.join("ignored")).unwrap();
    fs::write(src.join("ignored/cache.bin"), b"junk").unwrap();
    env.write_target_config(
        &target,
        &format!(
            "apps:\n  demo:\n    plugin: demo\n    include_paths:\n      - {}\n    exclude_paths:\n      - {}\n",
            src.display(),
            src.join("ignored").display()
        ),
    );

    let (backup, code) = env.run_json(&["backup"]);
    assert_eq!(code, 0, "backup failed: {backup}");
    let snapshot_id = backup["snapshot"]["snapshot_id"].as_str().unwrap().to_string();
    let location = PathBuf::from(backup["snapshot"]["location"].as_str().unwrap());
    assert!(location.join("manifest.json").is_file());
    assert!(location.join("checksums.sha256").is_file());
    // Excluded path must not be staged.
    let staged = location.join("apps/demo/data").join(src.strip_prefix("/").unwrap());
    assert!(staged.join("sub/data.txt").is_file());
    assert!(!staged.join("ignored").exists());

    // Snapshot is listed.
    let (snaps, code) = env.run_json(&["snapshots", "list"]);
    assert_eq!(code, 0);
    assert!(snaps["snapshots"]
        .as_array()
        .unwrap()
        .iter()
        .any(|s| s["id"] == snapshot_id.as_str()));

    // Dry-run restore preview.
    let (plan, code) = env.run_json(&["restore", "demo", "--dry-run", "--snapshot", &snapshot_id]);
    assert_eq!(code, 0, "restore dry-run failed: {plan}");
    assert_eq!(plan["app"], "demo");
    assert_eq!(plan["checksum_verified"], true);
    assert_eq!(plan["restore_command"][0], "sh");
    assert!(!plan["files"].as_array().unwrap().is_empty());

    // Without --yes and without a TTY: aborted with exit 130.
    let output = env
        .cmd()
        .args(["restore", "demo", "--snapshot", &snapshot_id, "--json"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(130));

    // Destroy the source, then restore with --yes.
    fs::remove_dir_all(&src).unwrap();
    let (restored, code) = env.run_json(&["restore", "demo", "--snapshot", &snapshot_id, "--yes"]);
    assert_eq!(code, 0, "restore failed: {restored}");
    assert_eq!(restored["restore_command_ran"], true);
    assert!(restored["files_restored"].as_u64().unwrap() >= 1);
    assert_eq!(fs::read(src.join("sub/data.txt")).unwrap(), b"original-content");
    // Excluded content was never backed up, so it is not restored.
    assert!(!src.join("ignored").exists());
}

#[test]
fn breaking_plugin_upgrade_requires_acceptance_and_old_snapshots_keep_restore_behavior() {
    let env = Env::new();
    let target = env.dir.path().join("backups");
    let src = env.dir.path().join("source");
    fs::create_dir_all(&src).unwrap();
    fs::write(src.join("file.txt"), b"v1").unwrap();
    env.write_target_config(
        &target,
        &format!(
            "apps:\n  demo:\n    plugin: demo\n    include_paths:\n      - {}\n",
            src.display()
        ),
    );

    // First backup with plugin v0.1.0 (from Env::new manifest).
    let (backup, code) = env.run_json(&["backup"]);
    assert_eq!(code, 0, "backup failed: {backup}");
    let snap1 = backup["snapshot"]["snapshot_id"].as_str().unwrap().to_string();

    // Breaking plugin upgrade: major bump with an upgrade note and a restore
    // command that would fail if used for the old snapshot.
    fs::write(
        env.config_dir().join("plugins/demo/plugin.yaml"),
        r#"api_version: v1
id: demo
name: Demo App
version: 2.0.0
upgrade_notes:
  "2.0.0": "restore command changed"
matchers: {}
include_paths:
  - /data
restore:
  context: host
  command:
    - sh
    - -c
    - exit 1
"#,
    )
    .unwrap();

    // Backup is gated until the user accepts the breaking upgrade.
    let output = env.cmd().args(["backup", "--json"]).output().unwrap();
    assert_eq!(output.status.code(), Some(8));

    // Accept via CLI flag, then backup succeeds and records v2.
    let (backup2, code) = env.run_json(&["backup", "--accept-plugin-upgrade"]);
    assert_eq!(code, 0, "accepted backup failed: {backup2}");

    // Restoring the OLD snapshot uses its recorded restore behavior (v0.1.0
    // `echo restored`), not the broken v2 command.
    let (restored, code) = env.run_json(&["restore", "demo", "--snapshot", &snap1, "--yes"]);
    assert_eq!(code, 0, "old snapshot restore failed: {restored}");
    assert_eq!(restored["restore_command_ran"], true);
}

#[test]
fn restore_detects_tampered_snapshot() {
    let env = Env::new();
    let target = env.dir.path().join("backups");
    let src = env.dir.path().join("source");
    fs::create_dir_all(&src).unwrap();
    fs::write(src.join("file.txt"), b"original").unwrap();
    env.write_target_config(
        &target,
        &format!(
            "apps:\n  demo:\n    plugin: demo\n    include_paths:\n      - {}\n",
            src.display()
        ),
    );

    let (backup, code) = env.run_json(&["backup"]);
    assert_eq!(code, 0);
    let location = PathBuf::from(backup["snapshot"]["location"].as_str().unwrap());
    let staged_file = location.join("apps/demo/data").join(src.strip_prefix("/").unwrap()).join("file.txt");
    fs::write(&staged_file, b"tampered").unwrap();

    let output = env
        .cmd()
        .args(["restore", "demo", "--yes", "--json"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(7));
    let value: Value = serde_json::from_slice(&output.stdout).unwrap_or(Value::Null);
    assert!(value.is_null() || value.get("error").is_some());
}

#[test]
fn backup_requires_configured_target() {
    let env = Env::new();
    env.write_config("apps:\n  demo:\n    plugin: demo\n    include_paths: [/tmp]\n");
    let output = env.cmd().args(["backup", "--dry-run", "--json"]).output().unwrap();
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn backup_without_apps_exits_3() {
    let env = Env::new();
    let target = env.dir.path().join("backups");
    env.write_target_config(&target, "");
    let output = env.cmd().args(["backup", "--dry-run", "--json"]).output().unwrap();
    assert_eq!(output.status.code(), Some(3));
}

#[test]
fn docs_export_writes_vitepress_pages() {
    let env = Env::new();
    let out = env.dir.path().join("docs/reference/actions");
    let (value, code) =
        env.run_json(&["docs", "export", "--out", out.to_str().unwrap()]);
    assert_eq!(code, 0, "docs export failed: {value}");
    assert!(out.join("index.md").is_file());
    assert!(out.join("backup-run.md").is_file());
    assert!(out.join("restore-app.md").is_file());
    let backup_doc = fs::read_to_string(out.join("backup-run.md")).unwrap();
    assert!(backup_doc.contains("bms backup"));
    assert!(backup_doc.contains("pre_backup"));
    // VitePress config seeded at docs/.vitepress/config.ts.
    assert!(env.dir.path().join("docs/.vitepress/config.mts").is_file());
}

#[test]
fn abort_unknown_run_reports_130() {
    let env = Env::new();
    let output = env
        .cmd()
        .args(["abort", "01ARZ3NDEKTSV4RRFFQ69G5FAV", "--json"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(130));
}

#[test]
fn help_mentions_bms_shorthand() {
    let env = Env::new();
    let output = env.cmd().args(["--help"]).output().unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("bms"));
}
