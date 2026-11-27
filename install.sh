#!/bin/sh
# mtp-speed-test installer for Linux and macOS.
#
#   curl -fsSL https://raw.githubusercontent.com/sulthonuladib/mtp-speed-test/main/install.sh | sh
#
# Options (flags or environment variables):
#   --dir <path>        install directory            (MTP_SPEED_TEST_INSTALL_DIR, default: ~/.local/bin)
#   --version <tag>     release to install           (MTP_SPEED_TEST_VERSION, default: latest)
#   --repo <owner/name> repository to download from  (MTP_SPEED_TEST_REPO, default: sulthonuladib/mtp-speed-test)
#
# Advanced: MTP_SPEED_TEST_DOWNLOAD_BASE replaces
# https://github.com/<repo>/releases/download (mirrors/offline installs); pair it with --version.

set -eu

BIN_NAME="mtp-speed-test"
REPO="${MTP_SPEED_TEST_REPO:-sulthonuladib/mtp-speed-test}"
INSTALL_DIR="${MTP_SPEED_TEST_INSTALL_DIR:-}"
VERSION="${MTP_SPEED_TEST_VERSION:-}"
DOWNLOAD_BASE="${MTP_SPEED_TEST_DOWNLOAD_BASE:-}"

info() { printf '%s\n' "$*"; }
warn() { printf 'warning: %s\n' "$*" >&2; }
err() { printf 'error: %s\n' "$*" >&2; exit 1; }

usage() {
    cat <<EOF
Install $BIN_NAME (a USB MTP speed test for Android phones).

Usage: install.sh [options]

  -d, --dir <path>        install directory (default: ~/.local/bin)
  -v, --version <tag>     release tag to install, e.g. v0.1.0 (default: latest)
  -r, --repo <owner/repo> GitHub repository (default: $REPO)
  -h, --help              show this help

Environment:
  MTP_SPEED_TEST_INSTALL_DIR   install directory
  MTP_SPEED_TEST_VERSION       release tag
  MTP_SPEED_TEST_REPO          owner/repo
  MTP_SPEED_TEST_DOWNLOAD_BASE alternative release download base URL

After installing, the script prints how to put the binary on your PATH.
MTP transfers themselves require Linux with gvfs (gvfs-mtp) and libmtp.
EOF
}

while [ $# -gt 0 ]; do
    case "$1" in
        -h | --help)
            usage
            exit 0
            ;;
        -d | --dir)
            [ $# -ge 2 ] || err "--dir needs a value"
            INSTALL_DIR="$2"
            shift 2
            ;;
        -v | --version)
            [ $# -ge 2 ] || err "--version needs a value"
            VERSION="$2"
            shift 2
            ;;
        -r | --repo)
            [ $# -ge 2 ] || err "--repo needs a value"
            REPO="$2"
            shift 2
            ;;
        *)
            err "unknown argument: $1 (try --help)"
            ;;
    esac
done

# ~/.local/bin by default; expand a leading ~ if it was passed unexpanded.
if [ -z "$INSTALL_DIR" ]; then
    INSTALL_DIR="$HOME/.local/bin"
fi
case "$INSTALL_DIR" in
    "~") INSTALL_DIR="$HOME" ;;
    "~/"*) INSTALL_DIR="$HOME/${INSTALL_DIR#\~/}" ;;
esac

command -v curl >/dev/null 2>&1 || err "curl is required"
command -v tar >/dev/null 2>&1 || err "tar is required"

# --- platform detection -------------------------------------------------------
kernel="$(uname -s 2>/dev/null || echo unknown)"
machine="$(uname -m 2>/dev/null || echo unknown)"

case "$kernel" in
    Linux) os=linux ;;
    Darwin) os=darwin ;;
    *)
        err "unsupported OS '$kernel'; MTP needs Linux (gvfs). On Windows use install.ps1 instead."
        ;;
esac

case "$machine" in
    x86_64 | amd64) arch=amd64 ;;
    aarch64 | arm64) arch=arm64 ;;
    *) err "unsupported architecture '$machine' (only amd64 and arm64 are built)" ;;
esac

case "$os-$arch" in
    linux-amd64) target=x86_64-unknown-linux-musl ;;
    linux-arm64) target=aarch64-unknown-linux-musl ;;
    darwin-amd64) target=x86_64-apple-darwin ;;
    darwin-arm64) target=aarch64-apple-darwin ;;
    *) err "no build for $os-$arch" ;;
esac

# --- resolve version ----------------------------------------------------------
if [ -z "$VERSION" ]; then
    if [ -n "$DOWNLOAD_BASE" ]; then
        err "set --version (or MTP_SPEED_TEST_VERSION) when using MTP_SPEED_TEST_DOWNLOAD_BASE"
    fi
    latest="$(curl -fsSL -o /dev/null -w '%{url_effective}' "https://github.com/$REPO/releases/latest")" ||
        err "could not resolve the latest release of $REPO"
    case "$latest" in
        */releases/tag/*) VERSION="${latest##*/}" ;;
        *) err "could not resolve the latest release of $REPO (got: $latest)" ;;
    esac
fi
VERSION="${VERSION#v}"
[ -n "$VERSION" ] || err "empty version"
tag="v$VERSION"

if [ -n "$DOWNLOAD_BASE" ]; then
    base="${DOWNLOAD_BASE%/}"
else
    base="https://github.com/$REPO/releases/download"
fi

asset="${BIN_NAME}-${VERSION}-${target}.tar.gz"
url="$base/$tag/$asset"

# --- download -----------------------------------------------------------------
tmp="$(mktemp -d "${TMPDIR:-/tmp}/${BIN_NAME}.XXXXXX")" || err "cannot create a temporary directory"
trap 'rm -rf "$tmp"' EXIT HUP INT TERM

info "Installing $BIN_NAME $VERSION for $target"
info "Downloading $url"
curl -fsSL "$url" -o "$tmp/$asset" || err "download failed: $url"

# Verify the checksum when the release provides one.
if curl -fsSL "$base/$tag/SHA256SUMS" -o "$tmp/SHA256SUMS" 2>/dev/null; then
    expected="$(awk -v a="$asset" '{ n = $2; sub(/^\.\//, "", n); if (n == a) { print $1; exit } }' "$tmp/SHA256SUMS")"
    if [ -n "$expected" ]; then
        actual=""
        if command -v sha256sum >/dev/null 2>&1; then
            actual="$(sha256sum "$tmp/$asset" | awk '{ print $1 }')"
        elif command -v shasum >/dev/null 2>&1; then
            actual="$(shasum -a 256 "$tmp/$asset" | awk '{ print $1 }')"
        fi
        if [ -n "$actual" ] && [ "$actual" != "$expected" ]; then
            err "checksum mismatch for $asset (expected $expected, got $actual)"
        fi
        [ -n "$actual" ] && info "Checksum verified"
    fi
fi

# --- extract and install ------------------------------------------------------
tar -xzf "$tmp/$asset" -C "$tmp" || err "cannot extract $asset"
bin="$tmp/${BIN_NAME}-${VERSION}-${target}/$BIN_NAME"
if [ ! -f "$bin" ]; then
    bin="$(find "$tmp" -type f -name "$BIN_NAME" | head -n 1)"
fi
[ -n "$bin" ] && [ -f "$bin" ] || err "binary not found inside $asset"

mkdir -p "$INSTALL_DIR" || err "cannot create $INSTALL_DIR"
dest="$INSTALL_DIR/$BIN_NAME"
if command -v install >/dev/null 2>&1; then
    install -m 0755 "$bin" "$dest" || err "cannot install to $dest"
else
    cp "$bin" "$dest" && chmod 0755 "$dest" || err "cannot install to $dest"
fi

installed_version="$("$dest" --version 2>/dev/null || true)"
[ -n "$installed_version" ] || installed_version="$BIN_NAME $VERSION"
info "Installed $installed_version to $dest"

# --- PATH ---------------------------------------------------------------------
on_path=0
case ":$PATH:" in
    *":$INSTALL_DIR:"*) on_path=1 ;;
esac

printf '\n'
if [ "$on_path" -eq 1 ]; then
    info "$INSTALL_DIR is already on your PATH. Try:"
    info "  $BIN_NAME --help"
else
    info "$INSTALL_DIR is not on your PATH yet."
    info "Add it once, then open a new terminal:"
    info ""
    info "  bash:  echo 'export PATH=\"$INSTALL_DIR:\$PATH\"' >> ~/.bashrc && . ~/.bashrc"
    info "  zsh:   echo 'export PATH=\"$INSTALL_DIR:\$PATH\"' >> ~/.zshrc  && . ~/.zshrc"
    info "  fish:  fish_add_path $INSTALL_DIR"
    info ""
    info "Or run it directly right now:"
    info "  $dest --help"
fi

case "$kernel" in
    Linux)
        info ""
        info "Next: unlock the phone, then run $BIN_NAME"
        info "  MTP backend: pick \"File transfer / MTP\" (needs gvfs-mtp + libmtp)"
        info "  ADB backend: enable USB debugging and authorise this computer (needs adb)"
        info "Press a in the TUI to switch backends, or start with: $BIN_NAME --backend adb"
        ;;
    *)
        info ""
        warn "this build cannot reach a phone over MTP/adb: that needs Linux with gvfs/libmtp or adb."
        ;;
esac
