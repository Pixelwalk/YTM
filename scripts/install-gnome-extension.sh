#!/usr/bin/env bash
set -euo pipefail

UUID="ytm-indicator@pixelwalk.github.io"
SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd -- "$SCRIPT_DIR/.." && pwd)"
SRC_DIR="$REPO_ROOT/packaging/gnome-shell/$UUID"
DEST_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/gnome-shell/extensions/$UUID"

mkdir -p "$DEST_DIR"
cp -f "$SRC_DIR/metadata.json" "$DEST_DIR/metadata.json"
cp -f "$SRC_DIR/extension.js" "$DEST_DIR/extension.js"
cp -f "$SRC_DIR/stylesheet.css" "$DEST_DIR/stylesheet.css"

echo "Installed $UUID to $DEST_DIR"
echo
echo "Next steps:"
echo "  1. On Wayland, log out and back in so GNOME Shell discovers the extension."
echo "     (On X11, press Alt+F2, type r, and press Enter.)"
echo "  2. Enable it with:"
echo "       gnome-extensions enable $UUID"
echo "  3. Launch ytm with:"
echo "       ./dev"
