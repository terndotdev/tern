#!/usr/bin/env bash
# Installs tern from its disk image on a fresh Mac, such as a CI runner, uses it
# as a person does and removes it (scripts/smoke-installed-app.mjs, docs/ci.md,
# "The installed app scenario"). The older image that is upgraded holds the same
# app as version 0.0.0.
#
# It installs into /Applications, and stops when tern is there already.
#
# usage: scripts/check-macos-installation.sh <tern.app> <version> <disk image>
#          <Claude Agent SDK's package folder> <folder for the logs of a failure>
set -euo pipefail

if [[ $# -ne 5 ]]; then
	sed -n '/^# usage:/,/^set /{/^#/s/^# //p;}' "$0" >&2
	exit 2
fi
root="$(cd "$(dirname "$0")/.." && pwd)"
app="$1"
version="$2"
image="$3"
sdk="$4"
logs="$5"
work="$(mktemp -d "${TMPDIR:-/tmp}/tern-older.XXXXXX")"
trap 'rm -rf "$work"' EXIT

older="$work/tern.app"
ditto "$app" "$older"
for key in CFBundleShortVersionString CFBundleVersion; do
	/usr/libexec/PlistBuddy -c "Set :$key 0.0.0" "$older/Contents/Info.plist"
done
# The bundle's signature seals its Info.plist.
codesign --force --options runtime --entitlements "$root/scripts/tern.entitlements" --sign - "$older"
"$root/scripts/bundle-macos-dmg.sh" "$older" 0.0.0 "$work/older.dmg"

node "$root/scripts/smoke-installed-app.mjs" --disposable-computer \
	--package "$image" --older "$work/older.dmg" --version "$version" --sdk "$sdk" --logs "$logs"
node "$root/scripts/installed-app/breaks.mjs" \
	--package "$image" --older "$work/older.dmg" --version "$version" --sdk "$sdk" --logs "$logs"
