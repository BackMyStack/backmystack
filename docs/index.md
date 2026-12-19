---
layout: home
title: BackMyStack
hero:
  name: BackMyStack
  image:
    src: /bms-logo.svg
    alt: BackMyStack bms logo
  text: One backup tool for your self-hosted stack
  tagline: Plugin-driven backups and restores for self hosted apps like Jellyfin, Immich, Vaultwarden, Nextcloud etc
---

# BackMyStack

BackMyStack is a single-binary backup tool targeted towards self-hosters. It makes it convenient and simple to do backups with plugins and discovery. The core is powered by proven tools like restic and rclone.

The CLI shorthand is **`bms`**. See the [CLI Reference](/cli) for every command and option, and the [Action Reference](/reference/actions/) for the shared CLI/API actions.

<figure>
  <img src="/screenshots/webui-light.png" alt="BackMyStack web UI showing the Applications table" />
</figure>

## Prerequisites

Install `restic` (required for backups/restores): `sudo pacman -S restic` /
`sudo apt install restic` / `brew install restic`. `rclone` is optional and only
needed for `rclone:` targets (WebDAV/Drive/etc.); `rsync` only for legacy
targets. `bms service install` offers to install missing prerequisites with your
OS package manager. The web UI Settings page shows tool status badges.

## Install

```sh
# Linux / macOS: prebuilt release binary (no build needed; verifies SHA-256)
curl -fsSL https://raw.githubusercontent.com/BackMyStack/backmystack/main/install.sh | sh

# Windows (PowerShell)
powershell -c "irm https://raw.githubusercontent.com/BackMyStack/backmystack/main/install.ps1 | iex"

# Or build from source
cargo build --release   # binaries: target/release/backmystack and target/release/bms
```

Linux (x86_64/aarch64), macOS (Intel/Apple Silicon) and Windows (x64) release
binaries are attached to every GitHub Release. The install script supports
`--version <v>`, `--install-dir <dir>`, `BMS_VERSION` and `BMS_INSTALL_DIR`.

## Quick start

```sh
# 1. Configure a target and optional app overrides
bms discover --json
# 2. Preview what would be captured (no writes)
bms backup --dry-run
# 3. Run a backup
bms backup
# 4. List snapshots
bms snapshots list
# 5. Preview and run a restore (checksums verified; snapshot-recorded restore behavior)
bms restore <app> --dry-run
bms restore <app> --yes
# Restore configuration (config.yaml + user plugins) from a snapshot
bms config restore --snapshot latest --yes
# 6. Plugins
bms plugin list
bms plugin lint
# 7. Web view + in-app scheduler + live reload
bms serve --port 8787
# ...or run it unattended as an OS service (systemd/launchd/Task Scheduler)
bms service install
# 8. Restore bundled configuration (config.yaml + user plugins) on a fresh install
bms config restore --target-name restored --path /srv/backups/bms --snapshot latest
```

See the [CLI Reference](/cli) for all commands, flags, exit codes and environment variables.

## Configuration (`~/.config/backmystack/config.yaml`)

```yaml
host_id: nas
targets:
  local:
    path: /srv/backups/bms   # restic repo (auto-initialized); rclone:remote:path for remotes
    options:
      password_env: RESTIC_PASSWORD
    retention:
      keep_daily: 7
      keep_weekly: 4
default_target: local
apps:
  demo:
    plugin: demo          # pin a plugin
    entity: demo_container
    include_paths: [/srv/demo]   # manual overrides are supreme
    exclude_paths: [/srv/demo/cache]
plugin_dirs: []
docker_socket: /var/run/docker.sock
env: {}
```

Restic targets require a usable password. In Settings, a target whose password
is not configured (service environment variable not populated, missing/empty
password file or target Env vars) highlights the **Password env var** and
**Password file** fields in red and blocks **Save targets** (the API rejects
such saves too) until a password source is set. Each target row has a
**Generate** button that creates a random password in
`~/.config/backmystack/secrets/<target>.restic.pw` (mode 600) and fills the
Password file field. Password files are not part of the config backup bundle, so
save the generated password too.

Target layout (plain, browsable, restorable without BackMyStack):

```text
<target-root>/<host-id>/<YYYY-MM-DDTHH-MM-SSZ>_<ulid>/
  manifest.json
  checksums.sha256
  apps/<app-id>/
    data/      # include_paths mirrored under their absolute path
    dumps/     # pre_backup hook outputs (pg_dump, mysqldump, vzdump)
```

## Configuration backup

Every backup snapshot includes `bms-config/config.yaml` plus your user plugin
manifests (`~/.config/backmystack/plugins/`). Settings shows when the
configuration was last backed up and can restore it; on a brand-new install the
restore flow prompts for a target repository first and keeps it as default.

## Plugins

Built-in manifests live under `plugins/<app-id>/plugin.yaml` and are embedded in the
binary; user manifests in `~/.config/backmystack/plugins/<app-id>/plugin.yaml`
override them.

Each plugin declares matchers, `include_paths` / `exclude_paths`, the four hook
phases (`pre_backup`, `post_backup`, `pre_restore`, `post_restore`) and may
optionally supply a `restore` command that `bms restore <app>` runs:

```yaml
restore:
  context: container     # container | host
  command: [sh, -c, "pg_restore ..."]
  note: optional app-aware restore entrypoint
```

## Exit codes

| Code | Meaning |
|---|---|
| 0 | success |
| 1 | IO error |
| 2 | config or plugin validation error |
| 3 | discovery error |
| 4 | pre-hook failed (run aborted before sync) |
| 5 | sync failed |
| 6 | post-hook failed (snapshot preserved) |
| 7 | checksum verification failed |
| 130 | run aborted |

See the generated [Action Reference](/reference/actions/) for every action's CLI
invocation, web endpoint, hook phases, exit codes and sample dry-run output.
