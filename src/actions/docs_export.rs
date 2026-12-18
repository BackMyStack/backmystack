//! VitePress Markdown generator driven by the shared Action Registry.

use super::ActionSpec;
use crate::error::{BmsError, Result};
use std::path::{Path, PathBuf};

/// Write one Markdown page per action plus an index. Returns written paths.
pub fn export(out_dir: &Path, actions: &[ActionSpec]) -> Result<Vec<PathBuf>> {
    std::fs::create_dir_all(out_dir)?;
    let mut written = Vec::new();

    let mut index = String::new();
    index.push_str("# Action Reference\n\n");
    index.push_str("Generated from the shared Action Registry by `bms docs export`.\n\n");
    index.push_str("| Action | CLI | Web | Summary |\n|---|---|---|---|\n");
    for a in actions {
        let slug = slug_of(a.id);
        index.push_str(&format!(
            "| [`{}`](./{}.md) | `{}` | `{} {}` | {} |\n",
            a.id, slug, a.cli_command, a.http_method, a.http_path, a.summary
        ));
    }
    let index_path = out_dir.join("index.md");
    std::fs::write(&index_path, index)?;
    written.push(index_path);

    for a in actions {
        let slug = slug_of(a.id);
        let page = render_action(a);
        let path = out_dir.join(format!("{slug}.md"));
        std::fs::write(&path, page)?;
        written.push(path);
    }
    Ok(written)
}

fn render_action(a: &ActionSpec) -> String {
    let mut s = String::new();
    s.push_str(&format!("# {}\n\n", a.id));
    s.push_str(&format!("{}\n\n", a.summary));

    s.push_str("## CLI\n\n");
    s.push_str(&format!("```sh\n{}\n```\n\n", a.cli_command));

    s.push_str("## Web view\n\n");
    s.push_str(&format!("`{} {}`\n\n", a.http_method, a.http_path));
    s.push_str("Body/query parameters are JSON matching the CLI flags (`dry_run`, `target`, `apps`, `app`, `snapshot`, `yes`, `skip_verify`, `path`, `out`).\n\n");

    s.push_str("## Hook phases triggered\n\n");
    if a.hook_phases.is_empty() {
        s.push_str("None.\n\n");
    } else {
        for p in a.hook_phases {
            s.push_str(&format!("- `{p}`\n"));
        }
        s.push('\n');
    }

    s.push_str("## Exit codes\n\n");
    s.push_str("| Code | Meaning |\n|---|---|\n");
    for (code, meaning) in a.exit_codes {
        s.push_str(&format!("| {code} | {meaning} |\n"));
    }
    s.push('\n');

    s.push_str("## Sample dry-run render\n\n");
    s.push_str(&format!("```json\n{}\n```\n", a.sample_dry_run));
    s
}

fn slug_of(id: &str) -> String {
    id.chars()
        .map(|c| if c == '.' { '-' } else { c })
        .collect()
}

/// Minimal VitePress config written if none exists (no runtime dependency).
pub fn default_vitepress_config() -> &'static str {
    r#"import { defineConfig } from 'vitepress'

export default defineConfig({
  // Set DOCS_BASE=/<repo>/ when deploying to GitHub Pages under a project path.
  base: process.env.DOCS_BASE || '/',
  title: 'BackMyStack',
  description: 'Unified backup CLI and web view (bms)',
  head: [['link', { rel: 'icon', type: 'image/svg+xml', href: '/bms-logo.svg' }]],
  themeConfig: {
    logo: '/bms-logo.svg',
    socialLinks: [
      { icon: 'github', link: 'https://github.com/BackMyStack/backmystack', ariaLabel: 'BackMyStack on GitHub' }
    ],
    nav: [
      { text: 'Guide', link: '/' },
      { text: 'CLI Reference', link: '/cli' },
      { text: 'Action Reference', link: '/reference/actions/' }
    ],
    sidebar: [
      {
        text: 'Guide',
        items: [
          { text: 'Home', link: '/' },
          { text: 'CLI Reference', link: '/cli' }
        ]
      },
      {
        text: 'Actions',
        items: [
          { text: 'Overview', link: '/reference/actions/' },
          { text: 'backup.run', link: '/reference/actions/backup-run' },
          { text: 'restore.app', link: '/reference/actions/restore-app' },
          { text: 'discover.scan', link: '/reference/actions/discover-scan' },
          { text: 'plugin.lint', link: '/reference/actions/plugin-lint' },
          { text: 'plugin.list', link: '/reference/actions/plugin-list' },
          { text: 'snapshots.list', link: '/reference/actions/snapshots-list' },
          { text: 'run.abort', link: '/reference/actions/run-abort' },
          { text: 'docs.export', link: '/reference/actions/docs-export' }
        ]
      }
    ]
  }
})
"#
}

/// Convenience entry point used by `bms docs export`: also seeds the VitePress
/// config when the out dir lives inside a `docs/` tree.
pub fn export_with_site(out_dir: &Path, actions: &[ActionSpec]) -> Result<Vec<PathBuf>> {
    let files = export(out_dir, actions)?;
    if let Some(docs_root) = out_dir
        .ancestors()
        .find(|p| p.file_name().map(|n| n == "docs").unwrap_or(false))
    {
        let cfg_dir = docs_root.join(".vitepress");
        std::fs::create_dir_all(&cfg_dir).map_err(BmsError::Io)?;
        let cfg = cfg_dir.join("config.mts");
        if !cfg.exists() {
            std::fs::write(&cfg, default_vitepress_config())?;
        }
    }
    Ok(files)
}
