//! Hook execution: host processes (tokio::process) and container exec (bollard).

use super::{substitute_vars, tail, HookEnv, HookOutcome, HookRunner};
use crate::error::{BmsError, Result};
use crate::plugin::{presets, ExecContext, HookSpec};
use crate::state::LogSink;
use async_trait::async_trait;
use futures::StreamExt;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

const DEFAULT_TIMEOUT_SECS: u64 = 600;

pub struct DefaultHookRunner {
    /// Socket used for container exec.
    docker_socket: Option<PathBuf>,
    /// Extra environment (from config) merged into every hook.
    extra_env: BTreeMap<String, String>,
}

impl DefaultHookRunner {
    pub fn new(docker_socket: Option<PathBuf>, extra_env: BTreeMap<String, String>) -> Self {
        Self { docker_socket, extra_env }
    }

    fn resolve_socket(&self) -> Option<PathBuf> {
        if let Ok(s) = std::env::var("BACKMYSTACK_DOCKER_SOCKET") {
            if !s.trim().is_empty() {
                let p = PathBuf::from(s);
                return if p.exists() { Some(p) } else { None };
            }
        }
        if let Some(p) = &self.docker_socket {
            if p.exists() {
                return Some(p.clone());
            }
        }
        for candidate in ["/var/run/docker.sock", "/run/podman/podman.sock"] {
            let p = PathBuf::from(candidate);
            if p.exists() {
                return Some(p);
            }
        }
        None
    }
}

/// Raw result of one hook process.
struct RunResult {
    success: bool,
    exit_code: Option<i32>,
    detail: Option<String>,
    combined: String,
    stdout: String,
    stderr: String,
}

impl RunResult {
    fn fail(detail: impl Into<String>) -> Self {
        Self {
            success: false,
            exit_code: None,
            detail: Some(detail.into()),
            combined: String::new(),
            stdout: String::new(),
            stderr: String::new(),
        }
    }
}

#[async_trait]
impl HookRunner for DefaultHookRunner {
    async fn run(&self, spec: &HookSpec, env: &HookEnv, log: &LogSink) -> Result<HookOutcome> {
        // Expand presets & shells into a concrete exec spec.
        let expanded = match spec {
            HookSpec::Preset { name, options } => presets::expand_preset(*name, options)?,
            HookSpec::Shell { script, context, timeout_secs } => HookSpec::Exec {
                argv: vec!["sh".into(), "-c".into(), script.clone()],
                context: *context,
                env: BTreeMap::new(),
                timeout_secs: *timeout_secs,
                stdout_file: None,
                stdin_file: None,
            },
            other => other.clone(),
        };

        let (argv, context, hook_env, timeout_secs, raw_stdout_file, raw_stdin_file) =
            match &expanded {
                HookSpec::Exec {
                    argv,
                    context,
                    env: henv,
                    timeout_secs,
                    stdout_file,
                    stdin_file,
                } => (
                    argv.clone(),
                    *context,
                    henv.clone(),
                    *timeout_secs,
                    stdout_file.clone(),
                    stdin_file.clone(),
                ),
                _ => unreachable!("preset/shell already expanded"),
            };

        let mut vars = env.to_map();
        vars.extend(self.extra_env.clone());
        vars.extend(hook_env);

        let argv: Vec<String> = argv.iter().map(|a| substitute_vars(a, &vars)).collect();
        let stdout_file = raw_stdout_file.map(|p| substitute_vars(&p, &vars));
        let stdin_file = raw_stdin_file.map(|p| substitute_vars(&p, &vars));
        let description = spec.describe();
        log.event(
            "info",
            "hook",
            format!("[{}] {} started: {}", env.phase, env.app_id, argv.join(" ")),
        );

        let started = Instant::now();
        let timeout = Duration::from_secs(timeout_secs.unwrap_or(DEFAULT_TIMEOUT_SECS));
        let capture_stdout = stdout_file.is_some();

        let mut result = match context {
            ExecContext::Host => {
                run_host(&argv, &vars, stdin_file.as_deref(), timeout, log, capture_stdout).await
            }
            ExecContext::Container => {
                run_container(
                    &self.resolve_socket(),
                    &argv,
                    env,
                    &vars,
                    stdin_file.as_deref(),
                    timeout,
                    log,
                    capture_stdout,
                )
                .await
            }
        };

        // Write captured stdout to its host artifact path (e.g. DB dumps).
        if result.success {
            if let (Some(dest), Some(file)) = (&stdout_file, Some(&result.stdout)) {
                match write_artifact(dest, file.as_bytes()) {
                    Ok(()) => {
                        log.event(
                            "info",
                            "hook",
                            format!(
                                "[{}] {} captured {} bytes -> {}",
                                env.phase,
                                env.app_id,
                                file.len(),
                                dest
                            ),
                        );
                    }
                    Err(e) => {
                        result.success = false;
                        result.detail = Some(format!("write artifact '{dest}': {e}"));
                    }
                }
            }
        }

        let duration_ms = started.elapsed().as_millis() as u64;
        let outcome = HookOutcome {
            app_id: env.app_id.clone(),
            phase: env.phase.clone(),
            spec: description,
            success: result.success,
            exit_code: result.exit_code,
            duration_ms,
            detail: result.detail.clone(),
            output_tail: tail(&result.combined, 4000),
        };
        if result.success {
            log.event(
                "info",
                "hook",
                format!("[{}] {} ok ({} ms)", env.phase, env.app_id, duration_ms),
            );
        } else {
            log.event(
                "error",
                "hook",
                format!(
                    "[{}] {} failed: {}",
                    env.phase,
                    env.app_id,
                    result
                        .detail
                        .clone()
                        .unwrap_or_else(|| format!("exit code {:?}", result.exit_code))
                ),
            );
        }
        Ok(outcome)
    }
}

fn write_artifact(dest: &str, bytes: &[u8]) -> std::io::Result<()> {
    let path = PathBuf::from(dest);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&path, bytes)
}

fn check_exit(status: &std::process::ExitStatus, stdout: String, stderr: String) -> RunResult {
    let code = status.code();
    let success = status.success();
    let detail = if success {
        None
    } else {
        Some(match code {
            Some(c) => format!("exit code {c}"),
            None => "terminated by signal".to_string(),
        })
    };
    let combined = format!("{stdout}{stderr}");
    RunResult {
        success,
        exit_code: code,
        detail,
        combined,
        stdout,
        stderr,
    }
}

async fn run_host(
    argv: &[String],
    vars: &BTreeMap<String, String>,
    stdin_file: Option<&str>,
    timeout: Duration,
    log: &LogSink,
    capture_stdout: bool,
) -> RunResult {
    if argv.is_empty() {
        return RunResult::fail("empty argv");
    }
    let mut cmd = tokio::process::Command::new(&argv[0]);
    cmd.args(&argv[1..]);
    for (k, v) in vars {
        cmd.env(k, v);
    }
    if let Some(path) = stdin_file {
        match std::fs::File::open(path) {
            Ok(file) => {
                cmd.stdin(std::process::Stdio::from(file));
            }
            Err(e) => return RunResult::fail(format!("open stdin_file '{path}': {e}")),
        }
    } else {
        cmd.stdin(std::process::Stdio::null());
    }

    let output = match tokio::time::timeout(timeout, cmd.output()).await {
        Err(_) => {
            return RunResult::fail(format!("timed out after {}s", timeout.as_secs()));
        }
        Ok(Err(e)) => return RunResult::fail(format!("spawn failed: {e}")),
        Ok(Ok(out)) => out,
    };

    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    let result = check_exit(&output.status, stdout, stderr);

    if capture_stdout {
        // Avoid dumping large artifacts into the run log; log stderr only.
        log.line("hook", &result.stderr);
    } else {
        log.line("hook", &result.combined);
    }
    result
}

async fn run_container(
    socket: &Option<PathBuf>,
    argv: &[String],
    env: &HookEnv,
    vars: &BTreeMap<String, String>,
    stdin_file: Option<&str>,
    timeout: Duration,
    log: &LogSink,
    capture_stdout: bool,
) -> RunResult {
    use bollard::exec::{CreateExecOptions, StartExecOptions, StartExecResults};
    use bollard::Docker;

    let Some(socket) = socket else {
        return RunResult::fail(
            "container exec requested but no Docker/Podman socket is available",
        );
    };
    let container = match &env.container_id {
        Some(c) if !c.trim().is_empty() => c.clone(),
        _ => {
            return RunResult::fail(
                "container exec requested but BACKMYSTACK_CONTAINER_ID is empty",
            );
        }
    };
    let docker = match Docker::connect_with_socket(
        &socket.to_string_lossy(),
        120,
        bollard::API_DEFAULT_VERSION,
    ) {
        Ok(d) => d,
        Err(e) => return RunResult::fail(format!("connect docker socket: {e}")),
    };

    let stdin_bytes: Option<Vec<u8>> = match stdin_file {
        Some(path) => match std::fs::read(path) {
            Ok(bytes) => Some(bytes),
            Err(e) => return RunResult::fail(format!("open stdin_file '{path}': {e}")),
        },
        None => None,
    };

    let exec_env: Vec<String> = vars.iter().map(|(k, v)| format!("{k}={v}")).collect();
    let config = CreateExecOptions {
        cmd: Some(argv.to_vec()),
        env: Some(exec_env),
        attach_stdin: Some(stdin_bytes.is_some()),
        attach_stdout: Some(true),
        attach_stderr: Some(true),
        ..Default::default()
    };
    let exec = match docker.create_exec(&container, config).await {
        Ok(e) => e,
        Err(e) => return RunResult::fail(format!("create exec: {e}")),
    };

    let result = async {
        let started = docker
            .start_exec(&exec.id, None::<StartExecOptions>)
            .await
            .map_err(|e| format!("start exec: {e}"))?;
        let mut stdout = String::new();
        let mut stderr = String::new();
        if let StartExecResults::Attached {
            output: mut stream,
            input: mut stdin,
        } = started
        {
            let write_stdin = async {
                use tokio::io::AsyncWriteExt;
                if let Some(bytes) = &stdin_bytes {
                    stdin
                        .write_all(bytes)
                        .await
                        .map_err(|e| format!("write stdin: {e}"))?;
                }
                let _ = stdin.shutdown().await;
                Ok::<(), String>(())
            };
            let read_output = async {
                let mut out = String::new();
                let mut err = String::new();
                while let Some(item) = stream.next().await {
                    match item {
                        Ok(chunk) => {
                            let is_stdout = matches!(
                                &chunk,
                                bollard::container::LogOutput::StdOut { .. }
                                    | bollard::container::LogOutput::Console { .. }
                            );
                            let text = chunk.to_string();
                            if is_stdout {
                                out.push_str(&text);
                            } else {
                                err.push_str(&text);
                            }
                        }
                        Err(e) => err.push_str(&format!("[stream error: {e}]\n")),
                    }
                }
                Ok::<(String, String), String>((out, err))
            };
            let (w, r) = tokio::join!(write_stdin, read_output);
            w?;
            let (out, err) = r?;
            stdout = out;
            stderr = err;
        }
        let inspect = docker
            .inspect_exec(&exec.id)
            .await
            .map_err(|e| format!("inspect exec: {e}"))?;
        let code = inspect.exit_code.map(|c| c as i32);
        let success = code == Some(0);
        let detail = if success {
            None
        } else {
            Some(format!("exit code {code:?}"))
        };
        let combined = format!("{stdout}{stderr}");
        Ok::<RunResult, String>(RunResult {
            success,
            exit_code: code,
            detail,
            combined,
            stdout,
            stderr,
        })
    };

    match tokio::time::timeout(timeout, result).await {
        Err(_) => RunResult::fail(format!("timed out after {}s", timeout.as_secs())),
        Ok(Err(e)) => RunResult::fail(e),
        Ok(Ok(result)) => {
            if capture_stdout {
                log.line("hook", &result.stderr);
            } else {
                log.line("hook", &result.combined);
            }
            result
        }
    }
}

/// Helper for the engine to turn hook execution errors into BmsError variants.
pub fn hook_error(phase: &str, app: &str, detail: String) -> BmsError {
    match phase {
        "pre_backup" | "pre_restore" => BmsError::PreHookFailed { app: app.to_string(), detail },
        _ => BmsError::PostHookFailed { app: app.to_string(), detail },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::StateStore;

    fn test_env(tmp: &std::path::Path) -> (HookEnv, LogSink) {
        let state = StateStore::new(tmp.join("state"));
        let log = state.log_sink("test-run");
        let env = HookEnv {
            run_id: "test-run".into(),
            app_id: "demo".into(),
            phase: "pre_backup".into(),
            stage_dir: tmp.join("stage"),
            container_id: None,
            dry_run: false,
        };
        (env, log)
    }

    #[tokio::test]
    async fn host_hook_stdout_file_and_stdin_file() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("stage/dumps")).unwrap();
        std::fs::write(tmp.path().join("stage/secret.txt"), "SECRET-ARTIFACT").unwrap();
        let (env, log) = test_env(tmp.path());
        let runner = DefaultHookRunner::new(None, BTreeMap::new());

        // stdout_file capture
        let spec = HookSpec::Exec {
            argv: vec![
                "sh".into(),
                "-c".into(),
                "cat \"$BACKMYSTACK_STAGE_DIR/secret.txt\"".into(),
            ],
            context: ExecContext::Host,
            env: BTreeMap::new(),
            timeout_secs: None,
            stdout_file: Some("$BACKMYSTACK_STAGE_DIR/dumps/out.sql".into()),
            stdin_file: None,
        };
        let outcome = runner.run(&spec, &env, &log).await.unwrap();
        assert!(outcome.success, "{:?}", outcome.detail);
        let dump_path = tmp.path().join("stage/dumps/out.sql");
        assert_eq!(std::fs::read_to_string(&dump_path).unwrap(), "SECRET-ARTIFACT");
        // Artifact content must not be dumped into the event log.
        let events = std::fs::read_to_string(tmp.path().join("state/runs/test-run/events.jsonl")).unwrap();
        assert!(!events.contains("SECRET-ARTIFACT"));

        // stdin_file feed + stdout_file capture (copy through cat)
        let spec2 = HookSpec::Exec {
            argv: vec!["sh".into(), "-c".into(), "cat".into()],
            context: ExecContext::Host,
            env: BTreeMap::new(),
            timeout_secs: None,
            stdout_file: Some("$BACKMYSTACK_STAGE_DIR/dumps/copy.sql".into()),
            stdin_file: Some("$BACKMYSTACK_STAGE_DIR/dumps/out.sql".into()),
        };
        let outcome2 = runner.run(&spec2, &env, &log).await.unwrap();
        assert!(outcome2.success, "{:?}", outcome2.detail);
        assert_eq!(
            std::fs::read_to_string(tmp.path().join("stage/dumps/copy.sql")).unwrap(),
            "SECRET-ARTIFACT"
        );
    }
}
