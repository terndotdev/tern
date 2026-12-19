#!/usr/bin/env bash
set -euo pipefail
umask 077

die() {
	printf '%s\n' "$*" >&2
	exit 1
}

if [[ "${1:-}" == --help && $# == 1 ]]; then
	printf '%s\n' 'Usage: install-linux.sh vVERSION SIGNING_FINGERPRINT'
	exit 0
fi
[[ $# == 2 ]] || die 'Usage: install-linux.sh vVERSION SIGNING_FINGERPRINT'
[[ $1 =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ ]] || die 'Use a versioned release tag, such as v1.20261212.0.'
[[ $2 =~ ^[[:xdigit:]]{40}$ ]] || die 'Supply the full OpenPGP fingerprint from the official release instructions.'
((EUID != 0)) || die 'Run the installer as your regular user. It calls sudo for package installation.'
[[ "$(uname -s)" == Linux && "$(uname -m)" == x86_64 ]] || die 'This release supports x86_64 Linux only.'

tag="$1"
version="${tag#v}"
fingerprint="${2^^}"
[[ -r /etc/os-release ]] || die 'Cannot identify this Linux distribution.'
# shellcheck disable=SC1091
source /etc/os-release
case "${ID:-}:${VERSION_ID:-}" in
	ubuntu:24.04|ubuntu:26.04)
		manager=apt
		package="tern-desktop_${version}_amd64.deb"
		;;
	arch:*|cachyos:*)
		manager=pacman
		package="tern-desktop-${version}-1-x86_64.pkg.tar.zst"
		;;
	*) die 'This release supports Ubuntu 24.04 and 26.04, Arch Linux, and CachyOS.' ;;
esac

for tool in "$manager" curl gpg gpgconf pgrep sha256sum sudo; do
	command -v "$tool" >/dev/null || die "Install $tool before running this installer."
done

check_closed() {
	local status
	if pgrep -x 'tern|tern-desktop|tern-server' >/dev/null; then
		die 'Close tern and let its server exit, then run the installer again.'
	else
		status=$?
		[[ "$status" == 1 ]] || die 'Could not check whether tern is running.'
	fi
}

check_closed
work="$(mktemp -d "${TMPDIR:-/tmp}/tern-install.XXXXXXXX")"
gnupg="$work/gnupg"
cleanup() {
	gpgconf --homedir "$gnupg" --kill gpg-agent 2>/dev/null || true
	rm -rf -- "$work"
}
trap cleanup EXIT
mkdir -m 700 "$gnupg"
gpg_args=(--no-options --homedir "$gnupg" --batch --no-tty --no-auto-key-retrieve)
base="https://github.com/terndotdev/tern/releases/download/$tag"
download() {
	curl -q --fail --silent --show-error --location --proto '=https' --proto-redir '=https' \
		--connect-timeout 15 --max-time 600 --output "$work/$1" "$base/$1" ||
		die "Could not download $1 for $tag."
}

download tern-release.asc
download SHA256SUMS-linux
download SHA256SUMS-linux.sig
gpg "${gpg_args[@]}" --import "$work/tern-release.asc" >/dev/null 2>&1 ||
	die 'Could not import the release key.'
status="$(gpg "${gpg_args[@]}" --status-fd 1 --verify "$work/SHA256SUMS-linux.sig" "$work/SHA256SUMS-linux" 2>/dev/null)" ||
	die 'The release manifest signature is invalid.'
# VALIDSIG gives the primary fingerprint even when a subkey signed. Require
# GOODSIG as well, since an expired or revoked key can still give VALIDSIG.
if ! awk -v expected="$fingerprint" '
	$1 == "[GNUPG:]" && $2 == "GOODSIG" { good++ }
	$1 == "[GNUPG:]" && $2 == "VALIDSIG" { valid++; primary = $12 }
	END { exit !(good == 1 && valid == 1 && primary == expected) }
' <<< "$status"; then
	die 'The release manifest was not signed by the pinned release key.'
fi

digest="$(awk -v package="$package" '
	$2 == package {
		count++
		if (NF == 2 && length($1) == 64 && $1 ~ /^[0-9a-f]+$/) digest = $1
	}
	END {
		if (count != 1 || digest == "") exit 1
		print digest
	}
' "$work/SHA256SUMS-linux")" || die "The signed manifest lacks a unique checksum for $package."
download "$package"
if ! (cd "$work" && printf '%s  %s\n' "$digest" "$package" | sha256sum --check --status); then
	die "The downloaded package failed SHA-256 verification: $package."
fi

check_closed
# APT's _apt user can read the verified file. Only this user owns the
# directory and can replace its contents.
chmod 755 "$work"
chmod 644 "$work/$package"
case "$manager" in
	apt) sudo apt install --reinstall "$work/$package" ;;
	pacman) sudo pacman -U "$work/$package" ;;
esac
