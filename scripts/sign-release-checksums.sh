#!/usr/bin/env bash
# Finishes a platform's release assets as the release contract asks
# (docs/release.md, "Platform contract"): adds the OpenPGP release key's public
# half as the table's release key asset (tern-release.asc), writes
# SHA256SUMS-<platform> over every other file in <stage>, signs it into
# SHA256SUMS-<platform>.sig with the release key, and checks both against the
# exported key alone, as release.yml's publish job and a person do.
#
# The private key comes from RELEASE_SIGNING_PRIVATE_KEY, armored, as the
# `release` environment gives it. Its primary fingerprint must be the one the
# platform table pins. TERN_RELEASE_PLATFORMS names the platform table
# (default: .github/release-platforms.json).
#
# usage: scripts/sign-release-checksums.sh <stage> <platform>
set -euo pipefail
umask 077

usage='usage: scripts/sign-release-checksums.sh <stage> <platform>'
fail() {
	echo "$1" >&2
	exit 1
}

if [[ $# -ne 2 ]]; then
	echo "$usage" >&2
	exit 2
fi
stage="$1"
platform="$2"
root="$(cd "$(dirname "$0")/.." && pwd)"
table="${TERN_RELEASE_PLATFORMS:-$root/.github/release-platforms.json}"

if [[ ! "$platform" =~ ^[a-z][a-z0-9]*$ ]]; then
	fail "Expected a platform ID such as macos, not '$platform'."
fi
if ! release_key="$(python3 - "$table" "$platform" <<'PY'
import json
import re
import sys

try:
    with open(sys.argv[1]) as file:
        table = json.load(file)
    ids = [entry["id"] for entry in table["platforms"]]
    key = table["release-key"]
    asset, fingerprint = key["asset"], key["fingerprint"]
except (OSError, ValueError, KeyError, TypeError) as error:
    sys.exit(f"{sys.argv[1]} is not a valid platform table: {error!r}")
if sys.argv[2] not in ids:
    sys.exit(f"{sys.argv[1]} lists no platform {sys.argv[2]}.")
if not isinstance(asset, str) or not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9._+-]*", asset):
    sys.exit(f"{sys.argv[1]} names no valid release key asset.")
if not isinstance(fingerprint, str) or not re.fullmatch(r"[0-9A-F]{40}", fingerprint):
    sys.exit(f"Set release-key.fingerprint in {sys.argv[1]} to the release key's full primary fingerprint, in capitals.")
print(asset, fingerprint)
PY
)"; then
	fail 'Could not read the release key from the platform table.'
fi
key_asset="${release_key% *}"
fingerprint="${release_key#* }"
sums="SHA256SUMS-$platform"

if [[ -z "${RELEASE_SIGNING_PRIVATE_KEY:-}" ]]; then
	fail "The release environment is missing RELEASE_SIGNING_PRIVATE_KEY. Add the OpenPGP release key as a secret of the release environment (docs/release.md, \"Signing in CI\"); nothing was signed."
fi
private_key="$RELEASE_SIGNING_PRIVATE_KEY"
unset RELEASE_SIGNING_PRIVATE_KEY
if command -v sha256sum >/dev/null; then
	sha256=(sha256sum)
else
	sha256=(shasum -a 256)
fi

if [[ -L "$stage" || ! -d "$stage" ]]; then
	fail "$stage is not a folder of release assets."
fi
stage="$(cd "$stage" && pwd)"
files=()
while IFS= read -r -d '' path; do
	# find runs inside the stage, so the name is checked there, not here.
	name="${path#./}"
	if [[ -L "$stage/$name" || ! -f "$stage/$name" ]]; then
		fail "$stage/$name is not a regular file; the release assets are plain files only."
	fi
	if [[ "$name" == "$sums" || "$name" == "$sums.sig" || "$name" == "$key_asset" ]]; then
		fail "$stage already holds $name, which this script writes."
	fi
	files+=("$name")
done < <(cd "$stage" && find . -mindepth 1 -print0)
if [[ ${#files[@]} -eq 0 ]]; then
	fail "$stage holds no release assets to list in $sums."
fi

for tool in gpg gpgconf; do
	if ! command -v "$tool" >/dev/null; then
		fail "$tool is not installed. Install GnuPG to sign the release checksums."
	fi
done
work="$(mktemp -d "${TMPDIR:-/tmp}/tern-checksums.XXXXXX")"
cleanup() {
	gpgconf --homedir "$work/signing" --kill all 2>/dev/null || true
	gpgconf --homedir "$work/checking" --kill all 2>/dev/null || true
	rm -rf -- "$work"
}
trap cleanup EXIT
mkdir -m 700 "$work/signing" "$work/checking"
signing=(gpg --no-options --homedir "$work/signing" --batch --no-tty --no-auto-key-retrieve)
checking=(gpg --no-options --homedir "$work/checking" --batch --no-tty --no-auto-key-retrieve)

# The primary fingerprints of a keyring's secret or public keys, one per line.
# usage: primaries secret|public <gpg command>
primaries() {
	local kind="$1"
	shift
	"$@" --with-colons "--list-$kind-keys" 2>/dev/null |
		awk -F: '$1 == "sec" || $1 == "pub" { primary = 1; next }
			$1 == "ssb" || $1 == "sub" { primary = 0 }
			$1 == "fpr" && primary { print $10; primary = 0 }'
}

if ! printf '%s\n' "$private_key" | "${signing[@]}" --import >/dev/null 2>&1; then
	fail 'Could not import RELEASE_SIGNING_PRIVATE_KEY. Store the armored private key (gpg --armor --export-secret-keys).'
fi
unset private_key
if [[ "$(primaries secret "${signing[@]}")" != "$fingerprint" ]]; then
	fail "RELEASE_SIGNING_PRIVATE_KEY should hold the one key the platform table pins, $fingerprint."
fi
"${signing[@]}" --armor --export "$fingerprint" >"$stage/$key_asset"
chmod 644 "$stage/$key_asset"
files+=("$key_asset")

(
	cd "$stage"
	printf '%s\0' "${files[@]}" | LC_ALL=C sort -z | xargs -0 "${sha256[@]}" --
) >"$stage/$sums"
if ! "${signing[@]}" --pinentry-mode error --local-user "$fingerprint" --digest-algo SHA256 \
	--detach-sign --output "$stage/$sums.sig" "$stage/$sums" 2>"$work/sign.log"; then
	cat "$work/sign.log" >&2
	fail "Could not sign $sums with the release key."
fi
chmod 644 "$stage/$sums" "$stage/$sums.sig"

# What a person checks: the signature against the published key alone, and
# every file against the list.
"${checking[@]}" --import "$stage/$key_asset" >/dev/null 2>&1
if [[ "$(primaries public "${checking[@]}")" != "$fingerprint" ]]; then
	fail "$key_asset does not hold the release key alone."
fi
status="$("${checking[@]}" --status-fd 1 --verify "$stage/$sums.sig" "$stage/$sums" 2>/dev/null || true)"
if ! awk -v expected="$fingerprint" '
	$1 == "[GNUPG:]" && $2 == "GOODSIG" { good++ }
	$1 == "[GNUPG:]" && $2 == "VALIDSIG" { valid++; primary = $12 }
	END { exit !(good == 1 && valid == 1 && primary == expected) }
' <<<"$status"; then
	fail "$sums.sig does not verify against $key_asset."
fi
if ! (cd "$stage" && "${sha256[@]}" --check --strict "$sums" >/dev/null); then
	fail "The files in $stage do not match $sums."
fi
echo "Signed $sums for $platform with $fingerprint"
