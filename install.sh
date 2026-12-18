#!/bin/sh
# BackMyStack (bms) installer: download a prebuilt release binary (no build needed).
# Usage: curl -fsSL https://raw.githubusercontent.com/BackMyStack/backmystack/main/install.sh | sh
# Options/env:
#   --version <v>      install a specific release (default: latest)
#   --install-dir <d>  destination directory (default: ~/.local/bin)
#   BMS_VERSION, BMS_INSTALL_DIR, BMS_REPO (default BackMyStack/backmystack)
#   BMS_DOWNLOAD_BASE  override release download base (for mirrors/tests)
set -eu

REPO="${BMS_REPO:-BackMyStack/backmystack}"
INSTALL_DIR="${BMS_INSTALL_DIR:-$HOME/.local/bin}"
VERSION="${BMS_VERSION:-}"

usage() {
  cat <<'USAGE'
BackMyStack (bms) installer

Downloads a prebuilt release of bms for this OS/architecture, verifies its
SHA-256 checksum, and installs `bms` and `backmystack` binaries.

Options:
  --version <v>       Release version to install (default: latest)
  --install-dir <d>   Destination directory (default: ~/.local/bin)
  -h, --help          Show this help

Environment:
  BMS_VERSION, BMS_INSTALL_DIR, BMS_REPO, BMS_DOWNLOAD_BASE
USAGE
}

while [ $# -gt 0 ]; do
  case "$1" in
    --version) [ $# -ge 2 ] || { echo "error: --version needs a value" >&2; exit 2; }; VERSION="$2"; shift 2 ;;
    --version=*) VERSION="${1#*=}"; shift ;;
    --install-dir) [ $# -ge 2 ] || { echo "error: --install-dir needs a value" >&2; exit 2; }; INSTALL_DIR="$2"; shift 2 ;;
    --install-dir=*) INSTALL_DIR="${1#*=}"; shift ;;
    -h|--help) usage; exit 0 ;;
    *) echo "error: unknown argument: $1" >&2; usage >&2; exit 2 ;;
  esac
done

say() { printf '%s\n' "$*"; }
err() { printf 'error: %s\n' "$*" >&2; exit 1; }
need() { command -v "$1" >/dev/null 2>&1 || err "required tool '$1' not found in PATH"; }

need uname
need tar
need curl

os=$(uname -s)
arch=$(uname -m)
case "$os" in
  Linux) os=linux ;;
  Darwin) os=darwin ;;
  *) err "unsupported OS '$os' (Linux and macOS are supported by install.sh; on Windows use install.ps1)" ;;
esac
case "$arch" in
  x86_64|amd64) arch=x86_64 ;;
  arm64|aarch64) arch=aarch64 ;;
  *) err "unsupported architecture '$arch'" ;;
esac
case "$os-$arch" in
  linux-x86_64) target="x86_64-unknown-linux-gnu" ;;
  linux-aarch64) target="aarch64-unknown-linux-gnu" ;;
  darwin-x86_64) target="x86_64-apple-darwin" ;;
  darwin-aarch64) target="aarch64-apple-darwin" ;;
  *) err "no prebuilt binary for $os/$arch" ;;
esac

if [ -z "$VERSION" ]; then
  need sed
  need grep
  api="https://api.github.com/repos/$REPO/releases/latest"
  json=$(curl -fsSL "$api") || err "could not query latest release from $api (check network access or pass --version)"
  tag=$(printf '%s' "$json" | grep -o '"tag_name"[[:space:]]*:[[:space:]]*"[^"]*"' | head -n 1 | sed 's/.*"\([^"]*\)"$/\1/')
  [ -n "$tag" ] || err "no published releases found for $REPO; use --version <v> or build from source (cargo install --path .)"
  VERSION="${tag#v}"
else
  tag="v${VERSION#v}"
  VERSION="${VERSION#v}"
fi

asset="backmystack-${VERSION}-${target}.tar.gz"
base="${BMS_DOWNLOAD_BASE:-https://github.com/$REPO/releases/download}"
url="${base}/${tag}/${asset}"
say "Downloading BackMyStack ${VERSION} (${target})..."
tmp=$(mktemp -d 2>/dev/null || mktemp -d -t bms-install)
cleanup() { rm -rf "$tmp"; }
trap cleanup EXIT INT TERM

curl -fsSL -o "$tmp/$asset" "$url" || err "download failed: $url"
curl -fsSL -o "$tmp/$asset.sha256" "$url.sha256" || err "checksum download failed: $url.sha256"

if command -v sha256sum >/dev/null 2>&1; then
  (cd "$tmp" && sha256sum -c "$asset.sha256" >/dev/null) || err "SHA-256 verification failed for $asset"
elif command -v shasum >/dev/null 2>&1; then
  (cd "$tmp" && shasum -a 256 -c "$asset.sha256" >/dev/null) || err "SHA-256 verification failed for $asset"
else
  say "note: sha256sum/shasum not found; skipping checksum verification"
fi

tar -xzf "$tmp/$asset" -C "$tmp" || err "failed to extract $asset"
dir="$tmp/backmystack-${VERSION}-${target}"
[ -d "$dir" ] || err "unexpected archive layout (missing $dir)"
mkdir -p "$INSTALL_DIR"
install -m 0755 "$dir/bms" "$INSTALL_DIR/bms" 2>/dev/null || { cp "$dir/bms" "$INSTALL_DIR/bms" && chmod 0755 "$INSTALL_DIR/bms"; }
install -m 0755 "$dir/backmystack" "$INSTALL_DIR/backmystack" 2>/dev/null || { cp "$dir/backmystack" "$INSTALL_DIR/backmystack" && chmod 0755 "$INSTALL_DIR/backmystack"; }

say "Installed $INSTALL_DIR/bms ($("$INSTALL_DIR/bms" --version 2>/dev/null || echo "backmystack ${VERSION}"))"
say "and $INSTALL_DIR/backmystack"
case ":${PATH:-}:" in
  *":$INSTALL_DIR:"*) ;;
  *) say "Note: $INSTALL_DIR is not in your PATH. Add it with: export PATH=\"$INSTALL_DIR:\$PATH\"" ;;
esac
cat <<'NEXT'
Next steps:
  bms service install    # run unattended (systemd/launchd/Task Scheduler); prompts to install restic/rclone if missing
  bms serve              # or run the web UI + scheduler in the foreground (http://127.0.0.1:8787)
Docs: https://backmystack.github.io/backmystack/
NEXT
