# backmystack (`bms`)

Plugin-driven backups and restores for self hosted apps like Jellyfin, Immich, Vaultwarden, Nextcloud etc

backmystack is a single-binary backup tool targeted towards self-hosters. It makes it convenient and simple to do backups with plugins and discovery. The core is powered by proven tools like restic and rclone.

Docs: https://backmystack.github.io/backmystack/ (CLI reference: https://backmystack.github.io/backmystack/cli)

Unified, plugin-driven backup CLI and web view for Plain Docker, AppStore OSes
(CasaOS, Umbrel, Runtipi), Self-PaaS (Coolify, Dokploy) and Proxmox (VMs + LXCs).

Single Rust binary exposing `backmystack` and the CLI shorthand **`bms`** (same
entrypoint). Zero runtime dependencies beyond the host tools it orchestrates
(`rsync`, `rclone`, `restic`, Docker/Podman socket, `pct`/`qm`, `vzdump`).

## Prerequisites (new installs)

bms is a single binary but orchestrates host tools:

- **`restic`** - required for backups/restores (restic-only targets). Install e.g.
  `sudo pacman -S restic`, `sudo apt install restic`, `brew install restic`,
  `winget install restic.restic`.
- **`rclone`** - optional; needed only for `rclone:` repository targets (WebDAV, Drive, etc.).
- **`rsync`** - optional; legacy `kind: rsync` targets only.
- **Docker/Podman socket** - optional; container discovery.
- Proxmox CLI (`pct`/`qm`/`vzdump`) - optional; Proxmox plugin only.

`bms service install` checks for `restic` and offers to install missing
prerequisites (`restic` + `rclone`) with your OS package manager (pacman, apt,
dnf, zypper, apk, brew, winget); pass `--install-deps` for non-interactive
installs. The web UI Settings page shows tool status badges (restic required,
rclone optional).

## Build & test

```sh
cargo build --release    # target/release/bms and target/release/backmystack
cargo test               # unit + CLI integration tests
```

## CLI

```sh
# Global options: --json (machine-readable), --quiet (no streaming logs), -h/--help, -V/--version
bms backup [app...] [--target <name>] [--dry-run] [--accept-plugin-upgrade]
bms restore <app> [--snapshot <id>] [--target <name>] [--yes] [--dry-run] [--skip-verify]
bms discover
bms plugin list
bms plugin lint [path]
bms snapshots list [--target <name>]
bms abort <run-id>
bms docs export [--out <dir>]
bms config restore [--target-name <name>] [--path <repo>] [--kind <kind>]
                   [--password-env <var>|--password-file <file>]
                   [--snapshot <id>] [--yes]
bms serve [--bind 127.0.0.1] [--port 8787]
bms service print  [--bind <bind>] [--port <port>]
bms service install [--bind <bind>] [--port <port>] [--no-start] [--install-deps]
bms service status
bms service uninstall
```

Full reference (all options, exit codes, environment variables): https://backmystack.github.io/backmystack/cli

### Exit codes

| Code | Meaning |
|---|---|
| 0 | success |
| 1 | IO error |
| 2 | config or plugin validation error |
| 3 | discovery error |
| 4 | pre-hook failed (run aborted before any bytes sync) |
| 5 | sync failed |
| 6 | post-hook failed (snapshot preserved) |
| 7 | checksum verification failed |
| 8 | plugin upgrade requires confirmation (breaking major bump) |
| 130 | run aborted |

## Config (`~/.config/backmystack/config.yaml`)

```yaml
host_id: nas
targets:
  nas:
    path: /srv/backups/bms           # restic repo path (auto-initialized)
    options:
      password_env: RESTIC_PASSWORD  # or password_file: /path/to/pw
    retention:
      keep_daily: 7
      keep_weekly: 4
      keep_monthly: 6
      prune: true
  cloud:
    path: rclone:remote:backups/bms  # restic repo over rclone transport
    options:
      password_file: ~/.config/backmystack/restic.pw
default_target: nas
apps:
  immich:
    plugin: immich
    entity: immich_server
    include_paths: [/srv/immich/upload]   # manual overrides are supreme
    exclude_paths: [/srv/immich/upload/thumbs]
plugin_dirs: []
docker_socket: /var/run/docker.sock
env: {}
schedules:
  nightly:
    cron: "30 2 * * *"     # local time; 5-field, or 6-field with seconds
    apps: [immich, postgres]   # empty = all resolved apps
    target: nas
    enabled: true
    catch_up: true          # fire once on startup if an occurrence was missed
    dry_run: false
```

Environment overrides (useful for tests/containers):
`BACKMYSTACK_CONFIG_DIR`, `BACKMYSTACK_STATE_DIR`, `BACKMYSTACK_DOCKER_SOCKET`,
`BACKMYSTACK_LOG`.

Targets are **restic** repositories. Supported repo URIs include local paths,
`rclone:` remotes, and restic's native cloud backends (`s3:`, `b2:`, `rest:`,
`sftp:`, ...). Repositories are initialized automatically on first backup.

Per-target restic options:

```yaml
targets:
  s3:
    path: s3:https://s3.amazonaws.com/bucket/bms
    options:
      password_file: ~/.config/backmystack/restic.pw  # or password_env: RESTIC_PASSWORD
      cache_dir: ~/.cache/restic
      compression: max                                 # auto | off | max
    env:
      AWS_ACCESS_KEY_ID: ...
      AWS_SECRET_ACCESS_KEY: ...
    retention:                 # optional; falls back to default_retention
      keep_last: 3
      keep_daily: 7
      keep_weekly: 4
      keep_monthly: 6
      prune: true
default_retention:             # global default retention (Settings > Configure retention defaults)
  keep_daily: 7
  keep_weekly: 4
  prune: true
```

Retention runs `restic forget --host <host_id> --keep-* --prune` after each
successful push; targets with no `retention` use `default_retention`. The
`SyncBackend` trait in `src/sync/` (registered via `sync::builtin_backends()`)
stays modular so future backends can be added (legacy `rsync`/`rclone` kinds
remain accepted in config for compatibility).

## Snapshots

Plain, browsable layout, restorable without backmystack:

```text
<target-root>/<host-id>/<YYYY-MM-DDTHH-MM-SSZ>_<ulid>/
  manifest.json          # host, timestamp, apps, plugin versions, hooks
  checksums.sha256       # SHA-256 of every file under apps/
  apps/<app-id>/
    data/                # include_paths mirrored under their absolute path
    dumps/               # pre_backup hook outputs (pg_dump, mysqldump, vzdump)
```

## Plugins

Built-ins live in `plugins/<app-id>/plugin.yaml` and are embedded in the binary:
popular self-hosted apps (`immich`, `nextcloud`, `jellyfin`, `paperless-ngx`,
`vaultwarden`, `gitea`, `grafana`, `home-assistant`), databases (`postgres`),
infra (`proxmox-lxc`) and the `docker-generic` fallback. Apps with a separate
database container (Immich, Nextcloud, Paperless-ngx) rely on the `postgres`
plugin to back up that container (its `pg_dump` preset resolves the DB/user from
the container's `POSTGRES_USER`/`POSTGRES_DB` by default; override per app with
`hook_options.pg_dump`). Plugin manifests are loaded in layers (later wins): embedded
built-ins -> repo/source `plugins/` -> `~/.config/backmystack/plugins/` ->
`plugin_dirs`. So user config manifests always override the source tree and the
embedded defaults; duplicate matchers across plugins are reported as lint
warnings (lowest plugin id wins deterministically).

`docker-generic` is a **fallback plugin**: its matcher sets `fallback: true` and
`runtimes: [docker, podman]`, so it only resolves containers that no specific
plugin matched and that expose bind mounts (app id = container-name slug,
include paths = all mount sources). It backs up raw mounts without hooks; use a
dedicated plugin or pin an explicit app for databases. Specific plugins and
explicit pins always win.

- Four hook phases: `pre_backup`, `post_backup`, `pre_restore`, `post_restore`.
- Hooks are `preset` (`pg_dump`, `mysqldump`, `vzdump`), `exec` (argv + context
  `container`/`host`), or `shell` (escape hatch, warned by lint).
- `exec` hooks support `stdout_file` (write hook stdout to a host artifact, used
  by DB dump presets to stream dumps out of containers into the snapshot) and
  `stdin_file` (feed a host file into the hook's stdin, used by `post_restore`
  to replay dumps into a database container).
- `BACKMYSTACK_*` contract: `BACKMYSTACK_RUN_ID`, `BACKMYSTACK_APP_ID`,
  `BACKMYSTACK_PHASE`, `BACKMYSTACK_STAGE_DIR`, `BACKMYSTACK_CONTAINER_ID`,
  `BACKMYSTACK_DRY_RUN`.
- Optional per-plugin restore entrypoint satisfied by `bms restore <app>`:

```yaml
restore:
  context: container   # or host
  command: [sh, -c, "echo app-aware restore"]
  note: optional note shown in docs/dry-run
```

During `bms restore`, data files are copied back first, then the plugin's
`restore` command runs (if declared), then `post_restore` hooks rehydrate
databases/services.

### App identity and overrides

- Auto-resolved apps get an **entity-derived app id** (container/LXC/host name
  slug, deduped with `-2`, ...), so two instances of the same plugin never
  collide; explicitly configured `apps.<id>` entries keep their config key.
- `config.yaml` app entries store only deliberate differences from the plugin:
  empty `include_paths` inherits plugin defaults and mount mapping; non-empty
  replaces them. Plugin `exclude_paths` still apply (remapped to host sources)
  and app `exclude_paths` are appended.
- Per-app hook tuning without copying a plugin:

```yaml
apps:
  immich_server:
    plugin: immich
    hook_options:
      pg_dump:
        database: immich_prod
    # or replace the plugin hook set entirely:
    # hooks:
    #   pre_backup: [...]
    #   post_backup: []
```

- Web UI row expander: **Edit app** edits plugin pin, entity and
  include/exclude overrides (empty fields inherit defaults); **Remove app** sends
  the entity back to Discover.

### Plugin versioning and breaking upgrades

- Plugin `version` is `major[.minor[.patch]]` (default `1.0.0`).
  **Minor/patch changes must stay backwards compatible** and apply automatically
  (added include/exclude paths, new optional preset options, etc.).
- **Major bumps are breaking** and must ship `upgrade_notes`:

```yaml
version: 2.0.0
upgrade_notes:
  "2.0.0": "dump file renamed to dump.sql; review hook_options"
```

- After a successful backup, bms records the plugin version per app
  (`~/.local/state/backmystack/plugin_versions.json`). When the resolved plugin
  major version is newer, the app is flagged **upgrade needed**: backups exit
  with code 8 until the user accepts (`bms backup --accept-plugin-upgrade`, or
  the **Accept vX** button in the app row expander in the web UI, which stores
  `apps.<id>.plugin_version`). Dry-runs still show the plan and the upgrade note.
- Snapshots record the effective restore hooks and restore command
  (`manifest.json` schema_version 2), and `bms restore` prefers the snapshot's
  recorded behavior, so old snapshots keep restoring exactly as they were taken
  even after a plugin's restore command changes.
- `bms plugin lint` warns when a local override is older than the embedded
  built-in or when two plugins declare overlapping matchers.

## Run as a service (unattended scheduler + web UI)

`bms serve` hosts the web UI and the in-app scheduler, so it should run under an
OS supervisor:

```sh
bms service print              # show the generated unit/plist/task
bms service install            # write definition + enable + start
bms service install --no-start # write only
bms service status
bms service uninstall
```

- **Linux**: systemd user unit `~/.config/systemd/user/backmystack.service`
  (`systemctl --user status backmystack`, logs: `journalctl --user -u backmystack -f`).
  Run `sudo loginctl enable-linger $USER` so it keeps running after logout.
- **macOS**: LaunchAgent `~/Library/LaunchAgents/com.backmystack.serve.plist`
  (logs: `~/Library/Logs/backmystack.log`).
- **Windows**: Scheduled Task `BackMyStack` at logon (`schtasks /Query /TN BackMyStack /V`).
- Options: `--bind 127.0.0.1 --port 8787`.

## Configuration backup and restore

Every backup snapshot automatically bundles the user's configuration under
`bms-config/` inside the snapshot:

- `bms-config/config.yaml` (targets, app overrides, schedules, env, retention defaults)
- `bms-config/plugins/<id>/plugin.yaml` from `~/.config/backmystack/plugins/`
  (custom/new plugins and user overrides)

The snapshot manifest records the bundle (`config` field) and checksums include
the `bms-config/` files. Runtime state (`runs/`, scheduler state, plugin version
state) and external secret files (`password_file`, `rclone.conf`) are not bundled.

Settings shows the last configuration backup and a **Restore config…** option:

- Fresh install (no target configured): the modal prompts for a restic/other
  target (name, repo path/URI, password env or password file), lists snapshots
  carrying a config bundle, restores `config.yaml` + user plugins, keeps the
  prompted target and sets it as the default target.
- Existing install: requires explicit confirmation, and automatically backs up
  the current configuration to the target as a config-only snapshot first.

CLI: `bms config restore`:

```sh
# Fresh install: prompt the target repository, keep it as default
bms config restore --target-name restored --path /srv/backups/bms \
  --password-file ~/.config/backmystack/restic.pw --snapshot latest

# Existing install: uses the configured default target; confirm overwrite
bms config restore --yes
```

Options: `--target-name`, `--path`, `--kind` (default restic), `--password-env`,
`--password-file`, `--snapshot` (default latest), `--yes`, `--json`.
Existing config overwrite requires confirmation (interactive prompt or `--yes`)
and auto-backs-up the current configuration first. A running `bms serve` reloads
config/plugins automatically after a restore.

API: `POST /api/v1/config/snapshots` (optional prompted target) and
`POST /api/v1/config/restore` (`{snapshot, yes, target?}`).

## Live reload (file edits while `bms serve` runs)

`bms serve` watches `config.yaml` and the plugin directories (`~/.config/backmystack/plugins/`,
repo/source plugins dir, `plugin_dirs`) with a lightweight mtime/size fingerprint
poll every 1.5s, so manual file edits behave like UI edits:

- Valid changes to `config.yaml` or plugin manifests are applied in-process
  (config, host_id, plugins reloaded atomically; scheduler picks up new config
  on its next tick).
- Invalid config/plugins keep the previous working configuration and surface the
  error in Settings ("Live reload error") and `bms serve` logs; fixing the file
  clears it.
- Unix: `SIGHUP` forces an immediate reload. The systemd unit includes
  `ExecReload=/bin/kill -HUP $MAINPID` so `systemctl --user reload backmystack`
  works; on macOS use `launchctl kill HUP gui/$(id -u)/com.backmystack.serve`.
  Windows has no Unix signals, so the file watcher covers it.
- `GET /api/v1/overview` includes `reload: {last_reload_at, last_reload_error, generation}`.

## Scheduling (in-app, `bms serve`)

`bms serve` runs a tokio scheduler loop (cron expressions via `croner`, local
timezone, persisted fire state at `~/.local/state/backmystack/scheduler.json`):

- Schedules are defined under `schedules:` in `config.yaml`, or per app via the
  🕒 schedule button on each Applications row in the web view (modal supports
  presets, custom cron, target, enabled/catch-up/dry-run, run-now, delete).
- Leader lock (`locks/scheduler.lock`) ensures only one `bms serve` schedules;
  other instances report “scheduler inactive” without double-running.
- Missed occurrences: if the daemon was down across a scheduled time, a
  schedule with `catch_up: true` fires once on startup; otherwise it is skipped
  and counted in `skipped_missed`.
- Fired schedules launch the normal `backup.run` action, so runs show up in
  Recent runs/activity, respect per-target locks, and can be aborted.
- API: `GET /api/v1/schedules`, `PUT/DELETE /api/v1/schedules/<name>`,
  `POST /api/v1/schedules/<name>/toggle`.

## Web view (`bms serve`)

Served by the binary with embedded zero-build SPA (no CDN/framework). Full peer
to the CLI, sharing the same `ActionService` and file-backed state
(`~/.local/state/backmystack/runs/<ulid>/{meta.json,events.jsonl}`):

- `GET /api/v1/actions`, `POST /api/v1/actions/<id>` (JSON params incl. `dry_run`)
- `GET /api/v1/runs`, `GET /api/v1/runs/<id>`
- `POST /api/v1/runs/<id>/abort`, `GET /api/v1/runs/<id>/events` (SSE replay + live)
- `GET /api/v1/plugins`, `GET/PUT /api/v1/plugins/<id>` (edit manifests)
- `GET/PUT /api/v1/config` (targets, path overrides)

## Code layout and extension points

- `src/plugin/` - manifest schema, loader (layered dirs), lint; `effective.rs` merges plugin defaults with per-app hook overrides
- `src/discovery/` - runtime discoverers + deterministic matcher; entity-derived app ids
- `src/sync/` - `SyncBackend` trait and `builtin_backends()` registry (add future storage backends there)
- `src/hooks/` - hook runner, `BACKMYSTACK_*` env contract, presets
- `src/engine/` - backup/restore pipelines, manifests, checksum verification
- `src/actions/` - shared Action Registry/Service (CLI, web API, docs export)
- `src/scheduler.rs` - in-app cron loop with leader lock and persisted state
- `src/service.rs` - OS service installers (systemd/launchd/Task Scheduler)
- `src/web/` + `web/` - axum API/SSE and embedded zero-build SPA
- `plugins/<id>/plugin.yaml` - built-in embedded recipes

## Docs

VitePress action reference lives in `docs/` (`docs/index.md`, generated pages
under `docs/reference/actions/`, `.vitepress/config.ts`). Regenerate with:

```sh
bms docs export --out docs/reference/actions
```

The site is static and separate: no runtime/build dependency is added to the
shipped CLI or web UI.
