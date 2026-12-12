#!/usr/bin/env bash
# Installs the Claude Agent SDK version bridge/package-lock.json pins from the
# npm registry and copies its package folder to <out>, for the checks that run
# tern-server with an SDK where its install puts one
# (TERN_SMOKE_CLAUDE_SDK in scripts/smoke-server.mjs). tern ships no SDK, so a
# check that needs one gets it the way a person does: from npm, at the pinned
# version, without its optional platform packages, since tern runs the
# person's own `claude`.
#
# TERN_NODE names the Node to install with (default: node on PATH); npm is the
# one beside it.
#
# usage: scripts/stage-claude-sdk.sh <out>
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
out="${1:?usage: scripts/stage-claude-sdk.sh <out>}"
node="${TERN_NODE:-$(command -v node || true)}"

if [[ -z "$node" ]]; then
	echo "no node on PATH; install Node 18.14 or later, or set TERN_NODE" >&2
	exit 1
fi
if [[ ! -x "$(dirname "$node")/npm" ]]; then
	echo "no npm beside $node; install Node with its npm" >&2
	exit 1
fi
PATH="$(dirname "$node"):$PATH"
export PATH

stage="$(mktemp -d "${TMPDIR:-/tmp}/tern-claude-sdk.XXXXXX")"
trap 'rm -rf "$stage"' EXIT
cp "$root/bridge/package.json" "$root/bridge/package-lock.json" "$root/bridge/.npmrc" "$stage/"
(
	cd "$stage"
	npm ci --omit=dev --omit=optional --ignore-scripts --no-audit --no-fund --loglevel=error
)
rm -rf "$out"
mkdir -p "$(dirname "$out")"
cp -R "$stage/node_modules/@anthropic-ai/claude-agent-sdk" "$out"
echo "the Claude Agent SDK $("$node" -p 'require(process.argv[1]).version' "$out/package.json") is in $out"
