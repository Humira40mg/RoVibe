#!/bin/sh
# Installs RoVibe for the current user, without root: binaries in ~/.local/bin, the launcher (Rofi, menus) in
# ~/.local/share/applications, the icon in ~/.local/share/icons. `--uninstall` removes exactly those files.
set -eu
cd "$(dirname "$0")/.."
BIN="${XDG_BIN_HOME:-$HOME/.local/bin}"
DATA="${XDG_DATA_HOME:-$HOME/.local/share}"
ID=io.github.humira40mg.RoVibe
APPS="$DATA/applications"
ICON="$DATA/icons/hicolor/scalable/apps/$ID.svg"

if [ "${1:-}" = "--uninstall" ]; then
  rm -fv "$BIN/rovibe" "$BIN/rovibe-app" "$APPS/$ID.desktop" "$ICON"
  exit 0
fi

cargo build --release --bin rovibe --bin rovibe-app
install -Dm755 target/release/rovibe target/release/rovibe-app -t "$BIN"
install -Dm644 "packaging/$ID.desktop" -t "$APPS"
install -Dm644 "packaging/icons/$ID.svg" "$ICON"
# The launcher of earlier versions had another name: remove it if it is ours, so menus show RoVibe once.
OLD="$APPS/rovibe.desktop"
if [ -f "$OLD" ] && grep -q '^Exec=rovibe-app' "$OLD" && grep -q '^Name=RoVibe' "$OLD"; then
  rm -v "$OLD"
fi
command -v update-desktop-database >/dev/null 2>&1 && update-desktop-database -q "$APPS" || true
command -v gtk-update-icon-cache >/dev/null 2>&1 && gtk-update-icon-cache -q -t "$DATA/icons/hicolor" || true
echo "Installed. Open it from Rofi (drun) or run: rovibe"
case ":$PATH:" in *":$BIN:"*) ;; *) echo "Note: $BIN is not on your PATH; the launcher needs it." ;; esac
