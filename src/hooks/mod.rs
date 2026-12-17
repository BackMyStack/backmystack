//! Hook runner trait, `BACKMYSTACK_*` environment contract and outcome types.

pub mod exec;

use crate::error::Result;
use crate::plugin::HookSpec;
use crate::state::LogSink;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

/// Environment contract passed to every hook.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HookEnv {
    pub run_id: String,
    pub app_id: String,
    pub phase: String,
    pub stage_dir: PathBuf,
    pub container_id: Option<String>,
    pub dry_run: bool,
}

impl HookEnv {
    pub fn to_map(&self) -> BTreeMap<String, String> {
        let mut m = BTreeMap::new();
        m.insert("BACKMYSTACK_RUN_ID".into(), self.run_id.clone());
        m.insert("BACKMYSTACK_APP_ID".into(), self.app_id.clone());
        m.insert("BACKMYSTACK_PHASE".into(), self.phase.clone());
        m.insert(
            "BACKMYSTACK_STAGE_DIR".into(),
            self.stage_dir.to_string_lossy().to_string(),
        );
        m.insert(
            "BACKMYSTACK_CONTAINER_ID".into(),
            self.container_id.clone().unwrap_or_default(),
        );
        m.insert(
            "BACKMYSTACK_DRY_RUN".into(),
            if self.dry_run { "1" } else { "0" }.to_string(),
        );
        m
    }
}

/// Result of a single hook execution.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HookOutcome {
    pub app_id: String,
    pub phase: String,
    pub spec: String,
    pub success: bool,
    pub exit_code: Option<i32>,
    pub duration_ms: u64,
    #[serde(default)]
    pub detail: Option<String>,
    #[serde(default)]
    pub output_tail: String,
}

impl HookOutcome {
    pub fn to_summary(&self) -> crate::state::HookOutcomeSummary {
        crate::state::HookOutcomeSummary {
            app_id: self.app_id.clone(),
            phase: self.phase.clone(),
            spec: self.spec.clone(),
            success: self.success,
            exit_code: self.exit_code,
            duration_ms: self.duration_ms,
            detail: self.detail.clone(),
        }
    }
}

#[async_trait]
pub trait HookRunner: Send + Sync {
    async fn run(&self, spec: &HookSpec, env: &HookEnv, log: &LogSink) -> Result<HookOutcome>;
}

/// Expand `${VAR}` / `$VAR` references from a lookup map.
pub fn substitute_vars(input: &str, vars: &BTreeMap<String, String>) -> String {
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'$' {
            if i + 1 < bytes.len() && bytes[i + 1] == b'{' {
                if let Some(end) = input[i + 2..].find('}') {
                    let name = &input[i + 2..i + 2 + end];
                    if let Some(val) = vars.get(name) {
                        out.push_str(val);
                        i = i + 2 + end + 1;
                        continue;
                    }
                }
            } else {
                let rest = &input[i + 1..];
                let name_len = rest
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                    .count();
                if name_len > 0 {
                    let name = &rest[..name_len];
                    if let Some(val) = vars.get(name) {
                        out.push_str(val);
                        i += 1 + name_len;
                        continue;
                    }
                }
            }
        }
        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Truncate long hook output for record keeping.
pub fn tail(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let cut = s.len() - max;
    let mut idx = cut;
    while idx < s.len() && !s.is_char_boundary(idx) {
        idx += 1;
    }
    format!("...{}", &s[idx..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn substitutes_both_forms() {
        let mut vars = BTreeMap::new();
        vars.insert("A".into(), "1".into());
        vars.insert("BACKMYSTACK_STAGE_DIR".into(), "/stage".into());
        assert_eq!(substitute_vars("$A-${BACKMYSTACK_STAGE_DIR}/x", &vars), "1-/stage/x");
        assert_eq!(substitute_vars("$UNKNOWN/x", &vars), "$UNKNOWN/x");
    }
}
