#!/usr/bin/env bash
# Packs tern's Claude adapter (bridge/) into <out>: the compiled program in
# dist/ with bin.mjs, its entry, a package.json, tern's license and a NOTICE.
# tern-server runs `node <out>/bin.mjs claude-adapter`
# (docs/server-orchestration.md, "Provider bridge"). Then
# bridge/scripts/check-pack.mjs checks the folder.
#
# The pack holds no Claude Agent SDK: tern does not redistribute it, and
# tern-server installs the pinned version from npm when the person asks
# (#761). The SDK is still installed in the stage, since tsc needs its types,
# and check-pack.mjs runs the pack once with that copy, as tern-server runs it
# with the one it installed.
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

mkdir -p "$out"
cp -R "$stage/dist" "$out/dist"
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
cp "$root/LICENSE" "$root/LICENSE-T3-MIT" "$out/"
cat > "$out/NOTICE" <<NOTICE
This folder holds tern's Claude adapter, under AGPL-3.0-only in LICENSE.
LICENSE-T3-MIT preserves the MIT notice for parts ported from T3 Code
and for tern's code from before the move to AGPL-3.0-only.
It does not include Anthropic's Claude Agent SDK
(@anthropic-ai/claude-agent-sdk): tern-server downloads it from the npm
registry when the person installs it from tern's settings, and its own terms
govern it.
NOTICE
"$node" "$root/bridge/scripts/check-pack.mjs" "$out" "$stage/node_modules/@anthropic-ai/claude-agent-sdk"
