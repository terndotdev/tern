#!/usr/bin/env bash
# Packs tern's Claude adapter (bridge/) into <out>: the compiled program in
# dist/ with bin.mjs, its entry, the Claude Agent SDK's package folder in
# node_modules (its sdk.mjs imports only Node's own modules, so it needs no
# other package), a package.json, tern's license and a NOTICE. tern-server
# runs `node <out>/bin.mjs claude-adapter` (docs/server-orchestration.md,
# "Provider bridge"). Then bridge/scripts/check-pack.mjs checks the folder.
#
# It installs and builds in a stage folder beside <out>, so the checkout is
# only read. The SDK's optional platform packages, which hold a Claude Code
# binary, are never installed: tern runs the user's own `claude`.
# TERN_NODE names the Node to build and check with (default: node on PATH);
# npm is the one beside it.
#
# usage: scripts/bundle-bridge.sh <out>
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
out="${1:?usage: scripts/bundle-bridge.sh <out>}"
node="${TERN_NODE:-$(command -v node || true)}"

if [[ -z "$node" ]]; then
	echo "no node on PATH; install Node 18.14 or later, or set TERN_NODE" >&2
	exit 1
fi
if [[ ! -x "$(dirname "$node")/npm" ]]; then
	echo "no npm beside $node; install Node with its npm" >&2
	exit 1
fi
export PATH="$(dirname "$node"):$PATH"

rm -rf "$out"
mkdir -p "$(dirname "$out")"
out="$(cd "$(dirname "$out")" && pwd)/$(basename "$out")"
stage="$(mktemp -d "$(dirname "$out")/.bridge-stage.XXXXXX")"
trap 'rm -rf "$stage"' EXIT
cp "$root/bridge/package.json" "$root/bridge/package-lock.json" "$root/bridge/.npmrc" \
	"$root/bridge/tsconfig.json" "$stage/"
cp -R "$root/bridge/src" "$stage/src"
(
	cd "$stage"
	npm ci --omit=optional --ignore-scripts --no-audit --no-fund --loglevel=error
	"$node" node_modules/typescript/bin/tsc -p tsconfig.json
)

sdk="node_modules/@anthropic-ai/claude-agent-sdk"
mkdir -p "$out/$(dirname "$sdk")"
cp -R "$stage/dist" "$out/dist"
cp -R "$stage/$sdk" "$out/$sdk"
echo 'import "./dist/bin.js";' > "$out/bin.mjs"
version="$(sed -n 's/^version = "\(.*\)"$/\1/p' "$root/Cargo.toml" | head -n 1)"
"$node" -e '
	const [source, version] = process.argv.slice(1);
	const manifest = JSON.parse(require("node:fs").readFileSync(source, "utf8"));
	const packed = {
		name: manifest.name,
		version,
		private: true,
		type: "module",
		license: manifest.license,
		engines: manifest.engines,
	};
	process.stdout.write(`${JSON.stringify(packed, null, 2)}\n`);
' "$root/bridge/package.json" "$version" > "$out/package.json"
cp "$root/LICENSE" "$out/LICENSE"
sdk_version="$("$node" -p 'require(process.argv[1]).version' "$out/$sdk/package.json")"
cat > "$out/NOTICE" <<NOTICE
This folder holds tern's Claude adapter, under the MIT license in LICENSE,
and the Claude Agent SDK (@anthropic-ai/claude-agent-sdk $sdk_version) by
Anthropic in $sdk, under its own
terms: see LICENSE.md and README.md in that folder.
NOTICE
"$node" "$root/bridge/scripts/check-pack.mjs" "$out"
