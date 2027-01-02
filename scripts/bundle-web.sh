#!/usr/bin/env bash
# Build the browser client into a new web/dist beside tern-server
# or under the macOS bundle's Contents/Resources. On Windows it runs in Git Bash.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
out="${1:?usage: scripts/bundle-web.sh <new web directory>}"
node="${TERN_NODE:-$(command -v node || true)}"
if [[ -z "$node" || ! -x "$(dirname "$node")/npm" ]]; then
	echo "Install Node with npm or set TERN_NODE to its executable." >&2
	exit 1
fi
# In the shell's own form: PATH splits at the colon of a Windows path such as C:/node.
node_dir="$(cd "$(dirname "$node")" && pwd)"
export PATH="$node_dir:$PATH"

# Keep npm ci from replacing the checkout's dependencies during packaging.
stage="$(mktemp -d)"
trap 'rm -rf "$stage"' EXIT
mkdir -p "$stage/web" "$stage/assets/icons"
cp -R "$root/web"/{index.html,package.json,package-lock.json,tsconfig.json,vite.config.ts,src,sw.js,public} "$stage/web/"
cp "$root/assets/icons"/tern-{light,dark}.svg "$stage/assets/icons/"
mkdir -p "$(dirname "$out")"
mkdir "$out"
dist="$(cd "$out" && pwd)/dist"
# Run npm from inside the stage: npm 11 fails `npm ci` when --prefix goes
# through a symlink, as macOS's temporary folder (/var/folders) does.
(
	cd "$stage/web"
	npm ci
	npm run build -- --outDir "$dist"
)
test -s "$dist/index.html"
test -s "$dist/.vite/manifest.json"
test -s "$dist/sw.js"
test -s "$dist/manifest.webmanifest"
test -s "$dist/tern-192.png"
test -s "$dist/tern-512.png"
test -s "$dist/tern-maskable-512.png"
test -s "$dist/THIRD-PARTY-LICENSES.txt"
