#!/usr/bin/env bash
# Build and install the desktop client, its own server and provider bridge and the user's launcher.
set -euo pipefail
cd "$(dirname "$0")/.."
[[ $# -le 1 ]] || { echo "usage: install-linux.sh [--debug]" >&2; exit 2; }
case "${1:-}" in
    '') profile=release; flags=(--release) ;;
    --debug) profile=debug; flags=() ;;
    *) echo 'usage: install-linux.sh [--debug]' >&2; exit 2 ;;
esac
cargo build --locked "${flags[@]}" -p tern -p tern-server
target=$(cargo metadata --locked --format-version 1 --no-deps | python3 -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')
bindir="$HOME/.local/bin"
data="${XDG_DATA_HOME:-}"
[[ $data = /* ]] || data="$HOME/.local/share"
# Keep a running client, its sibling server and its bridge on the same build
# while the next installation is staged. Switch the launcher only after packing.
libdir="$HOME/.local/lib/tern"
install -d "$bindir" "$libdir" "$data/applications"
package=$(mktemp -d "$libdir/build.XXXXXXXX")
trap 'rm -rf -- "$package"' EXIT
install -m 755 "$target/$profile/tern" "$target/$profile/tern-server" "$package/"
./scripts/bundle-bridge.sh "$package/bridge"
ln -s "$(basename "$package")" "$package/current.new"
mv -Tf "$package/current.new" "$libdir/current"
trap - EXIT
for binary in tern tern-server; do
    ln -s "$libdir/current/$binary" "$package/$binary.link"
    mv -Tf "$package/$binary.link" "$bindir/$binary"
done
python3 - "$bindir/tern" "$data/applications/tern.desktop" <<'PY'
from pathlib import Path
import sys

# Exec has its own quoting rules, followed by desktop-entry string escaping.
exe = sys.argv[1].replace('%', '%%')
for char in ('\\', '"', '`', '$'):
    exe = exe.replace(char, '\\' + char)
exe = exe.replace('\\', '\\\\')
Path(sys.argv[2]).write_text(
    '[Desktop Entry]\nType=Application\nName=tern\n'
    f'Exec="{exe}"\nTerminal=false\nCategories=Development;\nStartupWMClass=tern\n',
    encoding='utf-8',
)
PY
echo "Installed $bindir/tern and $data/applications/tern.desktop"
