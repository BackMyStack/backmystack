//! Live reload for `bms serve`: watches `config.yaml` and plugin directories on
//! disk (cross-platform mtime polling) and handles SIGHUP on Unix.

use crate::actions::ActionService;
use crate::config::{config_dir, Config};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

/// Poll interval for file changes. Config/plugin files are tiny, so signature
/// polling is cheap and works on Linux, macOS and Windows without native
/// filesystem watcher crates.
pub const POLL_INTERVAL: Duration = Duration::from_millis(1500);

fn collect_plugin_dirs(config: &Config) -> Vec<PathBuf> {
    let mut dirs = vec![config_dir().join("plugins")];
    let repo = crate::plugin::repo_plugins_dir();
    if !dirs.contains(&repo) {
        dirs.push(repo);
    }
    for d in &config.plugin_dirs {
        if !dirs.contains(d) {
            dirs.push(d.clone());
        }
    }
    dirs
}

fn push_file_sig(out: &mut Vec<String>, path: &Path) {
    match std::fs::metadata(path) {
        Ok(meta) => {
            let mtime = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            out.push(format!("{}:{mtime}:{}", path.display(), meta.len()));
        }
        Err(_) => out.push(format!("{}:missing", path.display())),
    }
}

/// Signature of config.yaml plus all files in the plugin directories.
pub fn fingerprint(plugin_dirs: &[PathBuf]) -> String {
    let mut parts: Vec<String> = Vec::new();
    push_file_sig(&mut parts, &Config::path());
    for dir in plugin_dirs {
        parts.push(format!("dir:{}", dir.display()));
        if !dir.is_dir() {
            continue;
        }
        let mut files: Vec<PathBuf> = walkdir::WalkDir::new(dir)
            .into_iter()
            .filter_map(|e| e.ok())
            .map(|e| e.path().to_path_buf())
            .filter(|p| p.is_file())
            .collect();
        files.sort();
        for file in files {
            push_file_sig(&mut parts, &file);
        }
    }
    parts.join("|")
}

/// Start the file watcher and (on Unix) the SIGHUP reload handler.
pub fn spawn(service: Arc<ActionService>) {
    let watcher_service = service.clone();
    tokio::spawn(async move {
        let mut last = fingerprint(&collect_plugin_dirs(&watcher_service.engine.config()));
        let mut ticker = tokio::time::interval(POLL_INTERVAL);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            ticker.tick().await;
            let dirs = collect_plugin_dirs(&watcher_service.engine.config());
            let current = fingerprint(&dirs);
            if current == last {
                continue;
            }
            last = current;
            match watcher_service.engine.reload_from_disk() {
                Ok(()) => eprintln!("bms reload: configuration and plugins reloaded (file change)"),
                Err(e) => eprintln!("bms reload: failed (keeping previous config): {e}"),
            }
        }
    });

    #[cfg(unix)]
    {
        let signal_service = service;
        tokio::spawn(async move {
            use tokio::signal::unix::{signal, SignalKind};
            if let Ok(mut hup) = signal(SignalKind::hangup()) {
                while hup.recv().await.is_some() {
                    match signal_service.engine.reload_from_disk() {
                        Ok(()) => {
                            eprintln!("bms reload: configuration and plugins reloaded (SIGHUP)")
                        }
                        Err(e) => {
                            eprintln!("bms reload: failed (keeping previous config): {e}")
                        }
                    }
                }
            }
        });
    }
    #[cfg(not(unix))]
    let _ = service;
}
