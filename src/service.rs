//! OS service installation for `bms serve` (the in-app scheduler and web UI):
//! systemd user unit on Linux, LaunchAgent on macOS, Task Scheduler on Windows.

use crate::error::{BmsError, Result};
use std::path::{Path, PathBuf};
use std::process::Command;

pub const SERVICE_NAME: &str = "backmystack";
pub const LAUNCHD_LABEL: &str = "com.backmystack.serve";
pub const WINDOWS_TASK: &str = "BackMyStack";

fn quote_if_needed(value: &str) -> String {
    if value.contains(' ') || value.contains('"') {
        format!("\"{}\"", value.replace('"', "\\\""))
    } else {
        value.to_string()
    }
}

/// systemd user unit for `bms serve`.
pub fn render_systemd_unit(bin: &Path, bind: &str, port: u16) -> String {
    let exec = format!("{} serve --bind {} --port {}", quote_if_needed(&bin.to_string_lossy()), bind, port);
    format!(
        "[Unit]\n\
         Description=BackMyStack (bms) backup service and web view\n\
         Documentation=https://github.com/BackMyStack/backmystack\n\
         After=network-online.target\n\
         Wants=network-online.target\n\
         \n\
         [Service]\n\
         Type=simple\n\
         ExecStart={exec}\n\
         ExecReload=/bin/kill -HUP $MAINPID\n\
         Restart=on-failure\n\
         RestartSec=5\n\
         Environment=BACKMYSTACK_LOG=info\n\
         \n\
         [Install]\n\
         WantedBy=default.target\n"
    )
}

/// macOS LaunchAgent plist for `bms serve`.
pub fn render_launchd_plist(bin: &Path, bind: &str, port: u16) -> String {
    let bin = xml_escape(&bin.to_string_lossy());
    let log_dir = "$HOME/Library/Logs/backmystack.log";
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>{label}</string>
  <key>ProgramArguments</key>
  <array>
    <string>{bin}</string>
    <string>serve</string>
    <string>--bind</string>
    <string>{bind}</string>
    <string>--port</string>
    <string>{port}</string>
  </array>
  <key>RunAtLoad</key>
  <true/>
  <key>KeepAlive</key>
  <true/>
  <key>StandardOutPath</key>
  <string>{log}</string>
  <key>StandardErrorPath</key>
  <string>{log}</string>
</dict>
</plist>
"#,
        label = LAUNCHD_LABEL,
        log = log_dir
    )
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// Windows Task Scheduler command (`schtasks`) for `bms serve` at logon.
pub fn render_windows_task_command(bin: &Path, bind: &str, port: u16) -> String {
    format!(
        "schtasks /Create /F /TN \"{task}\" /SC ONLOGON /RL LIMITED /TR \"\\\"{bin}\\\" serve --bind {bind} --port {port}\"",
        task = WINDOWS_TASK,
        bin = bin.to_string_lossy()
    )
}

fn current_binary() -> Result<PathBuf> {
    let exe = std::env::current_exe()
        .map_err(|e| BmsError::Config(format!("cannot resolve current bms binary path: {e}")))?;
    Ok(exe.canonicalize().unwrap_or(exe))
}

fn run_cmd(program: &str, args: &[&str]) -> Result<std::process::ExitStatus> {
    Command::new(program)
        .args(args)
        .status()
        .map_err(|e| BmsError::Config(format!("failed to run '{program}': {e}")))
}

pub fn print(bin: &Path, bind: &str, port: u16) -> Result<()> {
    #[cfg(target_os = "linux")]
    {
        print!("{}", render_systemd_unit(bin, bind, port));
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        print!("{}", render_launchd_plist(bin, bind, port));
        Ok(())
    }
    #[cfg(target_os = "windows")]
    {
        println!("{}", render_windows_task_command(bin, bind, port));
        Ok(())
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        let _ = (bin, bind, port);
        Err(BmsError::Config("service install is not supported on this OS".into()))
    }
}

pub fn install(bin: &Path, bind: &str, port: u16, no_start: bool, install_deps: bool) -> Result<()> {
    crate::tools::ensure_prerequisites(install_deps)?;
    #[cfg(target_os = "linux")]
    let result = linux_install(bin, bind, port, no_start);
    #[cfg(target_os = "macos")]
    let result = macos_install(bin, bind, port, no_start);
    #[cfg(target_os = "windows")]
    let result = windows_install(bin, bind, port, no_start);
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    let result: Result<()> = {
        let _ = (bin, bind, port, no_start);
        Err(BmsError::Config("service install is not supported on this OS".into()))
    };
    result
}

pub fn uninstall() -> Result<()> {
    #[cfg(target_os = "linux")]
    {
        linux_uninstall()
    }
    #[cfg(target_os = "macos")]
    {
        macos_uninstall()
    }
    #[cfg(target_os = "windows")]
    {
        windows_uninstall()
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        Err(BmsError::Config("service install is not supported on this OS".into()))
    }
}

/// Whether a service definition is installed on this host.
pub fn is_installed() -> bool {
    #[cfg(target_os = "linux")]
    {
        linux_unit_path().map(|p| p.exists()).unwrap_or(false)
    }
    #[cfg(target_os = "macos")]
    {
        macos_plist_path().map(|p| p.exists()).unwrap_or(false)
    }
    #[cfg(target_os = "windows")]
    {
        Command::new("schtasks")
            .args(["/Query", "/TN", WINDOWS_TASK])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        false
    }
}

/// Restart the installed service so it picks up a new binary.
pub fn restart() -> Result<()> {
    #[cfg(target_os = "linux")]
    {
        linux_restart()
    }
    #[cfg(target_os = "macos")]
    {
        macos_restart()
    }
    #[cfg(target_os = "windows")]
    {
        windows_restart()
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        Err(BmsError::Config("service restart is not supported on this OS".into()))
    }
}

pub fn status() -> Result<()> {
    #[cfg(target_os = "linux")]
    {
        linux_status()
    }
    #[cfg(target_os = "macos")]
    {
        macos_status()
    }
    #[cfg(target_os = "windows")]
    {
        windows_status()
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        Err(BmsError::Config("service install is not supported on this OS".into()))
    }
}

pub fn resolved_binary() -> Result<PathBuf> {
    current_binary()
}

// ---------- Linux (systemd --user) ----------
#[cfg(target_os = "linux")]
fn linux_unit_path() -> Result<PathBuf> {
    let base = directories::BaseDirs::new()
        .ok_or_else(|| BmsError::Config("cannot determine home directory".into()))?;
    Ok(base.config_dir().join("systemd/user").join(format!("{SERVICE_NAME}.service")))
}

#[cfg(target_os = "linux")]
fn linux_install(bin: &Path, bind: &str, port: u16, no_start: bool) -> Result<()> {
    let path = linux_unit_path()?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&path, render_systemd_unit(bin, bind, port))?;
    println!("wrote {}", path.display());
    let _ = run_cmd("systemctl", &["--user", "daemon-reload"]);
    if no_start {
        println!("service definition written (not enabled: --no-start)");
        return Ok(());
    }
    let status = run_cmd("systemctl", &["--user", "enable", "--now", &format!("{SERVICE_NAME}.service")])?;
    if !status.success() {
        return Err(BmsError::Config(
            "systemctl --user enable --now failed; check `systemctl --user status backmystack.service`".into(),
        ));
    }
    // `enable --now` does not restart an already-active unit; restart so a
    // newly installed binary (or changed definition) takes effect.
    let _ = run_cmd("systemctl", &["--user", "restart", &format!("{SERVICE_NAME}.service")]);
    println!("enabled and started {SERVICE_NAME}.service (systemd --user)");
    linux_ensure_linger();
    println!("web view: http://{bind}:{port}  (logs: journalctl --user -u {SERVICE_NAME} -f)");
    Ok(())
}

#[cfg(target_os = "linux")]
fn linux_ensure_linger() {
    let user = std::env::var("USER")
        .or_else(|_| std::env::var("LOGNAME"))
        .unwrap_or_default();
    if user.is_empty() {
        return;
    }
    let linger = Command::new("loginctl")
        .args(["show-user", &user, "-p", "Linger", "--value"])
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default();
    if linger == "yes" {
        println!("linger already enabled for '{user}' (service runs without an active login)");
        return;
    }
    let interactive = {
        use std::io::IsTerminal;
        std::io::stdin().is_terminal()
    };
    if !interactive {
        println!(
            "note: linger is not enabled for '{user}': the service stops when you log out.\n      Run `sudo loginctl enable-linger {user}` to keep backups running without an active login."
        );
        return;
    }
    println!("enabling linger for '{user}' (may prompt for authentication)...");
    let enabled = Command::new("loginctl")
        .args(["enable-linger", &user])
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if enabled {
        println!("enabled linger for '{user}' (service runs at boot without an active login)");
    } else {
        println!(
            "note: could not enable linger automatically. Run `sudo loginctl enable-linger {user}` to keep backups running without an active login."
        );
    }
}

#[cfg(target_os = "linux")]
fn linux_uninstall() -> Result<()> {
    let _ = run_cmd("systemctl", &["--user", "disable", "--now", &format!("{SERVICE_NAME}.service")]);
    let path = linux_unit_path()?;
    if path.exists() {
        std::fs::remove_file(&path)?;
        println!("removed {}", path.display());
    } else {
        println!("no service unit at {}", path.display());
    }
    let _ = run_cmd("systemctl", &["--user", "daemon-reload"]);
    Ok(())
}

#[cfg(target_os = "linux")]
fn linux_restart() -> Result<()> {
    let path = linux_unit_path()?;
    if !path.exists() {
        return Err(BmsError::Config(format!(
            "service {SERVICE_NAME}.service is not installed ({} not found); run `bms service install` first",
            path.display()
        )));
    }
    let status = run_cmd(
        "systemctl",
        &["--user", "restart", &format!("{SERVICE_NAME}.service")],
    )?;
    if !status.success() {
        return Err(BmsError::Config(format!(
            "systemctl --user restart {SERVICE_NAME}.service failed"
        )));
    }
    println!("restarted {SERVICE_NAME}.service (systemd --user)");
    Ok(())
}

#[cfg(target_os = "linux")]
fn linux_status() -> Result<()> {
    let bin = "systemctl";
    let status = Command::new(bin)
        .args(["--user", "status", &format!("{SERVICE_NAME}.service"), "--no-pager"])
        .status()
        .map_err(|e| BmsError::Config(format!("failed to run systemctl: {e}")))?;
    if !status.success() {
        return Err(BmsError::Config(format!(
            "service {SERVICE_NAME}.service is not active (systemctl --user status exited with {:?})",
            status.code()
        )));
    }
    Ok(())
}

// ---------- macOS (launchd LaunchAgent) ----------
#[cfg(target_os = "macos")]
fn macos_plist_path() -> Result<PathBuf> {
    let base = directories::BaseDirs::new()
        .ok_or_else(|| BmsError::Config("cannot determine home directory".into()))?;
    Ok(base.home_dir().join("Library/LaunchAgents").join(format!("{LAUNCHD_LABEL}.plist")))
}

#[cfg(target_os = "macos")]
fn macos_uid() -> Result<String> {
    let out = Command::new("id").arg("-u").output()?;
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

#[cfg(target_os = "macos")]
fn macos_install(bin: &Path, bind: &str, port: u16, no_start: bool) -> Result<()> {
    let path = macos_plist_path()?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if let Some(home) = directories::BaseDirs::new() {
        let _ = std::fs::create_dir_all(home.home_dir().join("Library/Logs"));
    }
    std::fs::write(&path, render_launchd_plist(bin, bind, port))?;
    println!("wrote {}", path.display());
    if no_start {
        println!("service definition written (not loaded: --no-start)");
        return Ok(());
    }
    let uid = macos_uid()?;
    let domain = format!("gui/{uid}");
    let _ = run_cmd("launchctl", &["bootout", &format!("{domain}/{LAUNCHD_LABEL}")]);
    let status = run_cmd("launchctl", &["bootstrap", &domain, &path.to_string_lossy()])?;
    if !status.success() {
        return Err(BmsError::Config(
            "launchctl bootstrap failed; check `launchctl print gui/$(id -u)/com.backmystack.serve`".into(),
        ));
    }
    println!("loaded LaunchAgent {LAUNCHD_LABEL}");
    println!("web view: http://{bind}:{port}");
    Ok(())
}

#[cfg(target_os = "macos")]
fn macos_uninstall() -> Result<()> {
    if let Ok(uid) = macos_uid() {
        let domain = format!("gui/{uid}");
        let _ = run_cmd("launchctl", &["bootout", &format!("{domain}/{LAUNCHD_LABEL}")]);
    }
    let path = macos_plist_path()?;
    if path.exists() {
        std::fs::remove_file(&path)?;
        println!("removed {}", path.display());
    } else {
        println!("no LaunchAgent at {}", path.display());
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn macos_restart() -> Result<()> {
    let path = macos_plist_path()?;
    if !path.exists() {
        return Err(BmsError::Config(format!(
            "LaunchAgent {LAUNCHD_LABEL} is not installed ({} not found); run `bms service install` first",
            path.display()
        )));
    }
    let uid = macos_uid()?;
    let target = format!("gui/{uid}/{LAUNCHD_LABEL}");
    let status = run_cmd("launchctl", &["kickstart", "-k", &target])?;
    if !status.success() {
        // Fall back to bootout + bootstrap if it was not loaded.
        let domain = format!("gui/{uid}");
        let _ = run_cmd("launchctl", &["bootout", &target]);
        let status = run_cmd("launchctl", &["bootstrap", &domain, &path.to_string_lossy()])?;
        if !status.success() {
            return Err(BmsError::Config(format!(
                "launchctl restart of {LAUNCHD_LABEL} failed"
            )));
        }
    }
    println!("restarted LaunchAgent {LAUNCHD_LABEL}");
    Ok(())
}

#[cfg(target_os = "macos")]
fn macos_status() -> Result<()> {
    let uid = macos_uid()?;
    let target = format!("gui/{uid}/{LAUNCHD_LABEL}");
    let status = Command::new("launchctl")
        .args(["print", &target])
        .status()
        .map_err(|e| BmsError::Config(format!("failed to run launchctl: {e}")))?;
    if !status.success() {
        return Err(BmsError::Config(format!("LaunchAgent {LAUNCHD_LABEL} is not loaded")));
    }
    Ok(())
}

// ---------- Windows (Task Scheduler) ----------
#[cfg(target_os = "windows")]
fn windows_install(bin: &Path, bind: &str, port: u16, no_start: bool) -> Result<()> {
    let tr = format!("\"{}\" serve --bind {bind} --port {port}", bin.to_string_lossy());
    let status = run_cmd(
        "schtasks",
        &[
            "/Create",
            "/F",
            "/TN",
            WINDOWS_TASK,
            "/SC",
            "ONLOGON",
            "/RL",
            "LIMITED",
            "/TR",
            &tr,
        ],
    )?;
    if !status.success() {
        return Err(BmsError::Config("schtasks /Create failed".into()));
    }
    println!("created scheduled task '{WINDOWS_TASK}' (at logon)");
    if !no_start {
        let _ = run_cmd("schtasks", &["/End", "/TN", WINDOWS_TASK]);
        let _ = run_cmd("schtasks", &["/Run", "/TN", WINDOWS_TASK]);
        println!("started task '{WINDOWS_TASK}'");
    }
    println!("web view: http://{bind}:{port}");
    Ok(())
}

#[cfg(target_os = "windows")]
fn windows_uninstall() -> Result<()> {
    let _ = run_cmd("schtasks", &["/End", "/TN", WINDOWS_TASK]);
    let status = run_cmd("schtasks", &["/Delete", "/F", "/TN", WINDOWS_TASK])?;
    if !status.success() {
        println!("no scheduled task '{WINDOWS_TASK}' found");
    } else {
        println!("deleted scheduled task '{WINDOWS_TASK}'");
    }
    Ok(())
}

#[cfg(target_os = "windows")]
fn windows_restart() -> Result<()> {
    let query = Command::new("schtasks")
        .args(["/Query", "/TN", WINDOWS_TASK])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    if !query {
        return Err(BmsError::Config(format!(
            "scheduled task '{WINDOWS_TASK}' is not installed; run `bms service install` first"
        )));
    }
    let _ = run_cmd("schtasks", &["/End", "/TN", WINDOWS_TASK]);
    let status = run_cmd("schtasks", &["/Run", "/TN", WINDOWS_TASK])?;
    if !status.success() {
        return Err(BmsError::Config(format!(
            "schtasks /Run failed for '{WINDOWS_TASK}'"
        )));
    }
    println!("restarted scheduled task '{WINDOWS_TASK}'");
    Ok(())
}

#[cfg(target_os = "windows")]
fn windows_status() -> Result<()> {
    let status = Command::new("schtasks")
        .args(["/Query", "/TN", WINDOWS_TASK, "/FO", "LIST", "/V"])
        .status()
        .map_err(|e| BmsError::Config(format!("failed to run schtasks: {e}")))?;
    if !status.success() {
        return Err(BmsError::Config(format!(
            "scheduled task '{WINDOWS_TASK}' is not installed"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn systemd_unit_has_exec_start() {
        let unit = render_systemd_unit(Path::new("/usr/local/bin/bms"), "127.0.0.1", 8787);
        assert!(unit.contains("ExecStart=/usr/local/bin/bms serve --bind 127.0.0.1 --port 8787"));
        assert!(unit.contains("Restart=on-failure"));
        assert!(unit.contains("ExecReload=/bin/kill -HUP $MAINPID"));
        assert!(unit.contains("WantedBy=default.target"));
    }

    #[test]
    fn systemd_unit_quotes_paths_with_spaces() {
        let unit = render_systemd_unit(Path::new("/home/a b/bms"), "127.0.0.1", 8787);
        assert!(unit.contains("ExecStart=\"/home/a b/bms\" serve"));
    }

    #[test]
    fn launchd_plist_is_well_formed() {
        let plist = render_launchd_plist(Path::new("/Users/x/bms"), "127.0.0.1", 8787);
        assert!(plist.contains("<string>com.backmystack.serve</string>"));
        assert!(plist.contains("<true/>"));
        assert!(plist.contains("<string>--port</string>"));
        assert!(plist.contains("<string>8787</string>"));
    }

    #[test]
    fn windows_task_command_escapes() {
        let cmd = render_windows_task_command(Path::new("C:\\bms\\bms.exe"), "127.0.0.1", 8787);
        assert!(cmd.contains("schtasks /Create /F /TN \"BackMyStack\""));
        assert!(cmd.contains("serve --bind 127.0.0.1 --port 8787"));
    }
}
