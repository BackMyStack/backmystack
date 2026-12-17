# Action Reference

Generated from the shared Action Registry by `bms docs export`.

| Action | CLI | Web | Summary |
|---|---|---|---|
| [`backup.run`](./backup-run.md) | `bms backup [app...] [--target <name>] [--dry-run]` | `POST /api/v1/actions/backup.run` | Discover/resolve apps, run pre_backup hooks, stage paths, push a snapshot to the target and run post_backup hooks. |
| [`restore.app`](./restore-app.md) | `bms restore <app> [--snapshot <id>] [--target <name>] [--yes] [--dry-run] [--skip-verify]` | `POST /api/v1/actions/restore.app` | Verify snapshot checksums, run pre_restore hooks, copy app data back to host paths, run the plugin's optional restore command and post_restore hooks. |
| [`discover.scan`](./discover-scan.md) | `bms discover [--json]` | `POST /api/v1/actions/discover.scan` | Probe Docker/Podman sockets, Proxmox and host AppStore paths and resolve entities against plugins (unmapped entities are warned, never dropped). |
| [`plugin.lint`](./plugin-lint.md) | `bms plugin lint [path]` | `POST /api/v1/actions/plugin.lint` | Validate plugin manifests (schema, slug, matchers, preset options, shell-hook warnings) and return errors + warnings. |
| [`plugin.list`](./plugin-list.md) | `bms plugin list` | `GET /api/v1/actions/plugin.list` | List loaded plugin manifests (built-in, user and workspace) with their versions and restore-command availability. |
| [`snapshots.list`](./snapshots-list.md) | `bms snapshots list [--target <name>]` | `GET /api/v1/actions/snapshots.list` | List snapshots available on the resolved target (local layout scan or restic snapshots). |
| [`run.abort`](./run-abort.md) | `bms abort <run-id>` | `POST /api/v1/actions/run.abort` | Cancel an active run via its CancellationToken; the run ends with exit code 130. |
| [`docs.export`](./docs-export.md) | `bms docs export --out <dir>` | `POST /api/v1/actions/docs.export` | Generate VitePress Markdown action reference pages from the shared Action Registry. |
