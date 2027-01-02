#!/usr/bin/env bash
# Build the browser client into a new web/dist beside tern-server
# or under the macOS bundle's Contents/Resources. Its files are there as they are
# and compressed. On Windows it runs in Git Bash.
#
# TERN_WEB_STATE=1 adds the desktop's rules as WebAssembly, with the page that runs
# them (docs/web.md, "In a package"). That takes the wasm32-unknown-unknown target,
# and WASM_BINDGEN and WASM_OPT as scripts/build-web-state does. No release sets it.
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

if [[ "${TERN_WEB_STATE:-}" == 1 ]]; then
	if [[ -z "${WASM_OPT:-$(command -v wasm-opt || true)}" ]]; then
		echo "wasm-opt was not found, and without it the module is a third larger. Set WASM_OPT to it (scripts/fetch-binaryen.sh gets one)." >&2
		exit 1
	fi
	"$root/scripts/build-web-state"
fi

# Keep npm ci from replacing the checkout's dependencies during packaging.
stage="$(mktemp -d)"
trap 'rm -rf "$stage"' EXIT
marks=crates/providers-view/assets/providers
mkdir -p "$stage/web" "$stage/assets/icons" "$stage/$marks"
cp -R "$root/web"/{index.html,state.html,package.json,package-lock.json,tsconfig.json,vite.config.ts,src,sw.js,public} "$stage/web/"
cp "$root/assets/icons"/tern-{light,dark}.svg "$stage/assets/icons/"
cp "$root/$marks"/* "$stage/$marks/"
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
"$node" "$root/scripts/compress-web.mjs" "$dist"
test -s "$dist/index.html"
test -s "$dist/.vite/manifest.json"
test -s "$dist/sw.js"
test -s "$dist/sw.js.gz"
test -s "$dist/manifest.webmanifest"
test -s "$dist/tern-192.png"
test -s "$dist/tern-512.png"
test -s "$dist/tern-maskable-512.png"
test -s "$dist/THIRD-PARTY-LICENSES.txt"
