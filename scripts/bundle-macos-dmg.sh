#!/usr/bin/env bash
# Packs a built tern.app into the disk image people install from: the app
# beside a shortcut to /Applications to drag it onto. Then mounts the image
# read-only, as a person opens it, and checks what they would get before it
# writes <output.dmg>:
# - hdiutil verifies the image's checksums;
# - the volume holds only tern.app and the shortcut to /Applications;
# - its tern.app has the same files as the app it was packed from, the given
#   version, arm64 code and a valid signature;
# - nothing of the Claude Agent SDK is in it, which tern does not
#   redistribute (#763).
# The Release: macOS workflow runs it after the app's smoke test passes, and
# again on the signed app (.github/workflows/release-macos.yml,
# scripts/sign-macos-release.sh, docs/ci.md).
#
# usage: scripts/bundle-macos-dmg.sh <tern.app> <version> <output.dmg>
set -euo pipefail

usage='usage: scripts/bundle-macos-dmg.sh <tern.app> <version> <output.dmg>'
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
dmg="$3"

if [[ "$(uname -s)" != Darwin ]]; then
	fail 'The disk image is made with hdiutil, which needs macOS.'
fi
if [[ -L "$app" || ! -f "$app/Contents/Info.plist" ]]; then
	fail "$app is not an app bundle. Build it first with scripts/bundle-macos.sh."
fi
if [[ ! "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
	fail "Expected a bare version such as 1.20261219.0, not '$version'."
fi
if [[ "$dmg" != *.dmg || -d "$dmg" || -L "$dmg" ]]; then
	fail "The output must be a .dmg file path, not '$dmg'."
fi

work="$(mktemp -d "${TMPDIR:-/tmp}/tern-dmg.XXXXXX")"
# macOS refuses to mount an image on a folder of some volumes, such as an
# external drive TMPDIR may point to, so the mount point is on the startup disk.
mount="$(mktemp -d /tmp/tern-dmg-mount.XXXXXX)"
attached=""
cleanup() {
	if [[ -n "$attached" ]] && ! hdiutil detach "$mount" -quiet && ! hdiutil detach "$mount" -force -quiet; then
		echo "Could not eject the disk image at $mount; eject it, then remove $work." >&2
	else
		rmdir "$mount" 2>/dev/null || true
	fi
	rm -rf "$work"
}
trap cleanup EXIT

stage="$work/stage"
mkdir "$stage"
# ditto keeps the bundle's signature, extended attributes and symlinks.
ditto "$app" "$stage/tern.app"
ln -s /Applications "$stage/Applications"

# hdiutil create now and then fails with "Resource busy" on hosted runners
# while the system still holds the folder it reads; a moment later it succeeds.
image="$work/tern.dmg"
for attempt in 1 2 3; do
	if hdiutil create -volname tern -srcfolder "$stage" -fs HFS+ -format UDZO \
		-imagekey zlib-level=9 -ov "$image" >"$work/create.log" 2>&1; then
		break
	fi
	if [[ $attempt -eq 3 ]]; then
		cat "$work/create.log" >&2
		fail 'hdiutil could not create the disk image three times in a row.'
	fi
	echo "hdiutil create failed (attempt $attempt of 3); trying again" >&2
	sleep $((attempt * 5))
done
if ! hdiutil verify "$image" >/dev/null; then
	fail 'hdiutil verify rejected the new disk image.'
fi

if ! hdiutil attach "$image" -readonly -nobrowse -noautoopen -mountpoint "$mount" >/dev/null; then
	fail 'hdiutil could not mount the new disk image.'
fi
attached=1

entries="$(cd "$mount" && find . -mindepth 1 -maxdepth 1 ! -name '.*' | LC_ALL=C sort | tr '\n' ' ')"
if [[ "$entries" != "./Applications ./tern.app " ]]; then
	fail "The disk image should hold only tern.app and Applications, not: $entries"
fi
if [[ ! -L "$mount/Applications" || "$(readlink "$mount/Applications")" != /Applications ]]; then
	fail 'Applications in the disk image is not a shortcut to /Applications.'
fi
installed="$mount/tern.app"

sdk="$(find "$mount" -path '*claude-agent-sdk*' -print -quit)"
if [[ -n "$sdk" ]]; then
	fail "The disk image ships the Claude Agent SDK: ${sdk#"$mount"/}"
fi

# Every file by its digest, every symlink by its target, and every folder, so
# the image is shown to hold exactly the app that was tested.
manifest() {
	(
		cd "$1"
		find . -type d -print | sed 's/^/dir /'
		find . -type l -print | while IFS= read -r link; do
			printf 'link %s -> %s\n' "$link" "$(readlink "$link")"
		done
		find . -type f -exec shasum -a 256 {} +
	) | LC_ALL=C sort
}
if ! diff -u <(manifest "$app") <(manifest "$installed") >"$work/manifest.diff"; then
	head -n 40 "$work/manifest.diff" >&2
	fail 'tern.app in the disk image differs from the app it was packed from.'
fi

plist="$installed/Contents/Info.plist"
for key in CFBundleShortVersionString CFBundleVersion; do
	found="$(/usr/libexec/PlistBuddy -c "Print :$key" "$plist" 2>/dev/null || true)"
	if [[ "$found" != "$version" ]]; then
		fail "tern.app in the disk image has $key '$found', not $version."
	fi
done
for binary in tern tern-server tern-tailnet; do
	archs="$(lipo -archs "$installed/Contents/MacOS/$binary" 2>/dev/null || true)"
	if [[ " $archs " != *" arm64 "* ]]; then
		fail "$binary in the disk image has no arm64 code (found: ${archs:-none})."
	fi
done
if ! codesign --verify --deep --strict "$installed" ||
	! codesign --verify --strict "$installed/Contents/MacOS/tern-server" ||
	! codesign --verify --strict "$installed/Contents/MacOS/tern-tailnet"; then
	fail 'tern.app in the disk image does not pass codesign --verify.'
fi

hdiutil detach "$mount" -quiet
attached=""
mkdir -p "$(dirname "$dmg")"
mv -f "$image" "$dmg"
echo "$dmg"
shasum -a 256 "$dmg"
