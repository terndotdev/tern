#!/usr/bin/env bash
# Packs a built tern.app into the archive the curl installer and the in-app
# updater install from, and writes the update manifest that names it
# (docs/release.md, "Platform contract"):
# - <output dir>/tern-macos-arm64.zip, made with ditto, which keeps the
#   bundle's signature, symlinks and modes, and its notarization ticket once
#   the app is stapled;
# - <output dir>/latest-macos.json, the version, the archive's name, its
#   SHA-256 and its size, which SHA256SUMS-macos then lists and the release key
#   signs (scripts/sign-release-checksums.sh).
# Then it unpacks the archive again, as the installer does, and checks what a
# person would get: tern.app alone, the same files as the app it was packed
# from, the given version, arm64 code, a valid signature and nothing of the
# Claude Agent SDK, which tern does not redistribute (#763).
# The Release: macOS workflow runs it after the app's smoke test passes, and
# again on the signed app (.github/workflows/release-macos.yml,
# scripts/sign-macos-release.sh).
#
# usage: scripts/bundle-macos-zip.sh <tern.app> <version> <output dir>
set -euo pipefail
umask 022

usage='usage: scripts/bundle-macos-zip.sh <tern.app> <version> <output dir>'
fail() {
	echo "$1" >&2
	exit 1
}

if [[ $# -ne 3 ]]; then
	echo "$usage" >&2
	exit 2
fi
app="$1"
version="$2"
out="$3"
archive_name=tern-macos-arm64.zip
manifest_name=latest-macos.json

if [[ "$(uname -s)" != Darwin ]]; then
	fail 'The archive is made with ditto, which needs macOS.'
fi
if [[ -L "$app" || ! -f "$app/Contents/Info.plist" ]]; then
	fail "$app is not an app bundle. Build it first with scripts/bundle-macos.sh."
fi
if [[ "$(basename "$app")" != tern.app ]]; then
	fail "$app should be named tern.app, the name the archive unpacks to."
fi
if [[ ! "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
	fail "Expected a bare version such as 1.20261219.0, not '$version'."
fi
if [[ -L "$out" || (-e "$out" && ! -d "$out") ]]; then
	fail "$out is not a folder for the archive."
fi
for name in "$archive_name" "$manifest_name"; do
	if [[ -e "$out/$name" || -L "$out/$name" ]]; then
		fail "$out already holds $name. Pass a folder without it."
	fi
done

work="$(mktemp -d "${TMPDIR:-/tmp}/tern-zip.XXXXXX")"
trap 'rm -rf -- "$work"' EXIT

archive="$work/$archive_name"
# --sequesterRsrc keeps extended attributes and resource forks in __MACOSX, as
# the Finder's own archives do, so the signature's sealed resources unpack
# unchanged; --keepParent puts tern.app at the archive's top.
ditto -c -k --sequesterRsrc --keepParent "$app" "$archive"

# Unpacked as the installer and the updater unpack it.
unpacked="$work/unpacked"
mkdir "$unpacked"
if ! ditto -x -k "$archive" "$unpacked"; then
	fail "ditto could not unpack the new $archive_name."
fi
entries="$(cd "$unpacked" && find . -mindepth 1 -maxdepth 1 | LC_ALL=C sort | tr '\n' ' ')"
if [[ "$entries" != "./tern.app " ]]; then
	fail "$archive_name should hold only tern.app, not: $entries"
fi
installed="$unpacked/tern.app"

sdk="$(find "$installed" -path '*claude-agent-sdk*' -print -quit)"
if [[ -n "$sdk" ]]; then
	fail "$archive_name ships the Claude Agent SDK: ${sdk#"$unpacked"/}"
fi

# Every file by its digest, every symlink by its target, and every folder, so
# the archive is shown to hold exactly the app that was tested.
listing() {
	(
		cd "$1"
		find . -type d -print | sed 's/^/dir /'
		find . -type l -print | while IFS= read -r link; do
			printf 'link %s -> %s\n' "$link" "$(readlink "$link")"
		done
		find . -type f -exec shasum -a 256 {} +
	) | LC_ALL=C sort
}
if ! diff -u <(listing "$app") <(listing "$installed") >"$work/listing.diff"; then
	head -n 40 "$work/listing.diff" >&2
	fail "tern.app in $archive_name differs from the app it was packed from."
fi

plist="$installed/Contents/Info.plist"
for key in CFBundleShortVersionString CFBundleVersion; do
	found="$(/usr/libexec/PlistBuddy -c "Print :$key" "$plist" 2>/dev/null || true)"
	if [[ "$found" != "$version" ]]; then
		fail "tern.app in $archive_name has $key '$found', not $version."
	fi
done
for binary in tern tern-server tern-tailnet; do
	archs="$(lipo -archs "$installed/Contents/MacOS/$binary" 2>/dev/null || true)"
	if [[ " $archs " != *" arm64 "* ]]; then
		fail "$binary in $archive_name has no arm64 code (found: ${archs:-none})."
	fi
done
if ! codesign --verify --deep --strict "$installed" ||
	! codesign --verify --strict "$installed/Contents/MacOS/tern-server" ||
	! codesign --verify --strict "$installed/Contents/MacOS/tern-tailnet"; then
	fail "tern.app in $archive_name does not pass codesign --verify."
fi

digest="$(shasum -a 256 "$archive")"
digest="${digest%% *}"
size="$(stat -f %z "$archive")"
python3 - "$work/$manifest_name" "$version" "$archive_name" "$digest" "$size" <<'PY'
import json
import sys

path, version, archive, digest, size = sys.argv[1:]
manifest = {"schema": 1, "version": version, "archive": archive, "sha256": digest, "size": int(size)}
with open(path, "w") as file:
    json.dump(manifest, file, indent=2)
    file.write("\n")
PY

mkdir -p -- "$out"
mv -- "$archive" "$out/$archive_name"
mv -- "$work/$manifest_name" "$out/$manifest_name"
chmod 644 "$out/$archive_name" "$out/$manifest_name"
echo "$out/$archive_name"
echo "$digest  $archive_name"
