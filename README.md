<p align="center"><img src="docs/public/bms-logo.svg" width="440" alt="BackMyStack logo"></p>

# BackMyStack

Plugin-driven backups and restores for self hosted apps like Jellyfin, Immich, Vaultwarden, Nextcloud etc

BackMyStack is a single-binary backup tool targeted towards self-hosters. It makes it convenient and simple to do backups with plugins and discovery. The core is powered by proven tools like restic and rclone.

## Install

```sh
# Linux: install restic (rclone is optional, needed only for rclone: targets)
sudo pacman -S restic            # or: sudo apt install restic / brew install restic

# Build from source (installs bms and backmystack binaries)
cargo install --path .           # or: cargo build --release

# Run unattended as an OS service (systemd user unit / launchd agent / Task Scheduler)
bms service install              # prompts to install missing restic/rclone, add --install-deps for non-interactive
```

Prebuilt Linux/macOS/Windows binaries are attached to GitHub Releases. `bms serve` hosts the web UI, in-app scheduler and live reload at http://127.0.0.1:8787 by default.

## Docs

Full documentation, CLI reference, configuration, plugins and action API reference:
https://backmystack.github.io/backmystack/
