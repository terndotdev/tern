#!/usr/bin/env bash
# Signs a tested tern.app for a release without rebuilding it, and packs the
# disk image people install from (docs/release.md, "Signing in CI"):
# - imports the certificate into a temporary keychain it deletes afterwards,
#   and puts that keychain on the keychain search list only while it signs;
# - signs the nested code first, then the app, with the hardened runtime and a
#   secure timestamp, and checks each signature: the certificate the platform
#   table names, its chain up to the table's anchor, the runtime flag and the
#   timestamp;
# - until the table's notarize-until date, notarizes the app with notarytool,
#   staples it and checks it with spctl;
# - packs <output dir>/tern-macos-arm64.dmg with scripts/bundle-macos-dmg.sh,
#   signs the image and, until that date, notarizes and staples it too;
# - packs <output dir>/tern-macos-arm64.zip and latest-macos.json from the
#   signed app with scripts/bundle-macos-zip.sh, for the curl installer and the
#   in-app updater, and adds the installer, install-macos.sh.
# The release-macos job in release.yml runs it, on the app the Release: macOS
# workflow built and tested (.github/workflows/release-macos.yml).
# SHA256SUMS-macos and its signature are scripts/sign-release-checksums.sh's.
#
# The secrets come from the environment, as the `release` environment gives
# them:
#   MACOS_CERTIFICATE_P12       the Developer ID Application certificate and
#                               its private key, a .p12 in base64
#   MACOS_CERTIFICATE_PASSWORD  the .p12's password
#   MACOS_NOTARY_KEY            the App Store Connect API key for notarytool,
#                               the .p8 file's text (or that text in base64)
#   MACOS_NOTARY_KEY_ID         its key ID
#   MACOS_NOTARY_ISSUER         its issuer ID
# The notary key is needed only until the notarize-until date.
# MACOS_SIGNING_KEYCHAIN names the temporary keychain to create (default: one
# in a new temporary folder), so a later step can delete it if this script
# never got to. TERN_RELEASE_PLATFORMS names the platform table (default:
# .github/release-platforms.json).
#
# usage: scripts/sign-macos-release.sh <tern.app> <version> <output dir>
set -euo pipefail
umask 077

usage='usage: scripts/sign-macos-release.sh <tern.app> <version> <output dir>'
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
root="$(cd "$(dirname "$0")/.." && pwd)"
table="${TERN_RELEASE_PLATFORMS:-$root/.github/release-platforms.json}"

if [[ ! "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
	fail "Expected a bare version such as 1.20261219.0, not '$version'."
fi

# What the platform table says about signing on macOS: the certificate's name
# prefix, the root its chain ends at, the day notarization stops and the Team
# ID the curl installer and the in-app updater pin.
if ! signer="$(python3 - "$table" <<'PY'
import datetime
import json
import re
import sys

try:
    with open(sys.argv[1]) as table:
        platforms = {entry["id"]: entry for entry in json.load(table)["platforms"]}
    signer = platforms["macos"]["signer"]
    certificate, anchor, until = signer["certificate"], signer["anchor"], signer["notarize-until"]
    team = signer["team-id"]
    datetime.date.fromisoformat(until)
except (OSError, ValueError, KeyError, TypeError) as error:
    sys.exit(f"{sys.argv[1]} has no valid macos signer: {error!r}")
if not certificate.strip() or not anchor.strip() or "\n" in certificate + anchor:
    sys.exit(f"{sys.argv[1]} needs the macos signer's certificate and anchor names.")
if not isinstance(team, str) or not re.fullmatch(r"[0-9A-Z]{10}", team):
    sys.exit(f"{sys.argv[1]} needs the macos signer's team-id, the certificate's 10-character Team ID.")
print(certificate, anchor, until, team, sep="\n")
PY
)"; then
	fail 'Could not read how to sign the macOS release from the platform table.'
fi
certificate="$(sed -n 1p <<<"$signer")"
anchor="$(sed -n 2p <<<"$signer")"
notarize_until="$(sed -n 3p <<<"$signer")"
team_id="$(sed -n 4p <<<"$signer")"
notarize=""
if [[ "$(date -u +%F)" < "$notarize_until" ]]; then
	notarize=1
fi

# Every secret that is missing, named at once, before anything is signed.
required=(MACOS_CERTIFICATE_P12 MACOS_CERTIFICATE_PASSWORD)
if [[ -n "$notarize" ]]; then
	required+=(MACOS_NOTARY_KEY MACOS_NOTARY_KEY_ID MACOS_NOTARY_ISSUER)
fi
missing=()
for name in "${required[@]}"; do
	if [[ -z "${!name:-}" ]]; then
		missing+=("$name")
	fi
done
if [[ ${#missing[@]} -gt 0 ]]; then
	fail "The release environment is missing ${missing[*]}. Add them as secrets of the release environment (docs/release.md, \"Signing in CI\"); nothing was signed."
fi

if [[ "$(uname -s)" != Darwin ]]; then
	fail 'A macOS release is signed with codesign, which needs macOS.'
fi
if [[ -L "$app" || ! -f "$app/Contents/Info.plist" || ! -f "$app/Contents/MacOS/tern" ||
	! -f "$app/Contents/MacOS/tern-server" || ! -f "$app/Contents/MacOS/tern-tailnet" || ! -d "$app/Contents/Resources/bridge" ]]; then
	fail "$app is not a tern.app bundle. Pass the app the release build tested."
fi
for key in CFBundleShortVersionString CFBundleVersion; do
	found="$(/usr/libexec/PlistBuddy -c "Print :$key" "$app/Contents/Info.plist" 2>/dev/null || true)"
	if [[ "$found" != "$version" ]]; then
		fail "$app has $key '$found', not $version."
	fi
done
if ! codesign --verify --deep --strict "$app"; then
	fail "$app does not pass codesign --verify as the build left it."
fi
if [[ -e "$out" || -L "$out" ]]; then
	fail "$out already exists. Pass a new folder for the release assets."
fi

work="$(mktemp -d "${TMPDIR:-/tmp}/tern-sign.XXXXXX")"
keychain="${MACOS_SIGNING_KEYCHAIN:-$work/signing.keychain-db}"
created=""
listed=""
before=()
cleanup() {
	# The search list goes back first, so deleting the keychain cannot leave it
	# changed.
	if [[ -n "$listed" ]]; then
		if ! security list-keychains -d user -s ${before[@]+"${before[@]}"} ||
			[[ "$(search_list)" != "$(printf '%s\n' ${before[@]+"${before[@]}"})" ]]; then
			echo "Could not put the keychain search list back as it was: $(tr '\n' ' ' <<<"$(printf '%s\n' ${before[@]+"${before[@]}"})")" >&2
		fi
	fi
	if [[ -n "$created" ]] && ! security delete-keychain "$keychain"; then
		echo "Could not delete the signing keychain $keychain; delete it with: security delete-keychain '$keychain'" >&2
	fi
	rm -rf -- "$work"
}
trap cleanup EXIT

# The keychain search list, without the quotes and indentation security adds.
search_list() {
	security list-keychains -d user | sed -e 's/^[[:space:]]*"//' -e 's/"[[:space:]]*$//'
}

if [[ -e "$keychain" ]]; then
	fail "$keychain already exists. Delete it or name a new keychain in MACOS_SIGNING_KEYCHAIN."
fi
password="$(openssl rand -hex 32)"
while IFS= read -r path; do
	if [[ -n "$path" ]]; then
		before+=("$path")
	fi
done < <(search_list)
security create-keychain -p "$password" "$keychain"
created=1
security set-keychain-settings -lut 7200 "$keychain"
security unlock-keychain -p "$password" "$keychain"
# codesign looks the identity up through the keychain search list even when
# --keychain names the keychain, and answers "no identity found" for one off
# the list. So the keychain goes first on the list while the script signs, and
# cleanup puts the list back as it was.
listed=1
if ! security list-keychains -d user -s "$keychain" ${before[@]+"${before[@]}"}; then
	fail 'Could not add the signing keychain to the keychain search list, which codesign needs to find the identity.'
fi

if ! python3 -c '
import base64, os, sys
sys.stdout.buffer.write(base64.b64decode("".join(os.environ["MACOS_CERTIFICATE_P12"].split()), validate=True))
' >"$work/certificate.p12" 2>/dev/null; then
	fail 'MACOS_CERTIFICATE_P12 is not base64. Store the .p12 file as base64 (base64 -i certificate.p12).'
fi
if ! security import "$work/certificate.p12" -k "$keychain" -f pkcs12 \
	-P "$MACOS_CERTIFICATE_PASSWORD" -T /usr/bin/codesign >/dev/null; then
	fail 'Could not import MACOS_CERTIFICATE_P12. Check that it holds the certificate with its private key and that MACOS_CERTIFICATE_PASSWORD is its password.'
fi
rm -f -- "$work/certificate.p12"
security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k "$password" "$keychain" >/dev/null

# The one identity whose certificate the table names, by its SHA-1, so no other
# certificate on the machine can be picked by mistake.
identities="$(security find-identity -p codesigning "$keychain" |
	sed -n 's/^ *[0-9]*) \([0-9A-F]\{40\}\) "\(.*\)".*$/\1 \2/p' | LC_ALL=C sort -u)"
matching="$(awk -v prefix="$certificate" 'index(substr($0, 42), prefix) == 1' <<<"$identities")"
if [[ -z "$matching" || "$(wc -l <<<"$matching")" -ne 1 ]]; then
	fail "MACOS_CERTIFICATE_P12 should hold one signing identity named \"$certificate...\", but holds: ${identities:-none}."
fi
identity="${matching%% *}"
echo "Signing with ${matching#* }"

# Checks a signature: the table's certificate first, its Team ID, its anchor
# last, a secure timestamp and, for code, the hardened runtime.
check_signature() {
	local path="$1" kind="$2" details authorities
	if ! codesign --verify --strict "$path"; then
		fail "$path does not pass codesign --verify after signing."
	fi
	details="$(codesign -dv --verbose=4 "$path" 2>&1)"
	authorities="$(sed -n 's/^Authority=//p' <<<"$details")"
	if [[ "$(head -n 1 <<<"$authorities")" != "$certificate"* ]]; then
		fail "$path is not signed by \"$certificate...\": ${authorities:-no authority}."
	fi
	if [[ "$(sed -n 's/^TeamIdentifier=//p' <<<"$details")" != "$team_id" ]]; then
		fail "$path is not signed with Team ID $team_id, which the curl installer and the in-app updater pin: $(sed -n 's/^TeamIdentifier=//p' <<<"$details")."
	fi
	if [[ "$(tail -n 1 <<<"$authorities")" != "$anchor" ]]; then
		fail "The signature of $path does not chain up to $anchor (it names: $(tr '\n' ',' <<<"$authorities")). The runner may lack Apple's Developer ID intermediate certificate."
	fi
	if ! grep -q '^Timestamp=' <<<"$details"; then
		fail "$path has no secure timestamp."
	fi
	if [[ "$kind" == code ]] && ! grep -Eq '^CodeDirectory .*flags=0x[0-9a-f]*\([^)]*runtime' <<<"$details"; then
		fail "$path is not signed with the hardened runtime."
	fi
}

sign() {
	codesign --force --timestamp --options runtime --sign "$identity" --keychain "$keychain" "$@"
}

# The digests of the executables as the build left them, to compare with the
# build's log.
shasum -a 256 "$app/Contents/MacOS/tern" "$app/Contents/MacOS/tern-server" "$app/Contents/MacOS/tern-tailnet"

# Nested code is signed before the bundle that seals it: tern-server and
# tern-tailnet, then any native file under the Claude adapter's folder, then the app.
nested=("$app/Contents/MacOS/tern-server" "$app/Contents/MacOS/tern-tailnet")
while IFS= read -r -d '' file; do
	if [[ "$(file -b "$file")" == Mach-O* ]]; then
		nested+=("$file")
	fi
done < <(find "$app/Contents/Resources/bridge" -type f -print0)
for code in "${nested[@]}"; do
	sign "$code"
	check_signature "$code" code
done
sign --entitlements "$root/scripts/tern.entitlements" "$app"
if ! codesign --verify --deep --strict "$app"; then
	fail "$app does not pass codesign --verify --deep after signing."
fi
check_signature "$app" code

notary_args=()
if [[ -n "$notarize" ]]; then
	key="$MACOS_NOTARY_KEY"
	if [[ "$key" != *"-----BEGIN PRIVATE KEY-----"* ]]; then
		key="$(python3 -c '
import base64, os, sys
sys.stdout.write(base64.b64decode("".join(os.environ["MACOS_NOTARY_KEY"].split()), validate=True).decode())
' 2>/dev/null || true)"
	fi
	if [[ "$key" != *"-----BEGIN PRIVATE KEY-----"* ]]; then
		fail 'MACOS_NOTARY_KEY is not an App Store Connect API key: store the .p8 file as it is, or in base64.'
	fi
	printf '%s\n' "$key" >"$work/notary.p8"
	unset key
	notary_args=(--key "$work/notary.p8" --key-id "$MACOS_NOTARY_KEY_ID" --issuer "$MACOS_NOTARY_ISSUER")
fi

# Submits a file to Apple's notary service and waits for its answer. A
# rejection prints Apple's log, which names each problem.
notarize_file() {
	local file="$1" answer status id
	answer="$(xcrun notarytool submit "$file" "${notary_args[@]}" --wait --timeout 1h \
		--output-format json 2>"$work/notary.log" || true)"
	status="$(python3 -c 'import json, sys; print(json.loads(sys.argv[1] or "{}").get("status", ""))' "$answer" 2>/dev/null || true)"
	id="$(python3 -c 'import json, sys; print(json.loads(sys.argv[1] or "{}").get("id", ""))' "$answer" 2>/dev/null || true)"
	if [[ "$status" != Accepted ]]; then
		cat "$work/notary.log" >&2
		if [[ -n "$id" ]]; then
			xcrun notarytool log "$id" "${notary_args[@]}" >&2 || true
		fi
		fail "Apple did not notarize $(basename "$file") (status: ${status:-no answer}). Check the notary key secrets and the log above."
	fi
	echo "Notarized $(basename "$file") ($id)"
}

# Notarization is accepted only from Developer ID with these checks: spctl
# is the Gatekeeper a person's Mac runs.
gatekeeper() {
	local verdict
	verdict="$(spctl -a -vv "$@" 2>&1 || true)"
	if ! grep -q ': accepted$' <<<"$verdict" || ! grep -q '^source=Notarized Developer ID$' <<<"$verdict"; then
		echo "$verdict" >&2
		fail "Gatekeeper does not accept ${*: -1} as notarized."
	fi
}

if [[ -n "$notarize" ]]; then
	ditto -c -k --keepParent "$app" "$work/tern.app.zip"
	notarize_file "$work/tern.app.zip"
	xcrun stapler staple -q "$app"
	xcrun stapler validate -q "$app"
	gatekeeper -t exec "$app"
else
	echo "Not notarizing: the platform table stops notarization on $notarize_until."
fi

# The image is packed from the signed app and checked as a person mounts it.
mkdir -p -- "$out"
dmg="$out/tern-macos-arm64.dmg"
"$root/scripts/bundle-macos-dmg.sh" "$app" "$version" "$dmg"
codesign --force --timestamp --sign "$identity" --keychain "$keychain" "$dmg"
check_signature "$dmg" image
if [[ -n "$notarize" ]]; then
	notarize_file "$dmg"
	xcrun stapler staple -q "$dmg"
	xcrun stapler validate -q "$dmg"
	gatekeeper -t open --context context:primary-signature "$dmg"
fi
shasum -a 256 "$dmg"

# The archive is packed from the signed, stapled app, so an app the updater
# or the installer unpacks carries the same signature and ticket.
"$root/scripts/bundle-macos-zip.sh" "$app" "$version" "$out"
install -m 755 -- "$root/scripts/install-macos.sh" "$out/install-macos.sh"
