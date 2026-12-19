//! CLI definitions (clap) mapped thinly onto `ActionService`.

use crate::actions::{all_actions, ActionService};
use crate::config::Config;
use crate::engine::Engine;
use crate::error::{BmsError, Result};
use crate::state::StateStore;
use clap::{Args, Parser, Subcommand};
use serde_json::{json, Value};
use std::io::IsTerminal;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

#[derive(Parser, Debug)]
#[command(
    name = "backmystack",
    bin_name = "bms",
    version,
    about = "BackMyStack (bms): plugin-driven backups for Docker, Podman, Proxmox and AppStore OSes"
)]
pub struct Cli {
    /// Emit machine-readable JSON instead of human summaries.
    #[arg(long, global = true)]
    pub json: bool,
    /// Suppress streaming log output.
    #[arg(long, global = true)]
    pub quiet: bool,
    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Subcommand, Debug)]
pub enum Commands {
    /// Run a backup (all resolved apps, or the named apps).
    Backup(BackupArgs),
    /// Restore an app from a snapshot.
    Restore(RestoreArgs),
    /// Scan runtimes/host paths and resolve apps against plugins.
    Discover,
    /// Plugin management (list, lint).
    Plugin {
        #[command(subcommand)]
        cmd: PluginCmd,
    },
    /// Snapshot listing.
    Snapshots {
        #[command(subcommand)]
        cmd: SnapshotsCmd,
    },
    /// Abort an active run.
    Abort {
        /// Run id (ULID) to cancel.
        run_id: String,
    },
    /// Documentation helpers.
    Docs {
        #[command(subcommand)]
        cmd: DocsCmd,
    },
    /// Serve the single-page web view (a full peer to the CLI).
    Serve(ServeArgs),
    /// Install/uninstall backmystack as an OS service (systemd/launchd/Task Scheduler).
    Service {
        #[command(subcommand)]
        cmd: ServiceCmd,
    },
    /// Configuration helpers (restore bundled config.yaml + user plugins).
    Config {
        #[command(subcommand)]
        cmd: ConfigCmd,
    },
}

#[derive(Subcommand, Debug)]
pub enum ConfigCmd {
    /// Restore config.yaml and user plugins from a backup snapshot.
    Restore(ConfigRestoreArgs),
}

#[derive(Args, Debug)]
pub struct ConfigRestoreArgs {
    /// Target name to use (and keep as default after restore) for a fresh install.
    #[arg(long)]
    pub target_name: Option<String>,
    /// Target repository path/URI (required on a fresh install without targets).
    #[arg(long)]
    pub path: Option<String>,
    /// Target kind when prompting a target (default: restic).
    #[arg(long)]
    pub kind: Option<String>,
    /// Env var holding the restic password (default RESTIC_PASSWORD).
    #[arg(long)]
    pub password_env: Option<String>,
    /// File containing the restic password.
    #[arg(long)]
    pub password_file: Option<String>,
    /// Configuration snapshot id (default: latest config-bearing snapshot).
    #[arg(long)]
    pub snapshot: Option<String>,
    /// Confirm overwriting an existing configuration.
    #[arg(long)]
    pub yes: bool,
}

#[derive(Subcommand, Debug)]
pub enum ServiceCmd {
    /// Write the OS service definition, enable and start it.
    Install(ServiceArgs),
    /// Print the generated service definition without installing.
    Print(ServicePrintArgs),
    /// Show the service status.
    Status,
    /// Stop, disable and remove the service definition.
    Uninstall,
    /// Restart the installed service (e.g. after installing a new binary).
    Restart,
}

#[derive(Args, Debug)]
pub struct ServicePrintArgs {
    /// Bind address for `bms serve`.
    #[arg(long, default_value = "127.0.0.1")]
    pub bind: String,
    /// TCP port for `bms serve`.
    #[arg(long, default_value_t = 8787)]
    pub port: u16,
}

#[derive(Args, Debug)]
pub struct ServiceArgs {
    /// Bind address for `bms serve`.
    #[arg(long, default_value = "127.0.0.1")]
    pub bind: String,
    /// TCP port for `bms serve`.
    #[arg(long, default_value_t = 8787)]
    pub port: u16,
    /// Write the definition but do not enable/start it.
    #[arg(long)]
    pub no_start: bool,
    /// Install missing prerequisites (restic/rclone) via the OS package manager
    /// without prompting.
    #[arg(long)]
    pub install_deps: bool,
}

#[derive(Args, Debug)]
pub struct BackupArgs {
    /// Apps to back up (defaults to all resolved apps).
    pub apps: Vec<String>,
    /// Target name from config (defaults to default_target / the only target).
    #[arg(long)]
    pub target: Option<String>,
    /// Preview apps, hooks, paths and target without writing anything.
    #[arg(long)]
    pub dry_run: bool,
    /// Proceed despite breaking plugin upgrades (otherwise exit 8 until accepted).
    #[arg(long)]
    pub accept_plugin_upgrade: bool,
}

#[derive(Args, Debug)]
pub struct RestoreArgs {
    /// App id to restore.
    pub app: String,
    /// Snapshot id / run id (defaults to the latest snapshot).
    #[arg(long)]
    pub snapshot: Option<String>,
    /// Target name from config.
    #[arg(long)]
    pub target: Option<String>,
    /// Confirm destructive overwrites (skip the interactive prompt).
    #[arg(long)]
    pub yes: bool,
    /// Preview files, hooks and restore command without touching host paths.
    #[arg(long)]
    pub dry_run: bool,
    /// Skip checksum verification of the snapshot.
    #[arg(long)]
    pub skip_verify: bool,
}

#[derive(Subcommand, Debug)]
pub enum PluginCmd {
    /// List loaded plugins.
    List,
    /// Lint a plugin manifest file, or all loaded plugins.
    Lint {
        /// Path to a plugin.yaml (optional).
        path: Option<PathBuf>,
    },
}

#[derive(Subcommand, Debug)]
pub enum SnapshotsCmd {
    /// List snapshots on the target.
    List {
        #[arg(long)]
        target: Option<String>,
    },
}

#[derive(Subcommand, Debug)]
pub enum DocsCmd {
    /// Export VitePress action reference pages.
    Export {
        #[arg(long, default_value = "docs/reference/actions")]
        out: PathBuf,
    },
}

#[derive(Args, Debug)]
pub struct ServeArgs {
    /// Bind address.
    #[arg(long, default_value = "127.0.0.1")]
    pub bind: String,
    /// TCP port.
    #[arg(long, default_value_t = 8787)]
    pub port: u16,
}

/// Build the shared service from the environment config + state dirs.
pub fn build_service() -> Result<ActionService> {
    let config = Config::load()?;
    let state = StateStore::default_store();
    let engine = Arc::new(Engine::new(config, state)?);
    Ok(ActionService::new(engine))
}

pub async fn run() -> ExitCode {
    let cli = Cli::parse();
    init_tracing();

    let service = match build_service() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(e.exit_code());
        }
    };

    if let Commands::Service { cmd } = &cli.command {
        let result = match cmd {
            ServiceCmd::Install(args) => crate::service::resolved_binary().and_then(|bin| {
                crate::service::install(&bin, &args.bind, args.port, args.no_start, args.install_deps)
            }),
            ServiceCmd::Print(args) => crate::service::resolved_binary()
                .and_then(|bin| crate::service::print(&bin, &args.bind, args.port)),
            ServiceCmd::Status => crate::service::status(),
            ServiceCmd::Uninstall => crate::service::uninstall(),
            ServiceCmd::Restart => crate::service::restart(),
        };
        return match result {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::from(e.exit_code())
            }
        };
    }

    if let Commands::Serve(args) = &cli.command {
        return match crate::web::serve(service, &args.bind, args.port).await {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::from(e.exit_code())
            }
        };
    }

    if let Commands::Config { cmd } = &cli.command {
        let ConfigCmd::Restore(args) = cmd;
        return run_config_restore(&service, args, cli.json).await;
    }

    let (action_id, params) = match command_to_action(&cli.command) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::from(e.exit_code());
        }
    };

    let print_json = cli.json;
    let stream_logs = !cli.json && !cli.quiet;

    let printer = if stream_logs {
        let mut rx = service.state().subscribe();
        Some(tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(ev) => eprintln!("[{:<5}] {:<8} {}", ev.level, ev.kind, ev.message),
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(_) => break,
                }
            }
        }))
    } else {
        None
    };

    let result = service.execute(action_id, params).await;

    if let Some(handle) = printer {
        handle.abort();
    }

    match result {
        Ok(value) => {
            if print_json {
                println!("{}", serde_json::to_string_pretty(&value).unwrap_or_default());
            } else {
                print_human(action_id, &value);
            }
            let special = value
                .get("errors")
                .and_then(|e| e.as_u64())
                .filter(|n| *n > 0)
                .map(|_| 2u8)
                .unwrap_or(0);
            ExitCode::from(special)
        }
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::from(e.exit_code())
        }
    }
}

fn command_to_action(cmd: &Commands) -> Result<(&'static str, Value)> {
    match cmd {
        Commands::Backup(args) => Ok((
            "backup.run",
            json!({
                "apps": args.apps,
                "target": args.target,
                "dry_run": args.dry_run,
                "accept_plugin_upgrade": args.accept_plugin_upgrade,
            }),
        )),
        Commands::Restore(args) => {
            let mut yes = args.yes;
            if !yes && !args.dry_run {
                if std::io::stdin().is_terminal() {
                    eprintln!(
                        "Restore '{}' will overwrite host paths from snapshot {}. Continue? [y/N] ",
                        args.app,
                        args.snapshot.as_deref().unwrap_or("latest")
                    );
                    let mut answer = String::new();
                    std::io::stdin()
                        .read_line(&mut answer)
                        .map_err(BmsError::Io)?;
                    yes = matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes");
                    if !yes {
                        return Err(BmsError::Aborted("restore cancelled by user".into()));
                    }
                }
            }
            Ok((
                "restore.app",
                json!({
                    "app": args.app,
                    "snapshot": args.snapshot,
                    "target": args.target,
                    "yes": yes,
                    "dry_run": args.dry_run,
                    "skip_verify": args.skip_verify,
                }),
            ))
        }
        Commands::Discover => Ok(("discover.scan", json!({}))),
        Commands::Plugin { cmd } => match cmd {
            PluginCmd::List => Ok(("plugin.list", json!({}))),
            PluginCmd::Lint { path } => Ok((
                "plugin.lint",
                json!({ "path": path.as_ref().map(|p| p.to_string_lossy().to_string()) }),
            )),
        },
        Commands::Snapshots { cmd } => match cmd {
            SnapshotsCmd::List { target } => {
                Ok(("snapshots.list", json!({"target": target})))
            }
        },
        Commands::Abort { run_id } => Ok(("run.abort", json!({"run_id": run_id}))),
        Commands::Docs { cmd } => match cmd {
            DocsCmd::Export { out } => Ok((
                "docs.export",
                json!({"out": out.to_string_lossy().to_string()}),
            )),
        },
        Commands::Serve(_) => Err(BmsError::Config("serve is not an action".into())),
        Commands::Service { .. } => Err(BmsError::Config("service is not an action".into())),
        Commands::Config { .. } => Err(BmsError::Config("config is not an action".into())),
    }
}

async fn run_config_restore(
    service: &ActionService,
    args: &ConfigRestoreArgs,
    as_json: bool,
) -> ExitCode {
    let mut yes = args.yes;
    let existing = crate::configbundle::existing_user_config();
    let config = service.engine.config();

    // Build a prompted target for fresh installs / explicit --path usage.
    let prompted = if args.path.is_some() || args.target_name.is_some() {
        let Some(path) = args.path.clone().filter(|p| !p.trim().is_empty()) else {
            eprintln!("error: --path <repository> is required with --target-name");
            return ExitCode::from(2);
        };
        let name = args
            .target_name
            .clone()
            .unwrap_or_else(|| "restored".to_string());
        let mut options = std::collections::BTreeMap::new();
        if let Some(env) = &args.password_env {
            options.insert("password_env".to_string(), env.clone());
        }
        if let Some(file) = &args.password_file {
            options.insert("password_file".to_string(), file.clone());
        }
        Some(crate::engine::PromptTarget {
            name,
            kind: args.kind.clone().unwrap_or_else(|| "restic".to_string()),
            path,
            options,
            env: Default::default(),
        })
    } else {
        None
    };

    if prompted.is_none() && config.resolve_target(None).is_err() {
        eprintln!(
            "error: no target configured; on a fresh install pass --target-name <name> --path <repo> (e.g. --path /srv/backups/bms)"
        );
        return ExitCode::from(2);
    }

    if existing && !yes && std::io::stdin().is_terminal() {
        eprintln!(
            "Restore configuration from {} will overwrite config.yaml and user plugins (current config is backed up first). Continue? [y/N] ",
            args.snapshot.as_deref().unwrap_or("latest")
        );
        let mut answer = String::new();
        let _ = std::io::stdin().read_line(&mut answer);
        yes = matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes");
        if !yes {
            eprintln!("error: run aborted: restore cancelled by user");
            return ExitCode::from(130);
        }
    }

    let req = crate::engine::ConfigRestoreRequest {
        target: prompted,
        snapshot: args
            .snapshot
            .clone()
            .unwrap_or_else(|| "latest".to_string()),
        yes,
    };
    let outcome = service.restore_config(req).await;
    match outcome {
        Ok(out) => {
            if as_json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&out).unwrap_or_default()
                );
            } else {
                println!(
                    "Configuration restored from snapshot {}",
                    out.snapshot_id
                );
                println!("  target: {}", out.target);
                if let Some(kept) = &out.prompted_target_kept {
                    println!("  kept prompted target '{kept}' as default target");
                }
                println!(
                    "  user plugins restored: {}",
                    if out.plugins_restored.is_empty() {
                        "(none)".to_string()
                    } else {
                        out.plugins_restored.join(", ")
                    }
                );
                println!("  verified files: {}", out.verified_files);
                if let Some(pre) = &out.pre_restore_config_snapshot {
                    println!("  previous configuration backed up as snapshot: {pre}");
                }
                println!("  note: a running bms serve reloads config and plugins automatically");
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::from(e.exit_code())
        }
    }
}

fn print_human(action_id: &str, value: &Value) {
    match action_id {
        "backup.run" => {
            if value.get("snapshot_path").is_some() && value.get("snapshot").is_none() {
                // Dry-run plan.
                println!(
                    "Dry-run plan (target: {} [{}])",
                    value["target"].as_str().unwrap_or("?"),
                    value["target_kind"].as_str().unwrap_or("?")
                );
                println!("  host: {}", value["host_id"].as_str().unwrap_or("?"));
                println!(
                    "  snapshot: {} -> {}",
                    value["snapshot_id"].as_str().unwrap_or("?"),
                    value["snapshot_path"].as_str().unwrap_or("?")
                );
                for app in value["apps"].as_array().cloned().unwrap_or_default() {
                    println!(
                        "  app {} (plugin {})",
                        app["app_id"].as_str().unwrap_or("?"),
                        app["plugin"].as_str().unwrap_or("?")
                    );
                    for p in app["include_paths"].as_array().cloned().unwrap_or_default() {
                        println!("    include: {}", p.as_str().unwrap_or(""));
                    }
                    for p in app["exclude_paths"].as_array().cloned().unwrap_or_default() {
                        println!("    exclude: {}", p.as_str().unwrap_or(""));
                    }
                    for h in app["pre_backup"].as_array().cloned().unwrap_or_default() {
                        println!("    pre_backup: {}", h.as_str().unwrap_or(""));
                    }
                    for h in app["post_backup"].as_array().cloned().unwrap_or_default() {
                        println!("    post_backup: {}", h.as_str().unwrap_or(""));
                    }
                }
                print_unmapped(value);
            } else {
                println!(
                    "Backup complete: snapshot {} ({})",
                    value["snapshot"]["snapshot_id"].as_str().unwrap_or("?"),
                    value["snapshot"]["backend"].as_str().unwrap_or("?")
                );
                println!(
                    "  location: {}",
                    value["snapshot"]["location"].as_str().unwrap_or("?")
                );
                println!(
                    "  files: {} ({} bytes)",
                    value["snapshot"]["files"], value["snapshot"]["bytes"]
                );
                print_unmapped(value);
            }
        }
        "restore.app" => {
            if value.get("files").is_some() && value.get("files_restored").is_none() {
                println!(
                    "Restore dry-run: app '{}' from snapshot {} (target {})",
                    value["app"].as_str().unwrap_or("?"),
                    value["snapshot"]["id"].as_str().unwrap_or("?"),
                    value["target"].as_str().unwrap_or("?")
                );
                println!(
                    "  checksums verified: {} file(s)",
                    value["verified_files"]
                );
                for f in value["files"].as_array().cloned().unwrap_or_default() {
                    println!(
                        "  {} {} -> {}",
                        f["action"].as_str().unwrap_or("?"),
                        f["source"].as_str().unwrap_or("?"),
                        f["destination"].as_str().unwrap_or("?")
                    );
                }
                for h in value["pre_restore"].as_array().cloned().unwrap_or_default() {
                    println!("  pre_restore: {}", h.as_str().unwrap_or(""));
                }
                if let Some(cmd) = value.get("restore_command").and_then(|c| c.as_array()) {
                    let parts: Vec<String> = cmd
                        .iter()
                        .map(|c| c.as_str().unwrap_or("").to_string())
                        .collect();
                    println!(
                        "  restore command ({}): {}",
                        value["restore_command_context"].as_str().unwrap_or("?"),
                        parts.join(" ")
                    );
                }
                for h in value["post_restore"].as_array().cloned().unwrap_or_default() {
                    println!("  post_restore: {}", h.as_str().unwrap_or(""));
                }
            } else {
                println!(
                    "Restore complete: app '{}' from snapshot {}",
                    value["app"].as_str().unwrap_or("?"),
                    value["snapshot"]["id"].as_str().unwrap_or("?")
                );
                println!(
                    "  files restored: {} ({} bytes); verified {} file(s); plugin restore command ran: {}",
                    value["files_restored"],
                    value["bytes_restored"],
                    value["verified_files"],
                    value["restore_command_ran"]
                );
            }
        }
        "discover.scan" => {
            println!("Host: {}", value["host_id"].as_str().unwrap_or("?"));
            println!("Discovered entities: {}", value["entities"].as_array().map(|a| a.len()).unwrap_or(0));
            for app in value["apps"].as_array().cloned().unwrap_or_default() {
                println!(
                    "  app {} (plugin {})",
                    app["app_id"].as_str().unwrap_or("?"),
                    app["plugin"]["id"].as_str().unwrap_or("?")
                );
                for p in app["include_paths"].as_array().cloned().unwrap_or_default() {
                    println!("    include: {}", p.as_str().unwrap_or(""));
                }
                for p in app["exclude_paths"].as_array().cloned().unwrap_or_default() {
                    println!("    exclude: {}", p.as_str().unwrap_or(""));
                }
            }
            print_unmapped(value);
        }
        "plugin.lint" => {
            for report in value["reports"].as_array().cloned().unwrap_or_default() {
                let name = report["plugin"].as_str().unwrap_or("<unknown>");
                let issues = report["issues"].as_array().cloned().unwrap_or_default();
                if issues.is_empty() {
                    println!("ok   {name}");
                }
                for issue in issues {
                    println!(
                        "{:<5} {}: {}",
                        issue["severity"].as_str().unwrap_or("?"),
                        name,
                        issue["message"].as_str().unwrap_or("")
                    );
                }
            }
            println!(
                "{} error(s), {} warning(s)",
                value["errors"], value["warnings"]
            );
        }
        "plugin.list" => {
            for p in value["plugins"].as_array().cloned().unwrap_or_default() {
                println!(
                    "{:<14} {:<12} v{:<8} restore={}  {}",
                    p["id"].as_str().unwrap_or("?"),
                    p["name"].as_str().unwrap_or("?"),
                    p["version"].as_str().unwrap_or("-"),
                    p["has_restore"].as_bool().unwrap_or(false),
                    p["source"].as_str().unwrap_or("built-in")
                );
            }
        }
        "snapshots.list" => {
            let snaps = value["snapshots"].as_array().cloned().unwrap_or_default();
            if snaps.is_empty() {
                println!("No snapshots on target '{}'", value["target"].as_str().unwrap_or("?"));
            }
            for s in snaps {
                println!(
                    "{}  [{}]  host={}  apps=[{}]  {}",
                    s["id"].as_str().unwrap_or("?"),
                    s["backend"].as_str().unwrap_or("?"),
                    s["host_id"].as_str().unwrap_or("?"),
                    s["apps"]
                        .as_array()
                        .map(|a| a
                            .iter()
                            .filter_map(|v| v.as_str())
                            .collect::<Vec<_>>()
                            .join(","))
                        .unwrap_or_default(),
                    s["location"].as_str().unwrap_or("")
                );
            }
        }
        "run.abort" => {
            println!("Aborted run {}", value["run_id"].as_str().unwrap_or("?"));
        }
        "docs.export" => {
            println!(
                "Exported {} file(s) to {}",
                value["files"].as_array().map(|a| a.len()).unwrap_or(0),
                value["out"].as_str().unwrap_or("?")
            );
        }
        _ => println!("{}", serde_json::to_string_pretty(value).unwrap_or_default()),
    }
}

fn print_unmapped(value: &Value) {
    for w in value["unmapped"].as_array().cloned().unwrap_or_default() {
        println!(
            "  warning: unmapped {} '{}': {}",
            w["runtime"].as_str().unwrap_or("?"),
            w["entity"].as_str().unwrap_or("?"),
            w["message"].as_str().unwrap_or("")
        );
    }
}

/// List the action registry (used by `--help`-like introspection and tests).
pub fn action_ids() -> Vec<&'static str> {
    all_actions().iter().map(|a| a.id).collect()
}

fn init_tracing() {
    let filter = std::env::var("BACKMYSTACK_LOG").unwrap_or_else(|_| "warn".to_string());
    let _ = tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::new(filter))
        .with_writer(std::io::stderr)
        .with_target(false)
        .try_init();
}
