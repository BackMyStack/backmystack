//! File-backed run state (`~/.local/state/backmystack/`), JSONL event logs, live
//! broadcast channel and advisory run locks.

use crate::error::{BmsError, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;

/// State directory: `$BACKMYSTACK_STATE_DIR` else `~/.local/state/backmystack`.
pub fn state_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("BACKMYSTACK_STATE_DIR") {
        if !dir.trim().is_empty() {
            return PathBuf::from(dir);
        }
    }
    directories::BaseDirs::new()
        .map(|b| b
            .state_dir()
            .map(|d| d.to_path_buf())
            .unwrap_or_else(|| b.home_dir().join(".local/state"))
            .join("backmystack"))
        .unwrap_or_else(|| PathBuf::from(".local/state/backmystack"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    Running,
    Succeeded,
    Failed,
    Aborted,
    DryRun,
}

/// Persisted per-run metadata (`runs/<ulid>/meta.json`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunRecord {
    pub id: String,
    pub action: String,
    pub status: RunStatus,
    pub exit_code: Option<u8>,
    pub dry_run: bool,
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub summary: serde_json::Value,
    #[serde(default)]
    pub hook_outcomes: Vec<HookOutcomeSummary>,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HookOutcomeSummary {
    pub app_id: String,
    pub phase: String,
    pub spec: String,
    pub success: bool,
    pub exit_code: Option<i32>,
    pub duration_ms: u64,
    #[serde(default)]
    pub detail: Option<String>,
}

/// A single structured log line.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunEvent {
    pub run_id: String,
    pub ts: DateTime<Utc>,
    pub level: String,
    pub kind: String,
    pub message: String,
}

impl RunEvent {
    pub fn new(run_id: &str, level: &str, kind: &str, message: impl Into<String>) -> Self {
        Self {
            run_id: run_id.to_string(),
            ts: Utc::now(),
            level: level.to_string(),
            kind: kind.to_string(),
            message: message.into(),
        }
    }
}

struct StateInner {
    root: PathBuf,
    bus: broadcast::Sender<RunEvent>,
    active: Mutex<HashMap<String, CancellationToken>>,
}

/// Shared, cheaply cloneable state store.
#[derive(Clone)]
pub struct StateStore {
    inner: Arc<StateInner>,
}

impl StateStore {
    pub fn new(root: PathBuf) -> Self {
        let (bus, _) = broadcast::channel(1024);
        Self {
            inner: Arc::new(StateInner { root, bus, active: Mutex::new(HashMap::new()) }),
        }
    }

    pub fn default_store() -> Self {
        Self::new(state_dir())
    }

    pub fn root(&self) -> &Path {
        &self.inner.root
    }

    pub fn runs_dir(&self) -> PathBuf {
        self.inner.root.join("runs")
    }

    pub fn run_dir(&self, run_id: &str) -> PathBuf {
        self.runs_dir().join(run_id)
    }

    pub fn locks_dir(&self) -> PathBuf {
        self.inner.root.join("locks")
    }

    pub fn tmp_dir(&self) -> PathBuf {
        self.inner.root.join("tmp")
    }

    pub fn new_run_id(&self) -> String {
        ulid::Ulid::new().to_string()
    }

    /// Create and persist a new run record in `Running` state.
    pub fn create_run(&self, action: &str) -> Result<RunRecord> {
        let record = RunRecord {
            id: self.new_run_id(),
            action: action.to_string(),
            status: RunStatus::Running,
            exit_code: None,
            dry_run: false,
            started_at: Utc::now(),
            finished_at: None,
            summary: serde_json::Value::Null,
            hook_outcomes: Vec::new(),
            error: None,
        };
        self.save_meta(&record)?;
        Ok(record)
    }

    pub fn save_meta(&self, record: &RunRecord) -> Result<()> {
        let dir = self.run_dir(&record.id);
        fs::create_dir_all(&dir)?;
        let json = serde_json::to_string_pretty(record)
            .map_err(|e| BmsError::Config(format!("serialize run record: {e}")))?;
        fs::write(dir.join("meta.json"), json)?;
        Ok(())
    }

    pub fn load_meta(&self, run_id: &str) -> Result<RunRecord> {
        let path = self.run_dir(run_id).join("meta.json");
        let raw = fs::read_to_string(&path)
            .map_err(|e| BmsError::Config(format!("run '{run_id}' not found: {e}")))?;
        serde_json::from_str(&raw)
            .map_err(|e| BmsError::Config(format!("corrupt meta.json for run '{run_id}': {e}")))
    }

    /// All persisted runs, newest first.
    pub fn list_runs(&self) -> Vec<RunRecord> {
        let mut runs = Vec::new();
        if let Ok(entries) = fs::read_dir(self.runs_dir()) {
            for entry in entries.flatten() {
                if let Ok(raw) = fs::read_to_string(entry.path().join("meta.json")) {
                    if let Ok(rec) = serde_json::from_str::<RunRecord>(&raw) {
                        runs.push(rec);
                    }
                }
            }
        }
        runs.sort_by(|a, b| b.started_at.cmp(&a.started_at));
        runs
    }

    /// Append an event to disk and publish it to live subscribers.
    pub fn emit(&self, event: RunEvent) {
        let events_path = self.run_dir(&event.run_id).join("events.jsonl");
        if let Some(parent) = events_path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(mut line) = serde_json::to_string(&event) {
            line.push('\n');
            if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&events_path) {
                let _ = f.write_all(line.as_bytes());
            }
        }
        let _ = self.inner.bus.send(event);
    }

    pub fn read_events(&self, run_id: &str) -> Vec<RunEvent> {
        let path = self.run_dir(run_id).join("events.jsonl");
        let Ok(raw) = fs::read_to_string(path) else {
            return Vec::new();
        };
        raw.lines()
            .filter(|l| !l.trim().is_empty())
            .filter_map(|l| serde_json::from_str::<RunEvent>(l).ok())
            .collect()
    }

    pub fn subscribe(&self) -> broadcast::Receiver<RunEvent> {
        self.inner.bus.subscribe()
    }

    /// Build a log sink bound to a run.
    pub fn log_sink(&self, run_id: &str) -> LogSink {
        LogSink { store: self.clone(), run_id: run_id.to_string() }
    }

    /// Register an active run's cancellation token.
    pub fn register_token(&self, run_id: String, token: CancellationToken) {
        if let Ok(mut active) = self.inner.active.lock() {
            active.insert(run_id, token);
        }
    }

    pub fn finish_run(&self, run_id: &str) {
        if let Ok(mut active) = self.inner.active.lock() {
            active.remove(run_id);
        }
    }

    /// Cancel an active run; returns false when the run is not currently active.
    pub fn cancel(&self, run_id: &str) -> bool {
        let mut active = match self.inner.active.lock() {
            Ok(a) => a,
            Err(_) => return false,
        };
        if let Some(token) = active.remove(run_id) {
            token.cancel();
            true
        } else {
            false
        }
    }

    pub fn is_active(&self, run_id: &str) -> bool {
        self.inner
            .active
            .lock()
            .map(|a| a.contains_key(run_id))
            .unwrap_or(false)
    }
}

/// Log sink handed to hooks and sync backends: persists events and broadcasts them.
#[derive(Clone)]
pub struct LogSink {
    pub store: StateStore,
    pub run_id: String,
}

impl LogSink {
    pub fn event(&self, level: &str, kind: &str, message: impl Into<String>) {
        self.store
            .emit(RunEvent::new(&self.run_id, level, kind, message));
    }

    pub fn info(&self, message: impl Into<String>) {
        self.event("info", "log", message);
    }

    pub fn warn(&self, message: impl Into<String>) {
        self.event("warn", "log", message);
    }

    pub fn error(&self, message: impl Into<String>) {
        self.event("error", "log", message);
    }

    /// Log a line emitted by an external tool/hook.
    pub fn line(&self, kind: &str, line: impl Into<String>) {
        let text: String = line.into();
        for l in text.lines() {
            if !l.trim().is_empty() {
                self.event("info", kind, l.to_string());
            }
        }
    }
}

/// Advisory run lock held for the duration of a backup (`locks/<target>.lock`).
pub struct RunLock {
    file: fs::File,
    path: PathBuf,
}

impl RunLock {
    pub fn acquire(store: &StateStore, target_name: &str) -> Result<Self> {
        use fs2::FileExt;
        fs::create_dir_all(store.locks_dir())?;
        let safe: String = target_name
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' { c } else { '-' })
            .collect();
        let path = store.locks_dir().join(format!("{safe}.lock"));
        let mut file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&path)?;
        file.try_lock_exclusive().map_err(|_| {
            BmsError::SyncFailed(format!(
                "another backup is already running against target '{target_name}' (lock: {})",
                path.display()
            ))
        })?;
        let _ = file.set_len(0);
        let _ = writeln!(file, "pid={} at={}", std::process::id(), Utc::now().to_rfc3339());
        Ok(Self { file, path })
    }
}

impl Drop for RunLock {
    fn drop(&mut self) {
        let _ = fs2::FileExt::unlock(&self.file);
        let _ = &self.path;
    }
}
