#!/bin/sh
# Installs RoVibe and what it works with, for the current user (no root):
#   1. the app: `rovibe` and `rovibe-app` in ~/.local/bin, the launcher and the icon (scripts/install-local.sh);
#   2. the code checkers agents use, when missing: luau-lsp, selene, StyLua, Rojo, luauperf, Lune; then the Roblox API types;
#   3. RoVibe's plugin in Roblox Studio, run through TuxBlox.
#
# TuxBlox (https://tuxblox.net) is a dependency: install it, open Roblox Studio with it once, then run this.
# This script does not install TuxBlox or Studio.
#
#   scripts/install.sh                     everything
#   scripts/install.sh --no-tools          skip the code checkers
#   scripts/install.sh --no-plugin         skip the Studio plugin (and the TuxBlox check)
#   scripts/install.sh --plugins-dir DIR   Studio's plugins folder (Studio: Plugins > Plugins Folder)
#   scripts/install.sh --uninstall         removes the app and the plugin (not the checkers)
set -eu
cd "$(dirname "$0")/.."
BIN="${XDG_BIN_HOME:-$HOME/.local/bin}"
TUXBLOX_ID=net.tuxblox.TuxBlox
TUXBLOX_ROBLOX="$HOME/.var/app/$TUXBLOX_ID/data/tuxblox/roblox"

TOOLS=1
PLUGIN=1
PLUGINS_DIR=""
UNINSTALL=0
while [ $# -gt 0 ]; do
  case "$1" in
    --no-tools) TOOLS=0 ;;
    --no-plugin) PLUGIN=0 ;;
    --plugins-dir) shift; PLUGINS_DIR="${1:?--plugins-dir needs a folder}" ;;
    --uninstall) UNINSTALL=1 ;;
    -h|--help) sed -n '2,14p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) echo "unknown option: $1 (see --help)" >&2; exit 2 ;;
  esac
  shift
done

say() { printf '\n\033[1m==> %s\033[0m\n' "$*"; }
warn() { printf '\033[33m!! %s\033[0m\n' "$*" >&2; }
has() { command -v "$1" >/dev/null 2>&1; }
export PATH="$BIN:$HOME/.cargo/bin:$PATH"

# Studio's plugins folder: the one given, else TuxBlox's (once Studio has been downloaded).
plugins_dir() {
  if [ -n "$PLUGINS_DIR" ]; then
    echo "$PLUGINS_DIR"
  elif [ -d "$TUXBLOX_ROBLOX" ]; then
    echo "$TUXBLOX_ROBLOX/Plugins"
  fi
}

if [ "$UNINSTALL" = 1 ]; then
  scripts/install-local.sh --uninstall
  d="$(plugins_dir)"
  [ -n "$d" ] && rm -fv "$d/RoVibe.rbxmx"
  exit 0
fi

# --- Before building anything: what cannot be installed from here --------------------------------
missing=""
has cargo || missing="$missing\n  - Rust (cargo): https://rustup.rs"
if has pkg-config; then
  for lib in gtk4 libadwaita-1 vte-2.91-gtk4; do
    pkg-config --exists "$lib" || missing="$missing\n  - $lib (development files)"
  done
else
  missing="$missing\n  - pkg-config"
fi
if [ "$PLUGIN" = 1 ] && ! { has flatpak && flatpak info "$TUXBLOX_ID" >/dev/null 2>&1; } \
  && [ ! -d "$HOME/.tuxblox" ] && [ -z "$PLUGINS_DIR" ]; then
  missing="$missing\n  - TuxBlox, to run Roblox Studio: https://tuxblox.net (or --no-plugin)"
fi
if [ -n "$missing" ]; then
  printf 'RoVibe needs, first:%b\n' "$missing" >&2
  cat >&2 <<'EOF'

GTK 4, libadwaita and VTE:
  Arch Linux:      sudo pacman -S gtk4 libadwaita vte4 pkgconf
  Debian / Ubuntu: sudo apt install pkg-config libgtk-4-dev libadwaita-1-dev libvte-2.91-gtk4-dev
  Fedora:          sudo dnf install pkgconf gtk4-devel libadwaita-devel vte291-gtk4-devel
EOF
  exit 1
fi
has claude || warn "Claude Code is not installed: RoVibe's agents run on it (https://claude.com/claude-code)."

# --- 1. The app -------------------------------------------------------------------------------------
say "Building and installing RoVibe"
scripts/install-local.sh

# --- 2. The code checkers ---------------------------------------------------------------------------
if [ "$TOOLS" = 1 ]; then
  say "Code checkers (luau-lsp, selene, StyLua, Rojo, luauperf, Lune)"
  for t in selene:selene stylua:stylua rojo:rojo luauperf:luauperf lune:lune; do
    cmd="${t%%:*}"; crate="${t#*:}"
    if has "$cmd"; then
      echo "ok: $cmd ($(command -v "$cmd"))"
    else
      echo "installing $cmd (cargo install $crate, a few minutes)…"
      cargo install --locked "$crate" || warn "$cmd could not be installed: RoVibe skips that check."
    fi
  done
  if has luau-lsp; then
    echo "ok: luau-lsp ($(command -v luau-lsp))"
  elif ! has unzip; then
    warn "luau-lsp is missing and unzip is not installed: install unzip, or luau-lsp from https://github.com/JohnnyMorganz/luau-lsp/releases"
  else
    case "$(uname -m)" in
      x86_64) arch=x86_64 ;;
      aarch64|arm64) arch=arm64 ;;
      *) arch="" ;;
    esac
    tmp="$(mktemp -d)"
    got=0
    if [ -n "$arch" ]; then
      for asset in "luau-lsp-linux-$arch.zip" luau-lsp-linux.zip; do
        url="https://github.com/JohnnyMorganz/luau-lsp/releases/latest/download/$asset"
        if curl -fsSL -o "$tmp/l.zip" "$url" 2>/dev/null; then
          unzip -oq "$tmp/l.zip" -d "$tmp" && install -Dm755 "$tmp/luau-lsp" "$BIN/luau-lsp" && got=1
          break
        fi
      done
    fi
    rm -rf "$tmp"
    if [ "$got" = 1 ]; then
      echo "installed: luau-lsp ($BIN/luau-lsp)"
    else
      warn "luau-lsp could not be downloaded: get it from https://github.com/JohnnyMorganz/luau-lsp/releases"
    fi
  fi
  rovibe check setup || warn "rovibe check setup failed (the Roblox API types are downloaded on first use)."
fi

# --- 3. The Studio plugin ---------------------------------------------------------------------------
if [ "$PLUGIN" = 1 ]; then
  say "RoVibe's plugin in Roblox Studio"
  d="$(plugins_dir)"
  if [ -n "$d" ]; then
    rovibe studio plugin install --dir "$d"
  elif ! rovibe studio plugin install; then
    warn "Studio's plugins folder was not found. Open Roblox Studio with TuxBlox once, then run this again,"
    warn "or give the folder Studio shows in Plugins > Plugins Folder: scripts/install.sh --plugins-dir <folder>"
  fi
  echo "In Studio: reload the plugins (or restart Studio) and allow RoVibe to reach localhost."
fi

say "What RoVibe sees now"
rovibe health || true
echo
echo "Done. Open RoVibe from your application launcher, or run: rovibe"
