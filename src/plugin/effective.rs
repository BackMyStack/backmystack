//! Effective per-app plugin behavior: merges plugin defaults with app overrides.

use super::{HookSet, HookSpec, PluginManifest};
use crate::config::AppOverride;

/// Compute the hook set for one app instance:
/// 1. start from the plugin's hooks
/// 2. replace entirely if the app override declares `hooks`
/// 3. merge `hook_options` into preset hooks (app options win)
pub fn effective_hooks(plugin: &PluginManifest, ov: &AppOverride) -> HookSet {
    let mut hooks = ov
        .hooks
        .clone()
        .unwrap_or_else(|| plugin.hooks.clone());
    if !ov.hook_options.is_empty() {
        for phase in [
            &mut hooks.pre_backup,
            &mut hooks.post_backup,
            &mut hooks.pre_restore,
            &mut hooks.post_restore,
        ] {
            apply_preset_options(phase, &ov.hook_options);
        }
    }
    hooks
}

fn apply_preset_options(
    hooks: &mut [HookSpec],
    overrides: &std::collections::BTreeMap<String, std::collections::BTreeMap<String, String>>,
) {
    for spec in hooks {
        if let HookSpec::Preset { name, options } = spec {
            if let Some(over) = overrides.get(name.as_str()) {
                for (k, v) in over {
                    options.insert(k.clone(), v.clone());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppOverride;
    use crate::plugin::parse_manifest;

    fn plugin() -> PluginManifest {
        parse_manifest(
            r#"api_version: v1
id: immich
name: Immich
matchers: {}
include_paths: ["/data"]
hooks:
  pre_backup:
    - kind: preset
      name: pg_dump
      options:
        user: postgres
        database: immich
"#,
        )
        .unwrap()
    }

    #[test]
    fn hook_options_merge_over_preset_defaults() {
        let p = plugin();
        let mut ov = AppOverride::default();
        ov.hook_options.insert(
            "pg_dump".into(),
            [("database".to_string(), "immich_prod".to_string())]
                .into_iter()
                .collect(),
        );
        let hooks = effective_hooks(&p, &ov);
        match &hooks.pre_backup[0] {
            HookSpec::Preset { options, .. } => {
                assert_eq!(options["database"], "immich_prod");
                assert_eq!(options["user"], "postgres");
            }
            _ => panic!("expected preset"),
        }
    }

    #[test]
    fn app_hooks_replace_plugin_hooks_entirely() {
        let p = plugin();
        let mut ov = AppOverride::default();
        ov.hooks = Some(HookSet::default());
        let hooks = effective_hooks(&p, &ov);
        assert!(hooks.pre_backup.is_empty());
    }
}
