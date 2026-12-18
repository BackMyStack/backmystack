//! In-app scheduler for `bms serve`: tokio loop + `croner` expressions, persisted
//! fire state, missed-run catch-up and a state-dir leader lock so multiple
//! `bms serve` instances never schedule twice.

use crate::actions::ActionService;
use crate::config::ScheduleConfig;
use crate::state::{RunStatus, StateStore};
use chrono::{DateTime, Local, Utc};
use croner::parser::{CronParser, Seconds};
use croner::Cron;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Poll interval: cheap (a couple of cron evaluations) and responsive to
/// config edits and second-granularity schedules.
const TICK: Duration = Duration::from_millis(2000);

/// Anything later than this is treated as a missed occurrence (e.g. the
/// process was not running across the scheduled time).
const MISSED_THRESHOLD_SECS: i64 = 120;

/// Parse a cron expression. 5-field (minute granularity) and 6-field (leading
/// seconds) expressions are both accepted; times are evaluated in local time.
pub fn parse_cron(expr: &str) -> Result<Cron, String> {
    CronParser::builder()
        .seconds(Seconds::Optional)
        .build()
        .parse(expr.trim())
        .map_err(|e| format!("invalid cron expression '{expr}': {e}"))
}

/// Next occurrence strictly after `after` using the given expression.
fn next_occurrence(cron: &Cron, after: DateTime<Utc>) -> Option<DateTime<Utc>> {
    let local_after = after.with_timezone(&Local);
    cron.find_next_occurrence(&local_after, false)
        .ok()
        .map(|dt| dt.with_timezone(&Utc))
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ScheduleRunState {
    #[serde(default)]
    pub last_fired_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub last_run_id: Option<String>,
    #[serde(default)]
    pub last_started_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub skipped_missed: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct SchedulerPersist {
    #[serde(default)]
    schedules: BTreeMap<String, ScheduleRunState>,
}

impl SchedulerPersist {
    fn load(path: &PathBuf) -> Self {
        fs::read_to_string(path)
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default()
    }

    fn save(&self, path: &PathBuf) {
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let tmp = path.with_extension("json.tmp");
            if fs::write(&tmp, json).is_ok() {
                let _ = fs::rename(&tmp, path);
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScheduleRunView {
    pub run_id: String,
    pub status: Option<RunStatus>,
    pub exit_code: Option<u8>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScheduleInfo {
    pub name: String,
    pub cron: String,
    pub description: String,
    pub apps: Vec<String>,
    pub target: Option<String>,
    pub dry_run: bool,
    pub enabled: bool,
    pub catch_up: bool,
    pub next_run: Option<DateTime<Utc>>,
    pub last_fired_at: Option<DateTime<Utc>>,
    pub last_run: Option<ScheduleRunView>,
    pub skipped_missed: u64,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScheduleSnapshot {
    /// True when this process holds the scheduler leader lock.
    pub active: bool,
    pub started: bool,
    pub error: Option<String>,
    pub schedules: Vec<ScheduleInfo>,
}

pub struct Scheduler {
    state: StateStore,
    started: AtomicBool,
    leader: AtomicBool,
    lock_file: Mutex<Option<File>>,
    persist: Mutex<SchedulerPersist>,
    error: Mutex<Option<String>>,
}

impl Scheduler {
    pub fn new(state: StateStore) -> Self {
        let path = state.root().join("scheduler.json");
        let persist = SchedulerPersist::load(&path);
        Self {
            state,
            started: AtomicBool::new(false),
            leader: AtomicBool::new(false),
            lock_file: Mutex::new(None),
            persist: Mutex::new(persist),
            error: Mutex::new(None),
        }
    }

    fn persist_path(&self) -> PathBuf {
        self.state.root().join("scheduler.json")
    }

    /// Start the background scheduler loop (no-op if already started).
    pub fn start(self: &Arc<Self>, service: Arc<ActionService>) {
        if self.started.swap(true, Ordering::SeqCst) {
            return;
        }
        let sched = self.clone();
        tokio::spawn(async move {
            sched.run_loop(service).await;
        });
    }

    pub fn is_started(&self) -> bool {
        self.started.load(Ordering::SeqCst)
    }

    pub fn is_leader(&self) -> bool {
        self.leader.load(Ordering::SeqCst)
    }

    async fn run_loop(self: Arc<Self>, service: Arc<ActionService>) {
        loop {
            self.ensure_leader();
            if self.leader.load(Ordering::SeqCst) {
                self.tick(&service);
            }
            tokio::time::sleep(TICK).await;
        }
    }

    fn ensure_leader(&self) {
        if self.leader.load(Ordering::SeqCst) {
            return;
        }
        use fs2::FileExt;
        let dir = self.state.locks_dir();
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("scheduler.lock");
        let open = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&path);
        match open {
            Ok(mut file) => match file.try_lock_exclusive() {
                Ok(()) => {
                    let _ = file.set_len(0);
                    let _ = writeln!(file, "pid={} at={}", std::process::id(), Utc::now().to_rfc3339());
                    if let Ok(mut guard) = self.lock_file.lock() {
                        *guard = Some(file);
                    }
                    self.leader.store(true, Ordering::SeqCst);
                    if let Ok(mut err) = self.error.lock() {
                        *err = None;
                    }
                    eprintln!(
                        "bms scheduler: leader lock acquired ({})",
                        path.display()
                    );
                }
                Err(_) => {
                    if let Ok(mut err) = self.error.lock() {
                        if err.is_none() {
                            *err = Some(
                                "another bms serve holds the scheduler lock; scheduling is disabled here"
                                    .into(),
                            );
                        }
                    }
                }
            },
            Err(e) => {
                if let Ok(mut err) = self.error.lock() {
                    *err = Some(format!("cannot open scheduler lock {}: {e}", path.display()));
                }
            }
        }
    }

    fn tick(&self, service: &Arc<ActionService>) {
        let config = service.engine.config();
        let now = Utc::now();
        for (name, sched) in &config.schedules {
            if !sched.enabled {
                continue;
            }
            let Ok(cron) = parse_cron(&sched.cron) else {
                continue;
            };
            let last = self
                .persist
                .lock()
                .ok()
                .and_then(|p| p.schedules.get(name).and_then(|s| s.last_fired_at));
            let baseline = match last {
                Some(t) => t,
                None => {
                    // First observation of this schedule: anchor it at `now` so
                    // the next tick fires on the following occurrence instead
                    // of recomputing a future "next" every tick.
                    self.record_fired(name, now, "");
                    continue;
                }
            };
            let Some(next_due) = next_occurrence(&cron, baseline) else {
                continue;
            };
            if now < next_due {
                continue;
            }
            let late_by = now.signed_duration_since(next_due).num_seconds();
            let missed = late_by > MISSED_THRESHOLD_SECS;
            if missed && !sched.catch_up {
                self.record_skipped(name, now, sched, service);
                continue;
            }
            let params = serde_json::json!({
                "apps": sched.apps,
                "target": sched.target,
                "dry_run": sched.dry_run,
            });
            match service.spawn_action("backup.run", params) {
                Ok(run_id) => {
                    self.record_fired(name, now, &run_id);
                    eprintln!("bms scheduler: schedule '{name}' fired as run {run_id}");
                }
                Err(e) => {
                    // Avoid spinning on a persistent launch error: advance the
                    // schedule clock and remember the error for the UI.
                    self.record_fired(name, now, "");
                    eprintln!("bms scheduler: schedule '{name}' failed to start: {e}");
                }
            }
        }
    }

    fn record_fired(&self, name: &str, now: DateTime<Utc>, run_id: &str) {
        if let Ok(mut p) = self.persist.lock() {
            let entry = p.schedules.entry(name.to_string()).or_default();
            entry.last_fired_at = Some(now);
            if !run_id.is_empty() {
                entry.last_run_id = Some(run_id.to_string());
                entry.last_started_at = Some(now);
            }
            p.save(&self.persist_path());
        }
    }

    fn record_skipped(
        &self,
        name: &str,
        now: DateTime<Utc>,
        sched: &ScheduleConfig,
        _service: &Arc<ActionService>,
    ) {
        if let Ok(mut p) = self.persist.lock() {
            let entry = p.schedules.entry(name.to_string()).or_default();
            entry.last_fired_at = Some(now);
            entry.skipped_missed += 1;
            p.save(&self.persist_path());
        }
        eprintln!(
            "bms scheduler: skipped missed run of schedule '{name}' (catch_up disabled){}{}",
            if sched.apps.is_empty() { "" } else { " apps=" },
            sched.apps.join(",")
        );
    }

    /// Current schedules + computed next runs + last run status, for the UI.
    pub fn snapshot(&self, service: &ActionService) -> ScheduleSnapshot {
        let config = service.engine.config();
        let now = Utc::now();
        let persist = self
            .persist
            .lock()
            .map(|p| p.clone())
            .unwrap_or_default();
        let mut schedules = Vec::new();
        for (name, sched) in &config.schedules {
            let state_entry = persist.schedules.get(name).cloned().unwrap_or_default();
            let mut error = None;
            let (description, next_run) = match parse_cron(&sched.cron) {
                Ok(cron) => {
                    let desc = cron.describe();
                    let baseline = state_entry.last_fired_at.unwrap_or(now);
                    (desc, next_occurrence(&cron, baseline))
                }
                Err(e) => {
                    error = Some(e);
                    (String::new(), None)
                }
            };
            let last_run = state_entry.last_run_id.as_ref().and_then(|rid| {
                service.state().load_meta(rid).ok().map(|rec| ScheduleRunView {
                    run_id: rid.clone(),
                    status: Some(rec.status),
                    exit_code: rec.exit_code,
                    error: rec.error,
                })
            });
            schedules.push(ScheduleInfo {
                name: name.clone(),
                cron: sched.cron.clone(),
                description,
                apps: sched.apps.clone(),
                target: sched.target.clone(),
                dry_run: sched.dry_run,
                enabled: sched.enabled,
                catch_up: sched.catch_up,
                next_run: if sched.enabled { next_run } else { None },
                last_fired_at: state_entry.last_fired_at,
                last_run,
                skipped_missed: state_entry.skipped_missed,
                error,
            });
        }
        ScheduleSnapshot {
            active: self.is_started() && self.is_leader(),
            started: self.is_started(),
            error: self.error.lock().ok().and_then(|e| e.clone()),
            schedules,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn parses_five_and_six_field_expressions() {
        assert!(parse_cron("30 2 * * *").is_ok());
        assert!(parse_cron("*/5 * * * * *").is_ok());
        assert!(parse_cron("@daily").is_ok());
        assert!(parse_cron("not a cron").is_err());
        assert!(parse_cron("99 * * * *").is_err());
    }

    #[test]
    fn computes_next_occurrence_strictly_after() {
        let cron = parse_cron("30 2 * * *").unwrap();
        let after = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();
        let next = next_occurrence(&cron, after).unwrap();
        let local = next.with_timezone(&Local);
        assert_eq!(local.format("%H:%M:%S").to_string(), "02:30:00");
        assert!(next > after);
    }

    #[test]
    fn second_granularity_expression() {
        let cron = parse_cron("*/1 * * * * *").unwrap();
        let after = Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap();
        let next = next_occurrence(&cron, after).unwrap();
        assert_eq!(next.signed_duration_since(after).num_seconds(), 1);
    }
}
