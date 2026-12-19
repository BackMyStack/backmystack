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
fn service_restart_reports_missing_service() {
    let env = Env::new();
    let output = env.cmd().args(["service", "restart", "--json"]).output().unwrap();
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("not installed"), "unexpected stderr: {stderr}");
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

struct ServerProc {
    child: std::process::Child,
    port: u16,
}

impl Drop for ServerProc {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn http_json(port: u16, method: &str, path: &str, body: Option<&str>) -> (u16, Value) {
    use std::io::{Read, Write};
    let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    let payload = body.unwrap_or("");
    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
        payload.len(),
        payload
    );
    stream.write_all(req.as_bytes()).unwrap();
    let mut raw = String::new();
    stream.read_to_string(&mut raw).unwrap();
    let status: u16 = raw
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let body_start = raw.find("\r\n\r\n").map(|i| i + 4).unwrap_or(raw.len());
    let value: Value = serde_json::from_str(&raw[body_start..]).unwrap_or(Value::Null);
    (status, value)
}

fn spawn_serve(env: &Env) -> ServerProc {
    let port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let bin = assert_cmd::cargo::cargo_bin("bms");
    let child = std::process::Command::new(bin)
        .args(["serve", "--bind", "127.0.0.1", "--port", &port.to_string()])
        .env("BACKMYSTACK_CONFIG_DIR", env.config_dir())
        .env("BACKMYSTACK_STATE_DIR", env.state_dir())
        .env("HOME", env.home_dir())
        .env("BACKMYSTACK_DOCKER_SOCKET", env.dir.path().join("no-docker.sock"))
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    for _ in 0..80 {
        if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
            return ServerProc { child, port };
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    panic!("bms serve did not start on port {port}");
}

#[test]
fn config_bundle_backed_up_and_restored_on_fresh_install() {
    // Old install: config + app + user plugin, backed up to a local target.
    let old = Env::new();
    let target = old.dir.path().join("backups");
    let src = old.dir.path().join("source");
    fs::create_dir_all(&src).unwrap();
    fs::write(src.join("file.txt"), b"original").unwrap();
    old.write_target_config(
        &target,
        &format!(
            "apps:\n  demo:\n    plugin: demo\n    include_paths:\n      - {}\n",
            src.display()
        ),
    );

    let (backup, code) = old.run_json(&["backup"]);
    assert_eq!(code, 0, "backup failed: {backup}");
    let snap_id = backup["snapshot"]["snapshot_id"].as_str().unwrap().to_string();
    let location = PathBuf::from(backup["snapshot"]["location"].as_str().unwrap());
    assert!(location.join("bms-config/config.yaml").is_file());
    assert!(location.join("bms-config/plugins/demo/plugin.yaml").is_file());
    let manifest: Value =
        serde_json::from_str(&fs::read_to_string(location.join("manifest.json")).unwrap()).unwrap();
    assert_eq!(manifest["config"]["config_yaml"], true);
    assert_eq!(manifest["config"]["plugins"][0], "demo");
    let checksums = fs::read_to_string(location.join("checksums.sha256")).unwrap();
    assert!(checksums.contains("bms-config/config.yaml"));
    assert!(checksums.contains("bms-config/plugins/demo/plugin.yaml"));

    // Fresh install: no config, no user plugins, no target.
    let fresh_root = tempfile::tempdir().unwrap();
    fs::create_dir_all(fresh_root.path().join("config")).unwrap();
    fs::create_dir_all(fresh_root.path().join("state")).unwrap();
    fs::create_dir_all(fresh_root.path().join("home")).unwrap();
    let fresh = Env { dir: fresh_root };
    let server = spawn_serve(&fresh);

    // Without a target, listing fails and asks for one.
    let (status, _) = http_json(server.port, "POST", "/api/v1/config/snapshots", Some("{}"));
    assert_ne!(status, 200);

    let prompt_target = serde_json::json!({
        "name": "restored",
        "kind": "rsync",
        "path": target.to_string_lossy(),
        "options": {},
        "env": {}
    });
    let body = serde_json::json!({"target": prompt_target}).to_string();
    let (status, listed) = http_json(
        server.port,
        "POST",
        "/api/v1/config/snapshots",
        Some(&body),
    );
    assert_eq!(status, 200, "list snapshots failed: {listed}");
    assert_eq!(listed["existing_config"], false);
    assert_eq!(listed["prompted_target"], true);
    let snaps = listed["snapshots"].as_array().unwrap();
    assert_eq!(snaps.len(), 1);
    assert_eq!(snaps[0]["has_config"], true);

    // Restore on the fresh install with the prompted target.
    let restore_body = serde_json::json!({
        "target": prompt_target,
        "snapshot": snap_id,
        "yes": true
    })
    .to_string();
    let (status, restored) = http_json(
        server.port,
        "POST",
        "/api/v1/config/restore",
        Some(&restore_body),
    );
    assert_eq!(status, 200, "restore failed: {restored}");
    assert_eq!(restored["prompted_target_kept"], "restored");
    assert_eq!(restored["plugins_restored"][0], "demo");
    assert!(restored["pre_restore_config_snapshot"].is_null());

    // config.yaml restored and prompted target kept as default + plugins restored.
    let restored_cfg = fs::read_to_string(fresh.config_dir().join("config.yaml")).unwrap();
    assert!(restored_cfg.contains("demo"));
    assert!(restored_cfg.contains("default_target: restored"));
    assert!(fresh.config_dir().join("plugins/demo/plugin.yaml").is_file());

    // Existing-install restore: requires confirmation and auto-backs-up config first.
    let (status, existing_list) = http_json(
        server.port,
        "POST",
        "/api/v1/config/snapshots",
        Some("{}"),
    );
    assert_eq!(status, 200, "existing list failed: {existing_list}");
    assert_eq!(existing_list["existing_config"], true);

    let (status, body) = http_json(
        server.port,
        "POST",
        "/api/v1/config/restore",
        Some(&serde_json::json!({"snapshot": snap_id, "yes": false}).to_string()),
    );
    assert_eq!(status, 409, "unconfirmed restore should be rejected: {body}");

    let (status, restored2) = http_json(
        server.port,
        "POST",
        "/api/v1/config/restore",
        Some(&serde_json::json!({"snapshot": snap_id, "yes": true}).to_string()),
    );
    assert_eq!(status, 200, "confirmed restore failed: {restored2}");
    assert!(
        restored2["pre_restore_config_snapshot"].is_string(),
        "expected automatic pre-restore config backup: {restored2}"
    );

    // Overview (Settings page data) reports the last configuration backup.
    let (backup2, code) = fresh.run_json(&["backup"]);
    assert_eq!(code, 0, "backup on restored install failed: {backup2}");
    let (status, ov) = http_json(server.port, "GET", "/api/v1/overview", None);
    assert_eq!(status, 200);
    assert!(
        ov["config_backup"]["snapshot_id"].is_string(),
        "missing config_backup in overview: {ov}"
    );
    assert_eq!(ov["config_backup"]["backend"], "rsync");
}

#[test]
fn cli_config_restore_fresh_and_existing_install() {
    // Source install with app + user plugin backed up to a local target.
    let old = Env::new();
    let target = old.dir.path().join("backups");
    let src = old.dir.path().join("source");
    fs::create_dir_all(&src).unwrap();
    fs::write(src.join("file.txt"), b"original").unwrap();
    old.write_target_config(
        &target,
        &format!(
            "apps:\n  demo:\n    plugin: demo\n    include_paths:\n      - {}\n",
            src.display()
        ),
    );
    let (backup, code) = old.run_json(&["backup"]);
    assert_eq!(code, 0, "backup failed: {backup}");
    let snap_id = backup["snapshot"]["snapshot_id"].as_str().unwrap().to_string();

    // Fresh install: no config, no plugins, no target.
    let fresh_root = tempfile::tempdir().unwrap();
    for sub in ["config", "state", "home"] {
        fs::create_dir_all(fresh_root.path().join(sub)).unwrap();
    }
    let fresh = Env { dir: fresh_root };

    // Without target flags on a fresh install: clear config error (exit 2).
    let output = fresh
        .cmd()
        .args(["config", "restore", "--json"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("no target configured"));

    // Fresh install restore with prompted target flags.
    let (restored, code) = fresh.run_json(&[
        "config",
        "restore",
        "--target-name",
        "restored",
        "--path",
        target.to_str().unwrap(),
        "--kind",
        "rsync",
        "--snapshot",
        &snap_id,
    ]);
    assert_eq!(code, 0, "fresh config restore failed: {restored}");
    assert_eq!(restored["prompted_target_kept"], "restored");
    assert_eq!(restored["plugins_restored"][0], "demo");
    assert!(restored["pre_restore_config_snapshot"].is_null());

    let restored_cfg = fs::read_to_string(fresh.config_dir().join("config.yaml")).unwrap();
    assert!(restored_cfg.contains("default_target: restored"));
    assert!(fresh.config_dir().join("plugins/demo/plugin.yaml").is_file());

    // Existing install without --yes (non-tty): aborted with 130.
    let output = fresh
        .cmd()
        .args(["config", "restore", "--snapshot", &snap_id, "--json"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(130));

    // Existing install with --yes: success + automatic pre-restore config snapshot.
    let (restored2, code) = fresh.run_json(&["config", "restore", "--snapshot", &snap_id, "--yes"]);
    assert_eq!(code, 0, "confirmed config restore failed: {restored2}");
    assert!(
        restored2["pre_restore_config_snapshot"].is_string(),
        "expected pre-restore config snapshot: {restored2}"
    );
}

#[test]
fn live_reload_applies_config_and_plugin_file_changes() {
    let root = tempfile::tempdir().unwrap();
    for sub in ["config", "state", "home"] {
        fs::create_dir_all(root.path().join(sub)).unwrap();
    }
    let env = Env { dir: root };
    let server = spawn_serve(&env);

    // Initial state: no targets.
    let (_, ov0) = http_json(server.port, "GET", "/api/v1/overview", None);
    assert_eq!(ov0["targets"].as_array().unwrap().len(), 0);

    // Write config.yaml on disk while serve is running.
    fs::write(
        env.config_dir().join("config.yaml"),
        "host_id: watchhost\ntargets:\n  t1:\n    path: /tmp/repo\n",
    )
    .unwrap();

    let mut reloaded = false;
    for _ in 0..50 {
        std::thread::sleep(std::time::Duration::from_millis(200));
        let (_, ov) = http_json(server.port, "GET", "/api/v1/overview", None);
        if ov["targets"]
            .as_array()
            .map(|t| t.iter().any(|x| x["name"] == "t1"))
            .unwrap_or(false)
            && ov["host_id"] == "watchhost"
        {
            assert!(ov["reload"]["last_reload_error"].is_null());
            assert!(ov["reload"]["generation"].as_u64().unwrap() >= 1);
            reloaded = true;
            break;
        }
    }
    assert!(reloaded, "config.yaml change was not live-reloaded");

    // Add a user plugin manifest while serve is running.
    fs::create_dir_all(env.config_dir().join("plugins/liveplug")).unwrap();
    fs::write(
        env.config_dir().join("plugins/liveplug/plugin.yaml"),
        "api_version: v1\nid: liveplug\nname: Live Plug\nmatchers:\n  container_names: [live]\ninclude_paths: [/data]\n",
    )
    .unwrap();
    let mut plugin_loaded = false;
    for _ in 0..50 {
        std::thread::sleep(std::time::Duration::from_millis(200));
        let (_, plugins) = http_json(server.port, "GET", "/api/v1/plugins", None);
        if plugins["plugins"]
            .as_array()
            .map(|ps| ps.iter().any(|p| p["id"] == "liveplug"))
            .unwrap_or(false)
        {
            plugin_loaded = true;
            break;
        }
    }
    assert!(plugin_loaded, "plugin file change was not live-reloaded");

    // Broken config: previous config is kept and the reload error surfaces.
    fs::write(
        env.config_dir().join("config.yaml"),
        "targets:\n  bad:\n    kind: ftp\n    path: x\n",
    )
    .unwrap();
    let mut saw_error = false;
    for _ in 0..50 {
        std::thread::sleep(std::time::Duration::from_millis(200));
        let (_, ov) = http_json(server.port, "GET", "/api/v1/overview", None);
        let has_err = ov["reload"]["last_reload_error"].is_string();
        let retained_t1 = ov["targets"]
            .as_array()
            .map(|t| t.iter().any(|x| x["name"] == "t1"))
            .unwrap_or(false);
        if has_err && retained_t1 {
            saw_error = true;
            break;
        }
    }
    assert!(saw_error, "invalid config should keep old config and record reload error");

    // Fix config with a second target: error clears and config applies.
    fs::write(
        env.config_dir().join("config.yaml"),
        "host_id: watchhost\ntargets:\n  t1:\n    path: /tmp/repo\n  t2:\n    path: /tmp/repo2\ndefault_target: t2\n",
    )
    .unwrap();
    let mut recovered = false;
    for _ in 0..50 {
        std::thread::sleep(std::time::Duration::from_millis(200));
        let (_, ov) = http_json(server.port, "GET", "/api/v1/overview", None);
        let ok = ov["reload"]["last_reload_error"].is_null()
            && ov["targets"]
                .as_array()
                .map(|t| t.iter().any(|x| x["name"] == "t2"))
                .unwrap_or(false);
        if ok {
            recovered = true;
            break;
        }
    }
    assert!(recovered, "fixed config should clear error and reload");
}

#[test]
fn help_mentions_bms_shorthand() {
    let env = Env::new();
    let output = env.cmd().args(["--help"]).output().unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("bms"));
}
