#!/usr/bin/env bash
# Builds tern for Windows into <out>: tern.exe, tern-server.exe and
# tern-tailnet.exe side by side, the packed Claude adapter in bridge/, the web client in web/ and the
# licenses. The folder runs where it is unpacked, on a PC with Node and no
# developer tools. It holds no Node: the person installs it (docs/windows.md).
#
# Runs on Windows x86_64 in Git Bash, with the MSVC toolchain, and with Node
# and its npm to pack the adapter and the web client, and the version of Go
# tailnet/go.mod names. CI makes the package with it
# (.github/workflows/ci-windows-package.yml), and scripts/smoke-windows.py
# checks the folder.
#
# usage: scripts/bundle-windows.sh <new output folder>
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
out="${1:?usage: scripts/bundle-windows.sh <new output folder>}"

source "$root/scripts/cargo-path.sh"
cd "$root"
cargo="${CARGO:-cargo}"
host="$(rustc -vV | sed -n 's/^host: //p')"
if [[ "$host" != x86_64-pc-windows-msvc ]]; then
	echo "Build the Windows package on Windows x86_64 with the MSVC toolchain, not $host." >&2
	exit 1
fi
mkdir "$out"
out="$(cd "$out" && pwd)"

target="$("$cargo" metadata --format-version 1 --no-deps --locked |
	python -c 'import json, sys; print(json.load(sys.stdin)["target_directory"])')"
# The programs carry the C runtime, so they start on a PC without the Visual C++
# Redistributable. .cargo/config.toml is left to each checkout, so it is set here.
export CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS="-C target-feature=+crt-static"
# A crash report names the commit (docs/crash-reports.md). Outside a checkout it
# leaves it out.
TERN_COMMIT="$(git rev-parse HEAD 2>/dev/null || true)"
export TERN_COMMIT
"$cargo" build --release --locked -p tern -p tern-server

cp "$target/release/tern.exe" "$target/release/tern-server.exe" "$out/"
./scripts/bundle-bridge.sh "$out/bridge"
./scripts/bundle-web.sh "$out/web"
mkdir "$out/licenses"
./scripts/bundle-tailnet.sh "$out" "$out/licenses/TAILNET.txt"
cp LICENSE "$out/licenses/LICENSE.txt"
cp licenses/T3-CODE "$out/licenses/T3-CODE.txt"
cp licenses/LUCIDE "$out/licenses/LUCIDE.txt"
cp licenses/OCTICONS "$out/licenses/OCTICONS.txt"
cp licenses/AWS-LC "$out/licenses/AWS-LC.txt"
cp crates/explorer-view/assets/file-icons/LICENSE.md "$out/licenses/PIERRE.txt"
cp "$out/web/dist/THIRD-PARTY-LICENSES.txt" "$out/licenses/WEB-CLIENT.txt"
