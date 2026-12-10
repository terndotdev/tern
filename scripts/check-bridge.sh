#!/usr/bin/env bash
# Type checks the provider bridge against upstream at UPSTREAM_REF with its
# checker (`effect-tsgo tsrs`) and compiler options (tsconfig.base.json),
# then runs the bridge unit tests.
#
# The bridge's bare imports resolve from upstream's server package and
# `#upstream/<path>` names a file in the checkout, as `bridge/src/dev.mjs`
# resolves them at run time. The check runs on a copy of bridge/src in a stage
# folder beside a link to the server package's node_modules, so neither
# checkout is written to.
#
# TERN_UPSTREAM_DIR names the installed checkout (default: upstream/ here), and
# TERN_NODE the Node 26.13.1 to run the checker with (default: node on PATH).
#
# usage: scripts/check-bridge.sh
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
upstream="$(cd "${TERN_UPSTREAM_DIR:-$root/upstream}" && pwd)"
node="${TERN_NODE:-$(command -v node || true)}"
baseline="$(tr -d '[:space:]' < "$root/UPSTREAM_REF")"

if [[ "$(git -C "$upstream" rev-parse HEAD)" != "$baseline" ]]; then
	echo "$upstream is not at UPSTREAM_REF ($baseline)" >&2
	exit 1
fi
if [[ ! -x "$upstream/node_modules/.bin/effect-tsgo" ]]; then
	echo "$upstream has no packages installed (pnpm install --frozen-lockfile there)" >&2
	exit 1
fi
if [[ -z "$node" || "$("$node" --version)" != "v26.13.1" ]]; then
	echo "the bridge checks with Node 26.13.1; set TERN_NODE" >&2
	exit 1
fi

stage="$(mktemp -d "${TMPDIR:-/tmp}/tern-bridge-check.XXXXXX")"
trap 'rm -rf "$stage"' EXIT
cp -R "$root/bridge/src" "$stage/src"
cp -R "$root/bridge/test" "$stage/test"
cp "$root/bridge/package.json" "$stage/package.json"
ln -s "$upstream/apps/server/node_modules" "$stage/node_modules"
# Upstream's Effect lint rules are its style, not types: they stay off here.
# `#upstream/` imports are not relative, so their `.ts` is left as written.
cat > "$stage/tsconfig.json" <<JSON
{
  "extends": "$upstream/tsconfig.base.json",
  "compilerOptions": {
    "plugins": [],
    "rewriteRelativeImportExtensions": false,
    "types": ["node"],
    "lib": ["ESNext", "esnext.disposable"],
    "paths": { "#upstream/*": ["$upstream/*"] }
  },
  "include": ["src", "test"]
}
JSON

# Errors name bridge/src rather than the stage copy.
status=0
(
	cd "$stage"
	PATH="$(dirname "$node"):$PATH" "$upstream/node_modules/.bin/effect-tsgo" tsrs --noEmit -p tsconfig.json
) > "$stage/out.txt" 2>&1 || status=$?
sed -e "s|^src/|bridge/src/|" "$stage/out.txt"
if [[ "$status" -ne 0 ]]; then
	echo "the bridge does not type check" >&2
	exit "$status"
fi
echo "the bridge type checks"
mkdir "$stage/home"
HOME="$stage/home" TERN_KEYCHAIN=off TERN_UPSTREAM_DIR="$upstream" \
	"$node" --import "$stage/src/dev.mjs" --test "$stage"/test/*.test.ts
