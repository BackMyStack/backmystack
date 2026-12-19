//! Secret generation helpers for restic targets.

use crate::config::config_dir;
use crate::error::{BmsError, Result};
use std::path::PathBuf;

/// Generate a random restic password, store it in a 0600 file under
/// `~/.config/backmystack/secrets/`, and return `(path, password)`.
///
/// Existing files are never overwritten (a suffix is added on collision).
pub fn generate_restic_password_file(name: &str) -> Result<(PathBuf, String)> {
    let sanitized: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let base = if sanitized.trim_matches('-').is_empty() {
        "target".to_string()
    } else {
        sanitized.trim_matches('-').to_string()
    };
    let dir = config_dir().join("secrets");
    std::fs::create_dir_all(&dir)?;
    let mut path = dir.join(format!("{base}.restic.pw"));
    if path.exists() {
        let suffix = &uuid::Uuid::new_v4().simple().to_string()[..8];
        path = dir.join(format!("{base}-{suffix}.restic.pw"));
    }
    let password = format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    );
    std::fs::write(&path, format!("{password}\n"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    }
    if !path.is_file() {
        return Err(BmsError::Io(std::io::Error::other("password file was not created")));
    }
    Ok((path, password))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_unique_nonempty_files_without_overwriting() {
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var("BACKMYSTACK_CONFIG_DIR", dir.path());
        let (p1, pass1) = generate_restic_password_file("My Target!").unwrap();
        let (p2, pass2) = generate_restic_password_file("My Target!").unwrap();
        assert_ne!(p1, p2, "collision must create a new file");
        assert!(pass1.len() >= 32);
        assert_ne!(pass1, pass2);
        assert_eq!(
            std::fs::read_to_string(&p1).unwrap().trim(),
            pass1
        );
        assert!(p1.to_string_lossy().contains("my-target"));
        assert!(p1.to_string_lossy().contains("secrets"));
    }
}
