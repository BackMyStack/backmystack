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
            },
            other => other.clone(),
        };

        let (argv, context, hook_env, timeout_secs) = match &expanded {
            HookSpec::Exec { argv, context, env: henv, timeout_secs } => {
                (argv.clone(), *context, henv.clone(), *timeout_secs)
            }
            _ => unreachable!("preset/shell already expanded"),
        };

        let mut vars = env.to_map();
        vars.extend(self.extra_env.clone());
        vars.extend(hook_env);

        let argv: Vec<String> = argv.iter().map(|a| substitute_vars(a, &vars)).collect();
        let description = spec.describe();
        log.event(
            "info",
            "hook",
            format!("[{}] {} started: {}", env.phase, env.app_id, argv.join(" ")),
        );

        let started = Instant::now();
        let timeout = Duration::from_secs(timeout_secs.unwrap_or(DEFAULT_TIMEOUT_SECS));

        let (success, exit_code, detail, output) = match context {
            ExecContext::Host => run_host(&argv, &vars, timeout, log).await,
            ExecContext::Container => run_container(&self.resolve_socket(), &argv, env, &vars, timeout, log).await,
        };
        let duration_ms = started.elapsed().as_millis() as u64;
        let outcome = HookOutcome {
            app_id: env.app_id.clone(),
            phase: env.phase.clone(),
            spec: description,
            success,
            exit_code,
            duration_ms,
            detail: detail.clone(),
            output_tail: tail(&output, 4000),
        };
        if success {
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
                    detail.clone().unwrap_or_else(|| format!("exit code {exit_code:?}"))
                ),
            );
        }
        Ok(outcome)
    }
}

/// Returns (success, exit_code, detail, combined_output).
async fn run_host(
    argv: &[String],
    vars: &BTreeMap<String, String>,
    timeout: Duration,
    log: &LogSink,
) -> (bool, Option<i32>, Option<String>, String) {
    if argv.is_empty() {
        return (false, None, Some("empty argv".into()), String::new());
    }
    let mut cmd = tokio::process::Command::new(&argv[0]);
    cmd.args(&argv[1..]);
    for (k, v) in vars {
        cmd.env(k, v);
    }
    cmd.stdin(std::process::Stdio::null());

    let fut = cmd.output();
    let output = match tokio::time::timeout(timeout, fut).await {
        Err(_) => {
            return (
                false,
                None,
                Some(format!("timed out after {}s", timeout.as_secs())),
                String::new(),
            )
        }
        Ok(Err(e)) => {
            return (false, None, Some(format!("spawn failed: {e}")), String::new());
        }
        Ok(Ok(out)) => out,
    };
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    log.line("hook", &combined);
    let code = output.status.code();
    let success = output.status.success();
    let detail = if success {
        None
    } else {
        Some(match code {
            Some(c) => format!("exit code {c}"),
            None => "terminated by signal".to_string(),
        })
    };
    (success, code, detail, combined)
}

async fn run_container(
    socket: &Option<PathBuf>,
    argv: &[String],
    env: &HookEnv,
    vars: &BTreeMap<String, String>,
    timeout: Duration,
    log: &LogSink,
) -> (bool, Option<i32>, Option<String>, String) {
    use bollard::exec::{CreateExecOptions, StartExecOptions, StartExecResults};
    use bollard::Docker;

    let Some(socket) = socket else {
        return (
            false,
            None,
            Some("container exec requested but no Docker/Podman socket is available".into()),
            String::new(),
        );
    };
    let container = match &env.container_id {
        Some(c) if !c.trim().is_empty() => c.clone(),
        _ => {
            return (
                false,
                None,
                Some("container exec requested but BACKMYSTACK_CONTAINER_ID is empty".into()),
                String::new(),
            );
        }
    };
    let docker = match Docker::connect_with_socket(
        &socket.to_string_lossy(),
        120,
        bollard::API_DEFAULT_VERSION,
    ) {
        Ok(d) => d,
        Err(e) => return (false, None, Some(format!("connect docker socket: {e}")), String::new()),
    };

    let exec_env: Vec<String> = vars.iter().map(|(k, v)| format!("{k}={v}")).collect();
    let config = CreateExecOptions {
        cmd: Some(argv.to_vec()),
        env: Some(exec_env),
        attach_stdout: Some(true),
        attach_stderr: Some(true),
        ..Default::default()
    };
    let exec = match docker.create_exec(&container, config).await {
        Ok(e) => e,
        Err(e) => return (false, None, Some(format!("create exec: {e}")), String::new()),
    };

    let result = async {
        let started = docker
            .start_exec(&exec.id, None::<StartExecOptions>)
            .await
            .map_err(|e| format!("start exec: {e}"))?;
        let mut output = String::new();
        if let StartExecResults::Attached { output: mut stream, .. } = started {
            while let Some(item) = stream.next().await {
                match item {
                    Ok(chunk) => output.push_str(&chunk.to_string()),
                    Err(e) => output.push_str(&format!("[stream error: {e}]\n")),
                }
            }
        }
        let inspect = docker
            .inspect_exec(&exec.id)
            .await
            .map_err(|e| format!("inspect exec: {e}"))?;
        Ok::<(String, Option<i64>), String>((output, inspect.exit_code))
    };

    match tokio::time::timeout(timeout, result).await {
        Err(_) => (
            false,
            None,
            Some(format!("timed out after {}s", timeout.as_secs())),
            String::new(),
        ),
        Ok(Err(e)) => (false, None, Some(e), String::new()),
        Ok(Ok((output, code))) => {
            log.line("hook", &output);
            let code = code.map(|c| c as i32);
            let success = code == Some(0);
            let detail = if success {
                None
            } else {
                Some(format!("exit code {code:?}"))
            };
            (success, code, detail, output)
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
