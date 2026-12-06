#!/bin/sh
# Install agya for the current user (no sudo). Run again to update.
#   ./install.sh              build and install
#   ./install.sh --uninstall  remove the command and menu entry (accounts are kept)
set -eu

here=$(cd "$(dirname "$0")" && pwd)
bin="$HOME/.local/bin"
apps="${XDG_DATA_HOME:-$HOME/.local/share}/applications"

if [ "${1:-}" = "--uninstall" ]; then
    rm -f "$bin/agya" "$apps/agya.desktop"
    echo "Removed agya. Accounts stay in ~/.local/share/agy-accounts."
    exit 0
fi

command -v cargo >/dev/null || { echo "Rust is missing: install cargo first (Arch: pacman -S rust)." >&2; exit 1; }
command -v agy >/dev/null || echo "Note: agy was not found on PATH. Install the Antigravity CLI before adding accounts."

target="${CARGO_TARGET_DIR:-$here/target}"
(cd "$here" && CARGO_TARGET_DIR="$target" cargo build --release --locked)

mkdir -p "$bin" "$apps"
rm -f "$bin/agya" # may be an old link into the build folder
cp "$target/release/agya" "$bin/agya"
chmod 755 "$bin/agya"

cat >"$apps/agya.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=agya
Comment=Antigravity accounts
Exec="$bin/agya"
Icon=utilities-terminal
Terminal=true
Categories=Development;
EOF

echo "Installed. Open 'agya' from the app menu, or type: agya"
case ":$PATH:" in
*":$bin:"*) ;;
*) echo "Note: $bin is not on your PATH." ;;
esac
