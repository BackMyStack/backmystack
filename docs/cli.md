# CLI Reference

Complete reference for the BackMyStack `bms` command line interface. The web UI (`bms serve`) exposes the same capabilities through a browser; see the [Action Reference](/reference/actions/) for the API mapping.

## Global options

| Option | Description |
|---|---|
| `--json` | Emit machine-readable JSON instead of human summaries (available on every command) |
| `--quiet` | Suppress streaming log output |
| `-h`, `--help` | Print help |
| `-V`, `--version` | Print version |

## Environment variables

| Variable | Purpose |
|---|---|
| `BACKMYSTACK_CONFIG_DIR` | Override config directory (default `~/.config/backmystack`, macOS `~/Library/Application Support/backmystack`, Windows `%APPDATA%\backmystack`) |
| `BACKMYSTACK_STATE_DIR` | Override state directory (runs, events, locks, scheduler state; default `~/.local/state/backmystack`) |
| `BACKMYSTACK_DOCKER_SOCKET` | Docker/Podman socket used for discovery and container hooks (default config `docker_socket`, then `/var/run/docker.sock`) |
| `BACKMYSTACK_PLUGINS_DIR` | Plugins directory written by the web UI when running installed (default `~/.config/backmystack/plugins`) |
| `BACKMYSTACK_LOG` | Log filter for tracing output (default `warn`) |
| `RESTIC_PASSWORD` | Default restic repository password env var (override per target with `options.password_env`) |
| Hook contract | Hooks receive `BACKMYSTACK_RUN_ID`, `BACKMYSTACK_APP_ID`, `BACKMYSTACK_PHASE`, `BACKMYSTACK_STAGE_DIR`, `BACKMYSTACK_CONTAINER_ID`, `BACKMYSTACK_DRY_RUN` |

## Exit codes

| Code | Meaning |
|---|---|
| 0 | Success |
| 1 | IO error |
| 2 | Config or plugin validation error |
| 3 | Discovery error (e.g. no apps resolved) |
| 4 | `pre_backup` / `pre_restore` hook failed (run aborted before sync) |
| 5 | Sync failed |
| 6 | `post_backup` / `post_restore` hook failed (snapshot preserved) |
| 7 | Checksum verification failed |
| 8 | Plugin upgrade requires confirmation (breaking major bump) |
| 130 | Run aborted / cancelled |

## `bms backup`

Run a backup of all resolved apps or the named apps. Runs discovery, `pre_backup` hooks, staging, restic push (repository auto-initialized), retention (`restic forget --prune` with target or global default policy), `post_backup` hooks and bundles `config.yaml` + user plugins under `bms-config/`.

```sh
bms backup [OPTIONS] [APPS]...
```

| Argument / Option | Description |
|---|---|
| `[APPS]...` | App ids (or entity names) to back up; defaults to all resolved apps |
| `--target <TARGET>` | Target name from config (defaults to `default_target` or the only target) |
| `--dry-run` | Preview resolved apps, hooks, include/exclude paths, target and planned snapshot path without writing anything |
| `--accept-plugin-upgrade` | Proceed despite unaccepted breaking plugin upgrades (otherwise exit 8) |
| `--json` | JSON result (plan for dry-run, or report with snapshot id/location/hooks) |

A snapshot is written to `<target>/<host-id>/...`; restic snapshots are tagged per app (`bms_app=<id>`) and with `bms_has_config=true`.

## `bms restore`

Restore one app from a snapshot. Pulls the snapshot, verifies `checksums.sha256` (unless skipped), restores files to their recorded host paths, then runs snapshot-recorded restore hooks/command (fallback: current plugin) and `post_restore` hooks.

```sh
bms restore [OPTIONS] <APP>
```

| Argument / Option | Description |
|---|---|
| `<APP>` | App id to restore |
| `--snapshot <SNAPSHOT>` | Snapshot id / run id (default: latest snapshot) |
| `--target <TARGET>` | Target name from config |
| `--yes` | Confirm overwriting host paths (skips interactive prompt; required when not a TTY) |
| `--dry-run` | Preview files, hooks, restore command and checksum status without touching host paths |
| `--skip-verify` | Skip checksum verification of the snapshot |
| `--json` | JSON plan/report |

## `bms discover`

Scan Docker/Podman sockets, Proxmox (`pct`/`qm`) and host AppStore paths, then resolve entities against plugin matchers (pin label/config entity -> image -> container name -> labels -> host path -> AppStore -> fallback plugins). Unmapped entities are reported, never silently dropped.

```sh
bms discover [--json]
```

Output fields: `host_id`, `entities`, `apps` (resolved `app_id`, plugin, entity, include/exclude paths, effective hooks), `unmapped` warnings.

## `bms plugin`

```sh
bms plugin list [--json]
bms plugin lint [PATH] [--json]
```

- `plugin list`: loaded plugins with ids, names, versions, restore-command availability and manifest source.
- `plugin lint [PATH]`: validate all loaded plugins, or a single `plugin.yaml`. Reports errors and warnings (invalid schema/version, unknown preset options, shell-hook escape hatches, overlapping matchers between plugins, overrides older than the embedded built-in). Exit code 2 when errors exist.

## `bms snapshots`

```sh
bms snapshots list [--target <TARGET>] [--json]
```

Lists snapshots on the resolved target (restic `snapshots` or local layout scan): id, run id, host id, timestamp, apps, `has_config`, backend, location.

## `bms abort`

```sh
bms abort <RUN_ID> [--json]
```

Cancel an active run via its cancellation token; the run ends with exit code 130. Run ids are ULIDs stored under `~/.local/state/backmystack/runs/`.

## `bms docs export`

```sh
bms docs export [--out <DIR>] [--json]
```

Generates VitePress Markdown action reference pages from the shared Action Registry (default output `docs/reference/actions`). Also seeds `docs/.vitepress/config.mts` when missing.

## `bms config restore`

Restore the bundled configuration (`bms-config/config.yaml` plus user plugin manifests under `bms-config/plugins/`) from a snapshot. Every backup includes this bundle. Existing config overwrite requires confirmation and automatically backs up the current configuration to the target first.

```sh
bms config restore [OPTIONS]
```

| Option | Description |
|---|---|
| `--target-name <NAME>` | Target name to use and keep as default after a fresh-install restore (default `restored` when `--path` is given) |
| `--path <PATH>` | Target repository path/URI (required on a fresh install without configured targets) |
| `--kind <KIND>` | Target kind when prompting a target (default `restic`; legacy `rsync`/`rclone` accepted) |
| `--password-env <VAR>` | Env var holding the restic password for the prompted target (default `RESTIC_PASSWORD`) |
| `--password-file <FILE>` | File containing the restic password for the prompted target |
| `--snapshot <SNAPSHOT>` | Configuration snapshot id (default: latest snapshot carrying a config bundle) |
| `--yes` | Confirm overwriting an existing configuration (or answer the interactive prompt) |
| `--json` | JSON outcome (`snapshot_id`, `target`, `prompted_target_kept`, `plugins_restored`, `pre_restore_config_snapshot`, `verified_files`) |

Fresh install: pass `--target-name`/`--path`; the prompted target is restored into the config and set as `default_target`. A running `bms serve` reloads config and plugins automatically after restore.

## `bms serve`

```sh
bms serve [--bind <BIND>] [--port <PORT>]
```

Defaults: `--bind 127.0.0.1 --port 8787`. Serves the embedded single-page web view and JSON API, runs the in-app scheduler, and watches `config.yaml` + plugin directories for live reload. Features:

- Web UI: Applications table (last backed up, backup/preview/restore), Discover, Plugins editor, Settings (targets/retention/config backup/restore), Schedules modal, live run log drawer with abort.
- Live reload: file watcher applies config/plugin edits automatically (errors keep previous config and are shown); Unix SIGHUP forces immediate reload (`systemctl --user reload backmystack` on the generated systemd unit; macOS `launchctl kill HUP gui/$(id -u)/com.backmystack.serve`).
- API endpoints under `/api/v1/`: `actions`, `overview`, `runs`, `runs/<id>/events` (SSE), `plugins`, `config`, `config/snapshots`, `config/restore`, `targets`, `retention`, `apps/pin`, `apps/remove`, `apps/accept-upgrade`, `schedules`.

## `bms service`

```sh
bms service print   [--bind <BIND>] [--port <PORT>]
bms service install [--bind <BIND>] [--port <PORT>] [--no-start] [--install-deps]
bms service status
bms service restart
bms service uninstall
```

Manages `bms serve` as an OS service so backups, schedules and the web UI run unattended:

- **Linux**: systemd user unit `~/.config/systemd/user/backmystack.service` (`Restart=on-failure`, `ExecReload=/bin/kill -HUP $MAINPID`), enabled and (re)started with `systemctl --user enable --now`. It then attempts `loginctl enable-linger $USER` so the service runs at boot without an active login (interactive installs may prompt for polkit authentication; if that fails or the install is non-interactive it prints the `sudo loginctl enable-linger $USER` hint instead).
- **macOS**: LaunchAgent `~/Library/LaunchAgents/com.backmystack.serve.plist` (`RunAtLoad`, `KeepAlive`, logs `~/Library/Logs/backmystack.log`).
- **Windows**: Scheduled Task `BackMyStack` at logon (`schtasks /SC ONLOGON /RL LIMITED`).

Options: `--bind`/`--port` for the served instance, `--no-start` (write definition only), `--install-deps` (non-interactively install missing prerequisites `restic` + `rclone` via pacman/apt/dnf/zypper/apk/brew/winget; `install` otherwise prompts when `restic` is missing). `install` also restarts an already-active service so a newly installed binary takes effect. `service restart` restarts the installed service (systemd user unit / launchd agent / Task Scheduler task) without rewriting its definition; useful after `install.sh` or a manual binary update. `status` and `uninstall` take no extra options beyond global flags.

## Configuration file

See [Configuration](/index#configuration) for `config.yaml` structure (targets, app overrides, schedules, env, retention). The CLI never rewrites `config.yaml` except `bms config restore`; UI/API edits and manual edits are both picked up by the running service's live reload.
