//! Built-in hook presets (`pg_dump`, `mysqldump`, `vzdump`).
//!
//! Presets expand deterministically into `HookSpec::Exec` (argv) before execution.

use super::{ExecContext, HookSpec, PresetKind};
use crate::error::{BmsError, Result};
use std::collections::BTreeMap;

/// Validate preset options (used by `bms plugin lint`).
pub fn validate_preset(kind: PresetKind, options: &BTreeMap<String, String>) -> Result<()> {
    match kind {
        PresetKind::PgDump | PresetKind::MysqlDump => {
            for key in options.keys() {
                if !matches!(key.as_str(), "user" | "database" | "dump_name") {
                    return Err(BmsError::PluginInvalid(format!(
                        "unknown {} option '{key}' (allowed: user, database, dump_name)",
                        kind.as_str()
                    )));
                }
            }
            if let Some(v) = options.get("user").or_else(|| options.get("database")) {
                check_safe_token(v, kind.as_str())?;
            }
            if let Some(v) = options.get("dump_name") {
                if v.is_empty()
                    || !v
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
                {
                    return Err(BmsError::PluginInvalid(format!(
                        "{} dump_name '{v}' must be a plain file name",
                        kind.as_str()
                    )));
                }
            }
        }
        PresetKind::Vzdump => {
            for key in options.keys() {
                if !matches!(key.as_str(), "vmid" | "mode" | "storage") {
                    return Err(BmsError::PluginInvalid(format!(
                        "unknown vzdump option '{key}' (allowed: vmid, mode, storage)"
                    )));
                }
            }
            let vmid = options
                .get("vmid")
                .ok_or_else(|| BmsError::PluginInvalid("vzdump preset requires 'vmid' option".into()))?;
            if !vmid.chars().all(|c| c.is_ascii_digit()) {
                return Err(BmsError::PluginInvalid(format!(
                    "vzdump vmid '{vmid}' must be numeric"
                )));
            }
            if let Some(mode) = options.get("mode") {
                if !matches!(mode.as_str(), "snapshot" | "suspend" | "stop") {
                    return Err(BmsError::PluginInvalid(format!(
                        "vzdump mode '{mode}' must be snapshot, suspend or stop"
                    )));
                }
            }
        }
    }
    Ok(())
}

fn check_safe_token(value: &str, preset: &str) -> Result<()> {
    if value.is_empty()
        || !value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        return Err(BmsError::PluginInvalid(format!(
            "{preset} option value '{value}' contains unsafe characters"
        )));
    }
    Ok(())
}

/// Expand a preset into a concrete exec hook.
///
/// Dumps are written below `$BACKMYSTACK_STAGE_DIR/dumps/` so they end up inside
/// the snapshot under `apps/<app-id>/dumps/`.
pub fn expand_preset(kind: PresetKind, options: &BTreeMap<String, String>) -> Result<HookSpec> {
    validate_preset(kind, options)?;
    match kind {
        PresetKind::PgDump => {
            // When options are omitted, resolve credentials/db from the
            // container environment (official postgres images set
            // POSTGRES_USER/POSTGRES_DB; exec inherits container env).
            let user = options
                .get("user")
                .map(|u| format!("\"{u}\""))
                .unwrap_or_else(|| "\"${POSTGRES_USER:-postgres}\"".to_string());
            let db = options
                .get("database")
                .map(|d| format!("\"{d}\""))
                .unwrap_or_else(|| "\"${POSTGRES_DB:-postgres}\"".to_string());
            let name = options.get("dump_name").map(String::as_str).unwrap_or("pg_dump.sql");
            return Ok(HookSpec::Exec {
                argv: vec![
                    "sh".into(),
                    "-c".into(),
                    format!("pg_dump -U {user} --dbname {db}"),
                ],
                context: ExecContext::Container,
                env: BTreeMap::new(),
                timeout_secs: Some(3600),
                // Captured on the host side into the snapshot; container paths
                // cannot see the host stage directory.
                stdout_file: Some(format!("$BACKMYSTACK_STAGE_DIR/dumps/{name}")),
                stdin_file: None,
            });
        }
        PresetKind::MysqlDump => {
            // Like pg_dump, fall back to the container environment used by the
            // official MySQL/MariaDB images (MYSQL_USER/root + *_ROOT_PASSWORD).
            let user = options
                .get("user")
                .map(|u| format!("\"{u}\""))
                .unwrap_or_else(|| "\"${MYSQL_USER:-root}\"".to_string());
            let db = options
                .get("database")
                .map(|d| format!("\"{d}\""))
                .unwrap_or_else(|| "\"${MYSQL_DATABASE:-mysql}\"".to_string());
            let name = options.get("dump_name").map(String::as_str).unwrap_or("mysqldump.sql");
            return Ok(HookSpec::Exec {
                argv: vec![
                    "sh".into(),
                    "-c".into(),
                    format!(
                        "MYSQL_PWD=\"${{MYSQL_ROOT_PASSWORD:-${{MARIADB_ROOT_PASSWORD:-}}}}\" mysqldump -u {user} {db}"
                    ),
                ],
                context: ExecContext::Container,
                env: BTreeMap::new(),
                timeout_secs: Some(3600),
                stdout_file: Some(format!("$BACKMYSTACK_STAGE_DIR/dumps/{name}")),
                stdin_file: None,
            });
        }
        PresetKind::Vzdump => {
            let vmid = options.get("vmid").cloned().unwrap_or_default();
            let mode = options.get("mode").map(String::as_str).unwrap_or("snapshot");
            let storage = options.get("storage").map(String::as_str);
            let mut argv = vec![
                "vzdump".to_string(),
                vmid,
                "--mode".to_string(),
                mode.to_string(),
                "--dumpdir".to_string(),
                "$BACKMYSTACK_STAGE_DIR/dumps".to_string(),
            ];
            if let Some(s) = storage {
                argv.push("--storage".to_string());
                argv.push(s.to_string());
            }
            return Ok(HookSpec::Exec {
                argv,
                context: ExecContext::Host,
                env: BTreeMap::new(),
                timeout_secs: Some(3600),
                stdout_file: None,
                stdin_file: None,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expands_pg_dump() {
        let mut opts = BTreeMap::new();
        opts.insert("database".into(), "app".into());
        let hook = expand_preset(PresetKind::PgDump, &opts).unwrap();
        match hook {
            HookSpec::Exec { argv, context, stdout_file, stdin_file, .. } => {
                assert_eq!(context, ExecContext::Container);
                // User omitted -> resolved from container env at runtime.
                assert!(argv[2].contains("pg_dump -U \"${POSTGRES_USER:-postgres}\" --dbname \"app\""));
                assert_eq!(stdout_file.as_deref(), Some("$BACKMYSTACK_STAGE_DIR/dumps/pg_dump.sql"));
                assert!(stdin_file.is_none());
            }
            _ => panic!("expected exec hook"),
        }
    }

    #[test]
    fn vzdump_requires_numeric_vmid() {
        let mut opts = BTreeMap::new();
        assert!(validate_preset(PresetKind::Vzdump, &opts).is_err());
        opts.insert("vmid".into(), "100".into());
        assert!(validate_preset(PresetKind::Vzdump, &opts).is_ok());
        opts.insert("vmid".into(), "abc".into());
        assert!(validate_preset(PresetKind::Vzdump, &opts).is_err());
    }
}
