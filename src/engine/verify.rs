//! Checksum manifest generation & verification, plus snapshot manifest.json.

use crate::error::{BmsError, Result};
use crate::configbundle::ConfigBundleInfo;
use crate::plugin::{HookSet, RestoreSpec};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManifestApp {
    pub app_id: String,
    pub plugin: String,
    #[serde(default)]
    pub plugin_version: Option<String>,
    #[serde(default)]
    pub entity: Option<String>,
    pub include_paths: Vec<PathBuf>,
    #[serde(default)]
    pub exclude_paths: Vec<PathBuf>,
    #[serde(default)]
    pub has_restore_command: bool,
    #[serde(default)]
    pub hooks: Vec<String>,
    /// Effective restore hooks recorded at backup time so old snapshots restore
    /// with the behavior they were taken with (schema_version >= 2).
    #[serde(default)]
    pub restore_hooks: Option<HookSet>,
    /// Plugin restore command recorded at backup time (schema_version >= 2).
    #[serde(default)]
    pub restore: Option<RestoreSpec>,
}

/// `manifest.json` written at each snapshot root.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Manifest {
    pub schema_version: u32,
    pub run_id: String,
    pub host_id: String,
    pub timestamp: DateTime<Utc>,
    pub created_at: DateTime<Utc>,
    pub apps: Vec<ManifestApp>,
    /// Bundled user configuration (`config.yaml` + user plugins), if included.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config: Option<ConfigBundleInfo>,
}

impl Manifest {
    pub fn new(run_id: &str, host_id: &str, timestamp: DateTime<Utc>, apps: Vec<ManifestApp>) -> Self {
        Self {
            schema_version: 2,
            run_id: run_id.to_string(),
            host_id: host_id.to_string(),
            timestamp,
            created_at: Utc::now(),
            apps,
            config: None,
        }
    }

    pub fn write_to(&self, root: &Path) -> Result<()> {
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| BmsError::SyncFailed(format!("serialize manifest: {e}")))?;
        std::fs::write(root.join("manifest.json"), json)?;
        Ok(())
    }
}

pub fn read_manifest(path: &Path) -> Option<Manifest> {
    let raw = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&raw).ok()
}

/// Streamed SHA-256 of a file.
pub fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

/// Generate `checksums.sha256` covering every file under `<root>/apps/` and
/// `<root>/bms-config/`.
pub fn generate_checksums(root: &Path) -> Result<PathBuf> {
    let apps = root.join("apps");
    std::fs::create_dir_all(&apps)?;
    let mut rel_files: Vec<PathBuf> = Vec::new();
    for base in ["apps", crate::configbundle::BUNDLE_DIR] {
        let dir = root.join(base);
        if !dir.is_dir() {
            continue;
        }
        for entry in walkdir::WalkDir::new(&dir).into_iter().filter_map(|e| e.ok()) {
            if entry.file_type().is_file() {
                let rel = entry
                    .path()
                    .strip_prefix(root)
                    .map(|p| p.to_path_buf())
                    .unwrap_or_else(|_| entry.path().to_path_buf());
                rel_files.push(rel);
            }
        }
    }
    rel_files.sort();
    let mut out = String::new();
    for rel in rel_files {
        let hash = sha256_file(&root.join(&rel))?;
        out.push_str(&format!("{}  {}\n", hash, rel.to_string_lossy()));
    }
    let path = root.join("checksums.sha256");
    std::fs::write(&path, out)?;
    Ok(path)
}

/// Verify every entry in `checksums.sha256` at `root`. Returns the file count.
pub fn verify_checksums(root: &Path) -> Result<usize> {
    let path = root.join("checksums.sha256");
    let file = File::open(&path).map_err(|e| {
        BmsError::VerificationFailed(format!("missing checksums.sha256 at {}: {e}", root.display()))
    })?;
    let mut count = 0usize;
    for line in BufReader::new(file).lines() {
        let line = line.map_err(|e| BmsError::VerificationFailed(format!("read checksums: {e}")))?;
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Some((expected, rel)) = line.split_once("  ") else {
            return Err(BmsError::VerificationFailed(format!("malformed checksum line: {line}")));
        };
        let target = root.join(rel);
        if !target.is_file() {
            return Err(BmsError::VerificationFailed(format!(
                "checksummed file missing: {rel}"
            )));
        }
        let actual = sha256_file(&target)
            .map_err(|e| BmsError::VerificationFailed(format!("hash {rel}: {e}")))?;
        if actual != expected {
            return Err(BmsError::VerificationFailed(format!(
                "checksum mismatch for {rel}: expected {expected}, got {actual}"
            )));
        }
        count += 1;
    }
    Ok(count)
}

/// Minimal recursive copy with exclude-path filtering used during backup staging.
pub fn stage_path_with_excludes(src: &Path, stage_root: &Path, excludes: &[PathBuf]) -> std::io::Result<()> {
    if excludes.iter().any(|e| path_is_excluded(src, e)) {
        return Ok(());
    }
    let meta = std::fs::symlink_metadata(src)?;
    if meta.is_file() {
        if let Some(parent) = stage_root.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::copy(src, stage_root)?;
        return Ok(());
    }
    std::fs::create_dir_all(stage_root)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let child = entry.path();
        if excludes.iter().any(|e| path_is_excluded(&child, e)) {
            continue;
        }
        stage_path_with_excludes(&child, &stage_root.join(entry.file_name()), excludes)?;
    }
    Ok(())
}

/// Exclude matching: prefix match, or glob with `*` on the file name.
pub fn path_is_excluded(path: &Path, exclude: &Path) -> bool {
    if path == exclude || path.starts_with(exclude) {
        return true;
    }
    let pattern = exclude.to_string_lossy();
    if pattern.contains('*') {
        let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        if let Ok(pat) = glob_to_regex(&pattern) {
            let full = path.to_string_lossy().to_string();
            return regex_match(&pat, &full) || regex_match(&pat, &name);
        }
    }
    false
}

fn glob_to_regex(pattern: &str) -> std::result::Result<String, ()> {
    let mut out = String::from("^");
    for ch in pattern.chars() {
        match ch {
            '*' => out.push_str(".*"),
            '?' => out.push('.'),
            '.' | '+' | '(' | ')' | '[' | ']' | '{' | '}' | '^' | '$' | '|' | '\\' => {
                out.push('\\');
                out.push(ch);
            }
            c => out.push(c),
        }
    }
    out.push('$');
    Ok(out)
}

/// Tiny matcher supporting `.*` / `.` wildcards without pulling in a regex crate.
fn regex_match(pattern: &str, text: &str) -> bool {
    // Convert the "^...$" pattern into a simple backtracking match.
    let pat = pattern.trim_start_matches('^').trim_end_matches('$');
    match_segments(pat, text)
}

fn match_segments(pat: &str, text: &str) -> bool {
    let pat_chars: Vec<char> = pat.chars().collect();
    let txt_chars: Vec<char> = text.chars().collect();
    fn rec(p: &[char], t: &[char]) -> bool {
        if p.is_empty() {
            return t.is_empty();
        }
        if p[0] == '.' && p.len() > 1 && p[1] == '*' {
            // ".*": try all splits.
            for i in 0..=t.len() {
                if rec(&p[2..], &t[i..]) {
                    return true;
                }
            }
            return false;
        }
        if p.len() > 1 && p[0] == '\\' {
            if t.is_empty() || t[0] != p[1] {
                return false;
            }
            return rec(&p[2..], &t[1..]);
        }
        if p[0] == '.' {
            if t.is_empty() {
                return false;
            }
            return rec(&p[1..], &t[1..]);
        }
        if t.is_empty() || t[0] != p[0] {
            return false;
        }
        rec(&p[1..], &t[1..])
    }
    rec(&pat_chars, &txt_chars)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn checksum_round_trip_and_tamper_detection() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("apps/demo/data/srv")).unwrap();
        std::fs::write(root.join("apps/demo/data/srv/file.txt"), b"hello").unwrap();
        generate_checksums(root).unwrap();
        assert_eq!(verify_checksums(root).unwrap(), 1);

        std::fs::write(root.join("apps/demo/data/srv/file.txt"), b"tampered").unwrap();
        let err = verify_checksums(root).unwrap_err();
        assert!(matches!(err, BmsError::VerificationFailed(_)));
        assert_eq!(err.exit_code(), 7);
    }

    #[test]
    fn old_snapshot_manifest_without_restore_fields_still_parses() {
        let json = r#"{
          "schema_version": 1,
          "run_id": "r1",
          "host_id": "h",
          "timestamp": "2026-01-01T00:00:00Z",
          "created_at": "2026-01-01T00:00:00Z",
          "apps": [
            {"app_id": "immich", "plugin": "immich", "plugin_version": "1.0.0", "include_paths": ["/data"], "exclude_paths": [], "has_restore_command": true, "hooks": []}
          ]
        }"#;
        let m: Manifest = serde_json::from_str(json).unwrap();
        assert_eq!(m.schema_version, 1);
        let app = &m.apps[0];
        assert!(app.restore_hooks.is_none());
        assert!(app.restore.is_none());
    }

    #[test]
    fn exclude_prefix_and_glob() {
        assert!(path_is_excluded(Path::new("/data/thumbs/x.jpg"), Path::new("/data/thumbs")));
        assert!(!path_is_excluded(Path::new("/data/library/x.jpg"), Path::new("/data/thumbs")));
        assert!(path_is_excluded(Path::new("/data/x.jpg.tmp"), Path::new("*.tmp")));
    }

    #[test]
    fn stages_with_excludes() {
        let dir = tempdir().unwrap();
        let src = dir.path().join("src");
        std::fs::create_dir_all(src.join("keep")).unwrap();
        std::fs::create_dir_all(src.join("skip")).unwrap();
        std::fs::write(src.join("keep/a.txt"), b"a").unwrap();
        std::fs::write(src.join("skip/b.txt"), b"b").unwrap();
        let stage = dir.path().join("stage/data/src");
        stage_path_with_excludes(&src, &stage, &[src.join("skip")]).unwrap();
        assert!(stage.join("keep/a.txt").is_file());
        assert!(!stage.join("skip").exists());
    }
}
