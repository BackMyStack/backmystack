//! Host tool detection for user guidance (`bms doctor`, UI status, service install).

use crate::error::{BmsError, Result};
use serde::{Deserialize, Serialize};
use std::process::Command;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ToolInfo {
    pub found: bool,
    pub path: Option<String>,
    pub version: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ToolsStatus {
    /// Required for restic backups/restores.
    pub restic: ToolInfo,
    /// Required only for `rclone:` repository targets.
    pub rclone: ToolInfo,
    /// Optional (legacy rsync targets).
    pub rsync: ToolInfo,
    /// Optional (Docker/Podman discovery).
    pub docker: ToolInfo,
}

/// Extract a concise version token from a tool's version output, e.g.
/// `restic 0.19.1 compiled with...` -> `0.19.1`, `rclone v1.76.0-DEV` -> `1.76.0-DEV`.
pub fn short_version(raw: &str) -> String {
    raw.split_whitespace()
        .map(|tok| tok.trim_matches(|c: char| matches!(c, ',' | ';' | '(' | ')' | ':')))
        .find(|tok| {
            let stripped = tok.strip_prefix('v').or_else(|| tok.strip_prefix('V')).unwrap_or(tok);
            stripped.chars().next().map(|c| c.is_ascii_digit()).unwrap_or(false)
                && stripped.contains('.')
        })
        .map(|tok| {
            tok.strip_prefix('v')
                .or_else(|| tok.strip_prefix('V'))
                .unwrap_or(tok)
                .to_string()
        })
        .unwrap_or_else(|| raw.trim().to_string())
}

fn probe(binary: &str, version_args: &[&str]) -> ToolInfo {
    let Some(path) = find_in_path(binary) else {
        return ToolInfo::default();
    };
    let version = std::process::Command::new(&path)
        .args(version_args)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| {
            let text = if o.stdout.is_empty() {
                String::from_utf8_lossy(&o.stderr).to_string()
            } else {
                String::from_utf8_lossy(&o.stdout).to_string()
            };
            text.lines().next().map(|l| short_version(l.trim()))
        });
    ToolInfo {
        found: true,
        path: Some(path),
        version,
    }
}

fn find_in_path(program: &str) -> Option<String> {
    let path = std::env::var("PATH").ok()?;
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(program);
        if candidate.is_file() {
            return Some(candidate.to_string_lossy().to_string());
        }
    }
    None
}

pub fn detect_tools() -> ToolsStatus {
    ToolsStatus {
        restic: probe("restic", &["version"]),
        rclone: probe("rclone", &["version"]),
        rsync: probe("rsync", &["--version"]),
        docker: probe("docker", &["--version"]),
    }
}

/// Print human-readable warnings when required tools are missing.
pub fn print_missing_warnings(tools: &ToolsStatus) {
    if !tools.restic.found {
        eprintln!(
            "warning: 'restic' was not found in PATH; backups/restores need it (e.g. `sudo pacman -S restic`, `sudo apt install restic`, `brew install restic`)."
        );
    }
    if !tools.rclone.found {
        eprintln!(
            "note: 'rclone' was not found in PATH; install it only if you use `rclone:` targets (WebDAV/Drive/etc.)."
        );
    }
}

/// Package-manager command that installs `restic` (required) and `rclone`
/// (optional, for rclone: targets). Returns argv, e.g. `["sudo", "pacman", ...]`.
pub fn install_command_for_os() -> Option<Vec<String>> {
    let has = |bin: &str| find_in_path(bin).is_some();
    #[cfg(target_os = "macos")]
    {
        if has("brew") {
            return Some(vec![
                "brew".into(),
                "install".into(),
                "restic".into(),
                "rclone".into(),
            ]);
        }
        return None;
    }
    #[cfg(target_os = "windows")]
    {
        if has("winget") {
            return Some(vec![
                "winget".into(),
                "install".into(),
                "--accept-source-agreements".into(),
                "--accept-package-agreements".into(),
                "restic.restic".into(),
                "Rclone.Rclone".into(),
            ]);
        }
        return None;
    }
    #[cfg(target_os = "linux")]
    {
        let sudo = |args: Vec<&str>| -> Vec<String> {
            let mut v: Vec<String> = Vec::new();
            if has("sudo") {
                v.push("sudo".to_string());
            }
            v.extend(args.into_iter().map(String::from));
            v
        };
        if has("pacman") {
            return Some(sudo(vec!["pacman", "-S", "--needed", "--noconfirm", "restic", "rclone"]));
        }
        if has("apt-get") {
            return Some(sudo(vec!["apt-get", "install", "-y", "restic", "rclone"]));
        }
        if has("dnf") {
            return Some(sudo(vec!["dnf", "install", "-y", "restic", "rclone"]));
        }
        if has("zypper") {
            return Some(sudo(vec!["zypper", "--non-interactive", "install", "restic", "rclone"]));
        }
        if has("apk") {
            return Some(sudo(vec!["apk", "add", "restic", "rclone"]));
        }
        return None;
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        None
    }
}

/// Ensure required prerequisites are installed. Installs `restic`/`rclone` via
/// the OS package manager when allowed (`--install-deps` or interactive yes).
pub fn ensure_prerequisites(install_deps: bool) -> Result<()> {
    let tools = detect_tools();
    if !tools.restic.found {
        let cmd = install_command_for_os();
        let install_now = if install_deps {
            true
        } else if is_interactive() {
            match &cmd {
                Some(argv) => prompt_yes(&format!(
                    "'restic' is required for backups/restores and was not found. Install it now with `{}` (also installs rclone)? [Y/n] ",
                    argv.join(" ")
                )),
                None => {
                    return Err(BmsError::Config(
                        "restic is required but not found in PATH and no supported package manager was detected. Install restic manually (https://restic.net) and rerun.".into(),
                    ))
                }
            }
        } else {
            false
        };
        if !install_now {
            return Err(BmsError::Config(
                "restic is required but not found in PATH; install it (e.g. `sudo pacman -S restic`) or rerun with `--install-deps`".into(),
            ));
        }
        let Some(argv) = cmd else {
            return Err(BmsError::Config(
                "restic is required but not found in PATH and no supported package manager was detected; install it manually".into(),
            ));
        };
        eprintln!("bms: installing prerequisites: {}", argv.join(" "));
        let status = Command::new(&argv[0])
            .args(&argv[1..])
            .status()
            .map_err(|e| BmsError::Config(format!("failed to run package manager: {e}")))?;
        if !status.success() {
            return Err(BmsError::Config(
                "prerequisite installation failed; install restic manually and rerun".into(),
            ));
        }
        let after = detect_tools();
        if !after.restic.found {
            return Err(BmsError::Config(
                "restic still not found in PATH after installation; open a new shell or install manually".into(),
            ));
        }
    }
    let tools_after = detect_tools();
    if !tools_after.rclone.found {
        if let Some(argv) = install_command_for_os() {
            eprintln!(
                "note: 'rclone' is not installed (only needed for rclone: targets). Install it with: {}",
                argv.join(" ")
            );
        }
    }
    Ok(())
}

fn is_interactive() -> bool {
    use std::io::IsTerminal;
    std::io::stdin().is_terminal() && std::io::stdout().is_terminal()
}

fn prompt_yes(question: &str) -> bool {
    eprint!("{question}");
    let mut answer = String::new();
    if std::io::stdin().read_line(&mut answer).is_err() {
        return false;
    }
    let trimmed = answer.trim().to_ascii_lowercase();
    trimmed.is_empty() || trimmed == "y" || trimmed == "yes"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_version_extracts_concise_tokens() {
        assert_eq!(
            short_version("restic 0.19.1 compiled with go1.26.4-X:nodwarf5 on linux/amd64"),
            "0.19.1"
        );
        assert_eq!(short_version("rclone v1.76.0-DEV"), "1.76.0-DEV");
        assert_eq!(
            short_version("rsync  version 3.5.1-g04355d27  protocol version 33"),
            "3.5.1-g04355d27"
        );
        assert_eq!(short_version("Docker version 29.8.2, build 7fc2dff9bc"), "29.8.2");
    }

    #[test]
    fn missing_binary_reports_not_found() {
        let info = probe("definitely-not-a-real-tool-xyz", &["--version"]);
        assert!(!info.found);
        assert!(info.path.is_none());
    }
}
