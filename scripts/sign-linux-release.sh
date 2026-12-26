#!/usr/bin/env bash
# Stage and sign the packages that passed the installed-package checks.
# usage: scripts/sign-linux-release.sh <packages> <new stage> <version>
set -euo pipefail
umask 077

packages="$(realpath "${1:?pass the tested package directory}")"
stage="${2:?pass the new release staging directory}"
version="${3:?pass the bare workspace version}"
if [[ ! "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
	echo 'Expected a bare workspace version.' >&2
	exit 1
fi

root="$(cd "$(dirname "$0")/.." && pwd)"
deb="tern-desktop_${version}_amd64.deb"
arch="tern-desktop-${version}-1-x86_64.pkg.tar.zst"
mkdir -- "$stage"
install -m 644 -- "$packages/deb/$deb" "$packages/arch/$arch" "$stage/"
# The README links to releases/latest/download, which needs names that stay the
# same in every release. These are copies of the packages above: the in-app
# updater and install-linux.sh ask for the versioned names.
install -m 644 -- "$packages/deb/$deb" "$stage/tern-linux-amd64.deb"
install -m 644 -- "$packages/arch/$arch" "$stage/tern-linux-x86_64.pkg.tar.zst"
install -m 755 -- "$root/scripts/install-linux.sh" "$stage/install-linux.sh"
exec "$root/scripts/sign-release-checksums.sh" "$stage" linux
