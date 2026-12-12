#!/usr/bin/env bash
# Stage and sign the packages that passed the installed-package checks.
# usage: scripts/sign-linux-release.sh <packages> <new stage> <version> <fingerprint>
set -euo pipefail
umask 077

packages="$(realpath "${1:?pass the tested package directory}")"
stage="${2:?pass the new release staging directory}"
version="${3:?pass the bare workspace version}"
fingerprint="${4:?pass the pinned OpenPGP primary key fingerprint}"
fingerprint="${fingerprint^^}"
if [[ ! "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ || ! "$fingerprint" =~ ^[0-9A-F]{40}$ ]]; then
	echo 'Expected a bare workspace version and a full OpenPGP primary key fingerprint.' >&2
	exit 1
fi
if [[ -z "${LINUX_SIGNING_PRIVATE_KEY:-}" ]]; then
	echo 'The Linux release signing key is missing.' >&2
	exit 1
fi
private_key="$LINUX_SIGNING_PRIVATE_KEY"
unset LINUX_SIGNING_PRIVATE_KEY

root="$(cd "$(dirname "$0")/.." && pwd)"
gnupg="$(mktemp -d)"
cleanup() {
	gpgconf --homedir "$gnupg" --kill gpg-agent 2>/dev/null || true
	rm -rf -- "$gnupg"
}
trap cleanup EXIT
gpg_args=(--no-options --homedir "$gnupg" --batch --no-tty --no-auto-key-retrieve)
if ! printf '%s\n' "$private_key" | gpg "${gpg_args[@]}" --import >/dev/null 2>&1; then
	echo 'Could not import the Linux release signing key.' >&2
	exit 1
fi
unset private_key
if ! gpg "${gpg_args[@]}" --with-colons --list-secret-keys "$fingerprint" 2>/dev/null |
	awk -F: -v expected="$fingerprint" '
		$1 == "sec" { primary = 1 }
		$1 == "ssb" { primary = 0 }
		$1 == "fpr" && primary { count++; if ($10 == expected) pinned++ }
		END { exit !(count == 1 && pinned == 1) }
	'; then
	echo 'The Linux release signing key does not match the pinned primary fingerprint.' >&2
	exit 1
fi

deb="tern-desktop_${version}_amd64.deb"
arch="tern-desktop-${version}-1-x86_64.pkg.tar.zst"
mkdir -- "$stage"
install -m 644 -- "$packages/deb/$deb" "$packages/arch/$arch" "$stage/"
install -m 755 -- "$root/scripts/install-linux.sh" "$stage/install-linux.sh"
cd "$stage"
sha256sum -- "$deb" "$arch" install-linux.sh > SHA256SUMS
if ! gpg "${gpg_args[@]}" --pinentry-mode error --local-user "$fingerprint" \
	--digest-algo SHA256 --detach-sign --output SHA256SUMS.sig SHA256SUMS 2>/dev/null; then
	echo 'Could not sign the Linux release manifest.' >&2
	exit 1
fi
gpg "${gpg_args[@]}" --armor --export "$fingerprint" > tern-linux-release.asc
test -s tern-linux-release.asc
