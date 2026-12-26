#!/usr/bin/env bash
# Makes the signatures crates/updater tests read, with a disposable GnuPG key
# that is thrown away afterwards. Run it from the repository root.
set -euo pipefail
F=crates/updater/src/openpgp/fixtures
rm -rf $F; mkdir -p $F
d=$(mktemp -d /tmp/tg.XXXX)
run() { gpg --no-options --homedir "$d" --batch --pinentry-mode loopback --passphrase '' "$@" 2>/dev/null; }
run --quick-generate-key 'Release Test <test@example.invalid>' ed25519 sign never
run --quick-generate-key 'Other Test <test@example.invalid>' ed25519 cert never
OTHER=$(run --with-colons --list-keys Other | awk -F: '$1=="fpr"{print $10; exit}')
run --quick-add-key "$OTHER" ed25519 sign never
KEY=$(run --with-colons --list-keys Release | awk -F: '$1=="fpr"{print $10; exit}')
echo "$KEY" > $F/key.fingerprint
run --armor --export "$KEY" > $F/key.asc
printf 'deadbeef  tern-macos-arm64.zip\n' > $F/data.txt
run --local-user "$KEY" --digest-algo SHA256 --detach-sign --output $F/sha256.sig $F/data.txt
run --local-user "$KEY" --digest-algo SHA512 --detach-sign --output $F/sha512.sig $F/data.txt
run --local-user "$OTHER" --digest-algo SHA256 --detach-sign --output $F/other.sig $F/data.txt
run --default-sig-expire 1d --local-user "$KEY" --digest-algo SHA256 --detach-sign --output $F/expiring.sig $F/data.txt
# A release's signed files, as release-macos stages them.
R=crates/updater/src/release/fixtures
rm -rf $R; mkdir -p $R/good $R/disagree
printf 'synthetic archive\n' > $R/archive.bin
digest=$(shasum -a 256 $R/archive.bin | cut -d' ' -f1)
size=$(stat -f %z $R/archive.bin)
write() {
	dir=$1 sha=$2
	printf '{\n  "schema": 1,\n  "version": "1.20261226.0",\n  "archive": "tern-macos-arm64.zip",\n  "sha256": "%s",\n  "size": %s\n}\n' "$sha" "$size" > "$dir"/latest-macos.json
	cp $R/archive.bin "$dir"/tern-macos-arm64.zip
	(cd "$dir" && shasum -a 256 latest-macos.json tern-macos-arm64.zip > SHA256SUMS-macos)
	rm "$dir"/tern-macos-arm64.zip
	run --local-user "$KEY" --digest-algo SHA256 --detach-sign --output "$dir"/SHA256SUMS-macos.sig "$dir"/SHA256SUMS-macos
}
write $R/good "$digest"
write $R/disagree "$(printf '0%.0s' $(seq 64))"
# The lists the Linux and Windows releases sign, with a key of their own. Every
# installer in them is the archive above, which the tests serve for each.
P=crates/updater/src/fetch/fixtures
rm -rf $P; mkdir -p $P
run --quick-generate-key 'Package Test <test@example.invalid>' ed25519 sign never
PACKAGES=$(run --with-colons --list-keys Package | awk -F: '$1=="fpr"{print $10; exit}')
run --armor --export "$PACKAGES" > $P/fixture.asc
sums() {
	list=$1 script=$2 stage=$d/$1
	shift 2
	mkdir "$stage"
	cp $P/fixture.asc "$stage"/tern-release.asc
	printf 'synthetic installer script\n' > "$stage/$script"
	for name in "$@"; do cp $R/archive.bin "$stage/$name"; done
	(cd "$stage" && printf '%s\n' * | LC_ALL=C sort | xargs shasum -a 256) > "$P/$list"
	run --local-user "$PACKAGES" --digest-algo SHA256 --detach-sign --output "$P/$list.sig" "$P/$list"
}
sums SHA256SUMS-linux install-linux.sh \
	tern-desktop_1.20261226.0_amd64.deb tern-desktop-1.20261226.0-1-x86_64.pkg.tar.zst \
	tern-linux-amd64.deb tern-linux-x86_64.pkg.tar.zst
sums SHA256SUMS-windows install-windows.ps1 tern-windows-x86_64.exe
gpgconf --homedir "$d" --kill all; rm -rf "$d"
date +%s  # the new SIGNED_AT in openpgp/tests.rs
