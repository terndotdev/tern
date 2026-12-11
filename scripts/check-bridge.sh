#!/usr/bin/env bash
# Checks tern's Claude adapter (bridge/): installs its pinned packages with
# `npm ci` (without the SDK's optional platform packages, which hold a Claude
# Code binary tern never runs: tern runs the user's own `claude`), type checks
# src and test with the pinned TypeScript, then runs the tests on a scratch
# HOME.
#
# Node runs the tests' TypeScript as is, which needs Node 22.18 or later (CI
# uses 26.13.1). TERN_NODE names it (default: node on PATH); npm is the one
# beside it.
#
# usage: scripts/check-bridge.sh
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
node="${TERN_NODE:-$(command -v node || true)}"

if [[ -z "$node" ]]; then
	echo "no node on PATH; install Node 22.18 or later, or set TERN_NODE" >&2
	exit 1
fi
if [[ -z "$("$node" -p 'process.features.typescript || ""')" ]]; then
	echo "$node ($("$node" --version)) cannot run TypeScript as is; the tests need Node 22.18 or later (set TERN_NODE)" >&2
	exit 1
fi
if [[ ! -x "$(dirname "$node")/npm" ]]; then
	echo "no npm beside $node; install Node with its npm" >&2
	exit 1
fi
export PATH="$(dirname "$node"):$PATH"

cd "$root/bridge"
npm ci --omit=optional --ignore-scripts --no-audit --no-fund
"$node" node_modules/typescript/bin/tsc -p test/tsconfig.json
echo "the Claude adapter type checks"

home="$(mktemp -d "${TMPDIR:-/tmp}/tern-bridge-check.XXXXXX")"
trap 'rm -rf "$home"' EXIT
HOME="$home" TERN_KEYCHAIN=off "$node" --test test/*.test.ts
