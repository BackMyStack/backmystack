//! Typed domain errors with deterministic exit codes shared by CLI and Web UI.

/// Every failure mode of backmystack maps to a stable numeric exit code.
#[derive(Debug, thiserror::Error)]
pub enum BmsError {
    #[error("config error: {0}")]
    Config(String),
    #[error("plugin validation error: {0}")]
    PluginInvalid(String),
    #[error("discovery error: {0}")]
    Discovery(String),
    #[error("pre-hook failed for {app}: {detail}")]
    PreHookFailed { app: String, detail: String },
    #[error("sync failed: {0}")]
    SyncFailed(String),
    #[error("post-hook failed for {app} (snapshot preserved): {detail}")]
    PostHookFailed { app: String, detail: String },
    #[error("checksum verification failed: {0}")]
    VerificationFailed(String),
    #[error("plugin upgrade requires confirmation for {app}: v{from} -> v{to} ({note})")]
    PluginUpgradeRequired {
        app: String,
        from: String,
        to: String,
        note: String,
    },
    #[error("run aborted: {0}")]
    Aborted(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

impl BmsError {
    /// Deterministic exit code for this error.
    pub fn exit_code(&self) -> u8 {
        match self {
            Self::Config(_) | Self::PluginInvalid(_) => 2,
            Self::Discovery(_) => 3,
            Self::PreHookFailed { .. } => 4,
            Self::SyncFailed(_) => 5,
            Self::PostHookFailed { .. } => 6,
            Self::VerificationFailed(_) => 7,
            Self::PluginUpgradeRequired { .. } => 8,
            Self::Aborted(_) => 130,
            Self::Io(_) => 1,
        }
    }
}

pub type Result<T> = std::result::Result<T, BmsError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_codes_are_stable() {
        assert_eq!(BmsError::Config("x".into()).exit_code(), 2);
        assert_eq!(BmsError::PluginInvalid("x".into()).exit_code(), 2);
        assert_eq!(BmsError::Discovery("x".into()).exit_code(), 3);
        assert_eq!(
            BmsError::PreHookFailed { app: "a".into(), detail: "d".into() }.exit_code(),
            4
        );
        assert_eq!(BmsError::SyncFailed("x".into()).exit_code(), 5);
        assert_eq!(
            BmsError::PostHookFailed { app: "a".into(), detail: "d".into() }.exit_code(),
            6
        );
        assert_eq!(BmsError::VerificationFailed("x".into()).exit_code(), 7);
        assert_eq!(
            BmsError::PluginUpgradeRequired {
                app: "a".into(),
                from: "1.0.0".into(),
                to: "2.0.0".into(),
                note: "n".into()
            }
            .exit_code(),
            8
        );
        assert_eq!(BmsError::Aborted("x".into()).exit_code(), 130);
    }
}
