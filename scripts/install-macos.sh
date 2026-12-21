#!/usr/bin/env bash
# Installs tern on an Apple Silicon Mac from GitHub Releases (docs/release.md,
# "macOS signing"). It downloads the release's signed checksum list, its update
# manifest and tern-macos-arm64.zip, and installs tern.app only when:
# - the archive matches the SHA-256 that SHA256SUMS-macos and latest-macos.json
#   both give, and the manifest matches SHA256SUMS-macos too;
# - with GnuPG installed, SHA256SUMS-macos.sig verifies against the release
#   key pinned below;
# - the unpacked app is the version the manifest names and is signed with
#   tern's Developer ID: its bundle identifier and Team ID are pinned below.
# curl sets no quarantine attribute and ditto is told to keep none, so the app
# opens without a Gatekeeper prompt; the code signature check above is what
# stands in for it.
#
# The new app is copied next to the old one first and then renamed into place,
# so tern.app is never left half copied. Set TERN_INSTALL_DIR to install
# somewhere other than /Applications, such as ~/Applications.
#
# usage: install-macos.sh [vVERSION]   (default: the latest release)
set -euo pipefail
umask 022

# What the release is signed with, as .github/release-platforms.json pins it.
bundle_id=io.github.opficdev.tern
team_id=4CPC6N38WA
release_fingerprint=B79637B70295E3DE97E0E815729C56339AF5D111
repository=terndotdev/tern

die() {
	printf '%s\n' "$*" >&2
	exit 1
}

usage='Usage: install-macos.sh [vVERSION]'
if [[ "${1:-}" == --help && $# == 1 ]]; then
	printf '%s\n' "$usage"
	exit 0
fi
[[ $# -le 1 ]] || die "$usage"
tag="${1:-}"
if [[ -n "$tag" && ! "$tag" =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
	die 'Use a versioned release tag, such as v1.20261226.0, or no argument for the latest release.'
fi
((EUID != 0)) || die 'Run the installer as your regular user, without sudo.'
[[ "$(uname -s)" == Darwin && "$(uname -m)" == arm64 ]] || die 'This release supports Apple Silicon Macs only.'

for tool in curl ditto shasum codesign pgrep plutil /usr/libexec/PlistBuddy; do
	command -v "$tool" >/dev/null || die "Could not find $tool, which macOS includes. Check your PATH."
done

destination="${TERN_INSTALL_DIR:-/Applications}"
[[ "$destination" == /* ]] || die 'Set TERN_INSTALL_DIR to an absolute path.'
[[ -d "$destination" && ! -L "$destination" ]] || die "$destination is not a folder. Create it first."
[[ -w "$destination" ]] ||
	die "You cannot write to $destination. Ask an administrator, or install into your own folder with TERN_INSTALL_DIR=\"\$HOME/Applications\"."
target="$destination/tern.app"
[[ ! -L "$target" ]] || die "$target is a symbolic link. Remove it, then run the installer again."

check_closed() {
	local status
	if pgrep -x 'tern|tern-server' >/dev/null; then
		die 'Quit tern and let its server exit, then run the installer again.'
	else
		status=$?
		[[ "$status" == 1 ]] || die 'Could not check whether tern is running.'
	fi
}

check_closed
work="$(mktemp -d "${TMPDIR:-/tmp}/tern-install.XXXXXXXX")"
staged=""
previous=""
cleanup() {
	if [[ -n "${GNUPGHOME_TERN:-}" ]]; then
		gpgconf --homedir "$GNUPGHOME_TERN" --kill all 2>/dev/null || true
		rm -rf -- "$GNUPGHOME_TERN"
	fi
	[[ -z "$staged" ]] || rm -rf -- "$staged"
	rm -rf -- "$work"
}
trap cleanup EXIT

download() {
	curl -q --fail --silent --show-error --location --proto '=https' --proto-redir '=https' \
		--connect-timeout 15 --max-time 900 --output "$work/$2" "$1/$2" ||
		die "Could not download $2${tag:+ for $tag}. Check your connection and try again."
}

# The latest release is found through its manifest, then every file comes from
# that one tag, so a release published in between cannot mix two versions.
if [[ -z "$tag" ]]; then
	download "https://github.com/$repository/releases/latest/download" latest-macos.json
	latest="$(plutil -extract version raw -o - "$work/latest-macos.json" 2>/dev/null)" ||
		die 'The latest release has no valid latest-macos.json.'
	[[ "$latest" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || die 'The latest release names an invalid version.'
	tag="v$latest"
	rm -f -- "$work/latest-macos.json"
fi
version="${tag#v}"
base="https://github.com/$repository/releases/download/$tag"

download "$base" SHA256SUMS-macos
if command -v gpg >/dev/null && command -v gpgconf >/dev/null; then
	download "$base" SHA256SUMS-macos.sig
	download "$base" tern-release.asc
	# GnuPG puts its agent's sockets in the keyring folder, and a socket path
	# must fit in 104 bytes, which a folder under TMPDIR may not leave room for.
	GNUPGHOME_TERN="$(mktemp -d /tmp/tern-gpg.XXXXXXXX)"
	gpg_args=(--no-options --homedir "$GNUPGHOME_TERN" --batch --no-tty --no-auto-key-retrieve)
	gpg "${gpg_args[@]}" --import "$work/tern-release.asc" >/dev/null 2>&1 ||
		die 'Could not import the release key.'
	status="$(gpg "${gpg_args[@]}" --status-fd 1 --verify "$work/SHA256SUMS-macos.sig" "$work/SHA256SUMS-macos" 2>/dev/null)" ||
		die 'The release checksum signature is invalid.'
	# VALIDSIG gives the primary fingerprint even when a subkey signed. Require
	# GOODSIG as well, since an expired or revoked key can still give VALIDSIG.
	if ! awk -v expected="$release_fingerprint" '
		$1 == "[GNUPG:]" && $2 == "GOODSIG" { good++ }
		$1 == "[GNUPG:]" && $2 == "VALIDSIG" { valid++; primary = $12 }
		END { exit !(good == 1 && valid == 1 && primary == expected) }
	' <<<"$status"; then
		die 'The release checksums were not signed by the pinned release key.'
	fi
	echo 'Verified the release checksums with GnuPG.'
fi

# The one well-formed digest SHA256SUMS-macos lists for a file.
listed() {
	awk -v name="$1" '
		$2 == name {
			count++
			if (NF == 2 && length($1) == 64 && $1 ~ /^[0-9a-f]+$/) digest = $1
		}
		END {
			if (count != 1 || digest == "") exit 1
			print digest
		}
	' "$work/SHA256SUMS-macos"
}
# Checks a downloaded file against its listed digest.
verify() {
	local digest
	digest="$(listed "$1")" || die "SHA256SUMS-macos lacks a unique checksum for $1."
	(cd "$work" && printf '%s  %s\n' "$digest" "$1" | shasum -a 256 --check --status) ||
		die "$1 failed SHA-256 verification. Try again; if it fails again, report it."
}

download "$base" latest-macos.json
verify latest-macos.json
field() {
	plutil -extract "$1" raw -o - "$work/latest-macos.json" 2>/dev/null
}
manifest_version="$(field version)" || die 'latest-macos.json names no version.'
[[ "$manifest_version" == "$version" ]] || die "latest-macos.json for $tag names another version, $manifest_version."
archive="$(field archive)" || die 'latest-macos.json names no archive.'
[[ "$archive" == tern-macos-arm64.zip ]] || die "latest-macos.json names an unexpected archive, $archive."
manifest_digest="$(field sha256)" || die 'latest-macos.json gives no SHA-256 for the archive.'
listed_digest="$(listed "$archive")" || die "SHA256SUMS-macos lacks a unique checksum for $archive."
[[ "$manifest_digest" == "$listed_digest" ]] ||
	die 'latest-macos.json and SHA256SUMS-macos disagree about the archive.'

echo "Downloading tern $version"
download "$base" "$archive"
verify "$archive"

unpacked="$work/unpacked"
mkdir "$unpacked"
ditto -x -k --noqtn "$work/$archive" "$unpacked" 2>/dev/null || die "Could not unpack $archive."
entries="$(cd "$unpacked" && find . -mindepth 1 -maxdepth 1 | LC_ALL=C sort | tr '\n' ' ')"
[[ "$entries" == "./tern.app " ]] || die "$archive does not hold tern.app alone."
app="$unpacked/tern.app"
[[ -d "$app" && ! -L "$app" ]] || die "$archive does not hold tern.app alone."
found="$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$app/Contents/Info.plist" 2>/dev/null || true)"
[[ "$found" == "$version" ]] || die "The downloaded tern.app is version '${found:-unknown}', not $version."
requirement="=identifier \"$bundle_id\" and anchor apple generic and certificate leaf[subject.OU] = \"$team_id\""
codesign --verify --deep --strict -R "$requirement" "$app" 2>/dev/null ||
	die "The downloaded tern.app is not signed by tern's Developer ID ($team_id). Nothing was installed."

# Copied next to the old app first, so the rename below stays on one volume.
staged="$(mktemp -d "$destination/.tern-install.XXXXXXXX")"
ditto --noqtn "$app" "$staged/tern.app" || die "Could not copy tern.app into $destination."
check_closed
if [[ -e "$target" ]]; then
	previous="$staged/previous.app"
	mv -- "$target" "$previous" || die "Could not move the installed $target aside. Nothing was changed."
fi
# mv would move the new app into a folder that appeared at the target meanwhile.
if [[ -e "$target" || -L "$target" ]] || ! mv -- "$staged/tern.app" "$target"; then
	if [[ -n "$previous" ]] && mv -- "$previous" "$target"; then
		die "Could not put the new tern.app in place. The installed version was kept."
	fi
	kept="$destination/tern-previous.app"
	if [[ -n "$previous" ]] && [[ ! -e "$kept" ]] && mv -- "$previous" "$kept"; then
		die "Could not put the new tern.app in place. The installed version is kept at $kept."
	fi
	# Keeps the folder that holds the old app, so nothing is lost.
	[[ -z "$previous" ]] || staged=""
	die "Could not put the new tern.app in place.${previous:+ The installed version is kept at $previous.}"
fi
echo "Installed tern $version at $target"
