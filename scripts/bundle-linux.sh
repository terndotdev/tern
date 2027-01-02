#!/usr/bin/env bash
# Build on Ubuntu 24.04 x86_64. Write a .deb and the input for Arch makepkg
# from the same binaries and packed Claude adapter. Needs the version of Go
# tailnet/go.mod names, for tern-tailnet.
# usage: scripts/bundle-linux.sh <new output directory>
set -euo pipefail
umask 022

root="$(cd "$(dirname "$0")/.." && pwd)"
out="${1:?usage: scripts/bundle-linux.sh <new output directory>}"
source /etc/os-release
if [[ "${ID:-}:${VERSION_ID:-}" != ubuntu:24.04 || "$(dpkg --print-architecture)" != amd64 ]]; then
	echo 'Build the Linux packages on Ubuntu 24.04 amd64.' >&2
	exit 1
fi
mkdir "$out"
out="$(cd "$out" && pwd)"
stage="$(mktemp -d)"
trap 'rm -rf "$stage"' EXIT
chmod 755 "$stage"

source "$root/scripts/cargo-path.sh"
cd "$root"
cargo="${CARGO:-cargo}"
version="$(sed -n 's/^version = "\([0-9.]*\)"$/\1/p' Cargo.toml)"
if [[ ! "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
	echo 'Could not read the Linux package version from Cargo.toml.' >&2
	exit 1
fi
target="$("$cargo" metadata --format-version 1 --no-deps --locked |
	python3 -c 'import json, sys; print(json.load(sys.stdin)["target_directory"])')"
# A crash report names the commit (docs/crash-reports.md). Outside a checkout it
# leaves it out.
TERN_COMMIT="$(git rev-parse HEAD 2>/dev/null || true)"
export TERN_COMMIT
"$cargo" build --release --locked -p tern -p tern-server

app_id=io.github.terndotdev.tern
lib="$stage/usr/lib/tern-desktop"
install -Dm755 "$target/release/tern" "$lib/tern"
install -Dm755 "$target/release/tern-server" "$lib/tern-server"
./scripts/bundle-bridge.sh "$lib/bridge"
./scripts/bundle-web.sh "$lib/web"
licenses="$stage/usr/share/licenses/tern-desktop"
install -d "$licenses"
./scripts/bundle-tailnet.sh "$lib" "$licenses/TAILNET"
install -d "$stage/usr/bin"
ln -s ../lib/tern-desktop/tern "$stage/usr/bin/tern-desktop"
install -Dm644 "packaging/linux/$app_id.desktop" "$stage/usr/share/applications/$app_id.desktop"
# Desktop entries name one icon for every theme, so Linux uses the dark artwork.
install -Dm644 assets/icons/tern-dark.svg "$stage/usr/share/icons/hicolor/scalable/apps/$app_id.svg"
install -Dm644 LICENSE "$stage/usr/share/licenses/tern-desktop/LICENSE"
install -Dm644 licenses/T3-CODE "$stage/usr/share/licenses/tern-desktop/T3-CODE"
install -Dm644 licenses/LUCIDE "$stage/usr/share/licenses/tern-desktop/LUCIDE"
install -Dm644 licenses/OCTICONS "$stage/usr/share/licenses/tern-desktop/OCTICONS"
install -Dm644 licenses/AWS-LC "$stage/usr/share/licenses/tern-desktop/AWS-LC"
install -Dm644 crates/explorer-view/assets/file-icons/LICENSE.md "$stage/usr/share/licenses/tern-desktop/PIERRE"
install -Dm644 "$lib/web/dist/THIRD-PARTY-LICENSES.txt" "$stage/usr/share/licenses/tern-desktop/WEB-CLIENT"

mkdir "$out/arch" "$out/deb"
tar -C "$stage" -cf "$out/arch/payload.tar" usr
read -r checksum _ < <(sha256sum "$out/arch/payload.tar")
sed -e "s/^pkgver=0$/pkgver=$version/" -e "s/PAYLOAD_SHA256/$checksum/" \
	packaging/linux/PKGBUILD > "$out/arch/PKGBUILD"

install -d "$stage/usr/share/doc/tern-desktop"
# One block per component, each headed by what it covers, so a reader can tell the licenses apart.
copyright_block() {
	printf '%s\n\n' "$1"
	cat "$2"
	printf '\n\n'
}
{
	copyright_block "tern: AGPL-3.0-only" LICENSE
	copyright_block "Code ported from T3 Code: MIT" licenses/T3-CODE
	copyright_block "Lucide icons: ISC, with Feather-derived icons under MIT" licenses/LUCIDE
	copyright_block "GitHub Octicons: MIT" licenses/OCTICONS
	copyright_block "AWS-LC cryptography: ISC, Apache-2.0, MIT and BSD-3-Clause" licenses/AWS-LC
	copyright_block "Pierre file icons: Apache-2.0" crates/explorer-view/assets/file-icons/LICENSE.md
	copyright_block "npm packages in the web client: each under the license it names" "$lib/web/dist/THIRD-PARTY-LICENSES.txt"
	copyright_block "Go and its modules in tern-tailnet: each under the license it names" "$licenses/TAILNET"
} > "$stage/usr/share/doc/tern-desktop/copyright"
install -d "$stage/DEBIAN"
cat > "$stage/DEBIAN/control" <<EOF
Package: tern-desktop
Version: $version
Architecture: amd64
Section: devel
Priority: optional
Maintainer: tern contributors <noreply@github.com>
Homepage: https://github.com/terndotdev/tern
Depends: ca-certificates, git, hicolor-icon-theme, libc6 (>= 2.39), libgcc-s1, libgtk-4-1 (>= 4.10), libvulkan1, libwayland-client0, libwebkitgtk-6.0-4 (>= 2.40), libxcb1, libxkbcommon0, libxkbcommon-x11-0, nodejs (>= 18.14.0), zlib1g
Description: Desktop client for coding agents
 tern brings coding agents, threads and their workspaces together.
EOF
dpkg-deb --root-owner-group -Zzstd --build "$stage" "$out/deb/tern-desktop_${version}_amd64.deb"
