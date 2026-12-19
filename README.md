<p align="center"><img src="docs/public/bms-logo.svg" width="110" alt="BackMyStack logo"></p>

# BackMyStack

Plugin-driven backups and restores for self hosted apps like Jellyfin, Immich, Vaultwarden, Nextcloud etc

BackMyStack is a single-binary backup tool targeted towards self-hosters. It makes it convenient and simple to do backups with plugins and discovery. The core is powered by proven tools like restic and rclone.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/public/screenshots/webui-dark.png">
  <img src="docs/public/screenshots/webui-light.png" alt="BackMyStack web UI showing the Applications table" width="900">
</picture>

## Install

```sh
# Linux / macOS: download the prebuilt release binary (no build needed)
curl -fsSL https://raw.githubusercontent.com/BackMyStack/backmystack/main/install.sh | sh

# Windows (PowerShell)
powershell -c "irm https://raw.githubusercontent.com/BackMyStack/backmystack/main/install.ps1 | iex"

# Then run unattended as an OS service (systemd user unit / launchd agent / Task Scheduler)
bms service install              # prompts to install missing restic/rclone, add --install-deps for non-interactive
```

Linux (x86_64/aarch64), macOS (Intel/Apple Silicon) and Windows (x64) binaries are attached to every GitHub Release. The installer verifies SHA-256 checksums and puts `bms` and `backmystack` in `~/.local/bin` (Linux/macOS; `BMS_VERSION` and `BMS_INSTALL_DIR` supported). After installing a new binary, run `bms service restart` to reload an already-installed service. Alternatively build from source with `cargo install --path .` (or `cargo build --release`). `bms serve` hosts the web UI, in-app scheduler and live reload at http://127.0.0.1:8787 by default.

## Docs

Full documentation, CLI reference, configuration, plugins and action API reference:
https://backmystack.github.io/backmystack/
