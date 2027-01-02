#!/usr/bin/env bash
# Puts the Binaryen release that tern builds its WebAssembly with into <folder>, whose
# bin/ then holds wasm-opt. One version for every system and run, since another makes
# another module, whose size scripts/check-web-module.mjs watches.
#
# usage: scripts/fetch-binaryen.sh <new folder>
set -euo pipefail

out="${1:?usage: scripts/fetch-binaryen.sh <new folder>}"
version=version_134.a
# Each archive's SHA-256, which a new version changes too.
case "$(uname -s)-$(uname -m)" in
	Linux-x86_64)
		system=x86_64-linux
		sum=1d36402f83ccef82f7d53ed5cc4a1f55b73b4e9e141e469397cdcdc33d46f6dd
		;;
	Darwin-arm64)
		system=arm64-macos
		sum=59b85a599916ea2956cf2cd83d7daf26911b3aa695c2102bb1daf39b818d732c
		;;
	# Git Bash.
	MINGW*-x86_64)
		system=x86_64-windows
		sum=ef0abc38c2ff255e767709ee8796597bfb728f3eb5715eed9041b6398ac7ed16
		;;
	*)
		echo "This script knows no Binaryen for $(uname -s) on $(uname -m). Get one from https://github.com/WebAssembly/binaryen/releases and set WASM_OPT to its wasm-opt." >&2
		exit 1
		;;
esac

mkdir "$out"
# Inside it, as tar on Windows takes the D: of a path for another computer.
cd "$out"
archive=binaryen.tar.gz
# So that another try can make the folder again.
trap 'cd .. && rm -rf "$OLDPWD"' EXIT
curl --fail --silent --show-error --location --retry 3 --output "$archive" \
	"https://github.com/WebAssembly/binaryen/releases/download/$version/binaryen-$version-$system.tar.gz"
# Linux and Git Bash have the first, macOS the second.
if command -v sha256sum >/dev/null; then
	found="$(sha256sum < "$archive")"
else
	found="$(shasum -a 256 < "$archive")"
fi
if [[ "${found%% *}" != "$sum" ]]; then
	echo "The Binaryen archive for $system is not the one this script names: its SHA-256 is ${found%% *}." >&2
	exit 1
fi
tar -xzf "$archive" --strip-components 1
rm "$archive"
trap - EXIT
