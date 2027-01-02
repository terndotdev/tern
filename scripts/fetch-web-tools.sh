#!/usr/bin/env bash
# Puts the programs that make tern's WebAssembly into <folder>: wasm-bindgen and Binaryen's
# wasm-opt. One version of each for every system and run, since another makes another module,
# whose size scripts/check-web-module.mjs watches. scripts/build-web-module runs it by itself.
#
# usage: scripts/fetch-web-tools.sh <new folder>
set -euo pipefail

out="${1:?usage: scripts/fetch-web-tools.sh <new folder>}"
root="$(cd "$(dirname "$0")/.." && pwd)"
binaryen=version_134.a
# That of the crate in Cargo.lock, as the two must be of one version.
bindgen=0.2.130
locked="$(sed -n '/^name = "wasm-bindgen"$/{n;s/^version = "\(.*\)"$/\1/p;}' "$root/Cargo.lock")"
if [[ "$locked" != "$bindgen" ]]; then
	echo "Cargo.lock has wasm-bindgen $locked and this script $bindgen. Set the version in it, with the SHA-256 of each of its archives from https://github.com/wasm-bindgen/wasm-bindgen/releases." >&2
	exit 1
fi
# Each archive's SHA-256, which a new version changes too.
case "$(uname -s)-$(uname -m)" in
	Linux-x86_64)
		binaryen_for=x86_64-linux
		binaryen_sum=1d36402f83ccef82f7d53ed5cc4a1f55b73b4e9e141e469397cdcdc33d46f6dd
		bindgen_for=x86_64-unknown-linux-musl
		bindgen_sum=9687f3bb551b9f66f37ed32a40d7913a00f7962db653054e56857bc306c3227f
		;;
	Darwin-arm64)
		binaryen_for=arm64-macos
		binaryen_sum=59b85a599916ea2956cf2cd83d7daf26911b3aa695c2102bb1daf39b818d732c
		bindgen_for=aarch64-apple-darwin
		bindgen_sum=b90ddb9357f584b1af897d58ad77e4cce2b48fc17e2a967bc249a87f72809444
		;;
	# Git Bash.
	MINGW*-x86_64)
		binaryen_for=x86_64-windows
		binaryen_sum=ef0abc38c2ff255e767709ee8796597bfb728f3eb5715eed9041b6398ac7ed16
		bindgen_for=x86_64-pc-windows-msvc
		bindgen_sum=844d23f1b56097549b936dd2e0d561fadebc1e8c9e985d5068b6b919654104ad
		;;
	*)
		echo "This script knows no Binaryen and wasm-bindgen for $(uname -s) on $(uname -m). Get them from https://github.com/WebAssembly/binaryen/releases and https://github.com/wasm-bindgen/wasm-bindgen/releases, and set WASM_OPT to wasm-opt and WASM_BINDGEN to wasm-bindgen." >&2
		exit 1
		;;
esac

mkdir "$out"
# Inside it, as tar on Windows takes the D: of a path for another computer.
cd "$out"
# So that another try can make the folder again.
trap 'cd .. && rm -rf "$OLDPWD"' EXIT

# fetch <address> <SHA-256> <folder>: unpacks the archive there, without its outer folder.
fetch() {
	local archive=archive.tar.gz found
	curl --fail --silent --show-error --location --retry 3 --output "$archive" "$1"
	# Linux and Git Bash have the first, macOS the second.
	if command -v sha256sum >/dev/null; then
		found="$(sha256sum < "$archive")"
	else
		found="$(shasum -a 256 < "$archive")"
	fi
	if [[ "${found%% *}" != "$2" ]]; then
		echo "$1 is not the archive this script names: its SHA-256 is ${found%% *}." >&2
		exit 1
	fi
	mkdir "$3"
	tar -xzf "$archive" -C "$3" --strip-components 1
	rm "$archive"
}
fetch "https://github.com/WebAssembly/binaryen/releases/download/$binaryen/binaryen-$binaryen-$binaryen_for.tar.gz" "$binaryen_sum" binaryen
fetch "https://github.com/wasm-bindgen/wasm-bindgen/releases/download/$bindgen/wasm-bindgen-$bindgen-$bindgen_for.tar.gz" "$bindgen_sum" wasm-bindgen
trap - EXIT
