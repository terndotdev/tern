#!/usr/bin/env bash
# Builds tern.app in the release folder of cargo's target directory, which
# follows CARGO_TARGET_DIR or a local .cargo/config.toml. tern-server ships
# beside tern in Contents/MacOS, where tern starts it in front of the server
# on this Mac (docs/server.md), and the Claude adapter it runs in own mode in
# Contents/Resources/bridge: scripts/bundle-bridge.sh packs it with tern's
# license and a NOTICE, without the Claude Agent SDK, which tern-server
# installs when the person asks, and needs Node with npm (TERN_NODE, default:
# node on PATH). Beside them is tern-tailnet, which joins a tailnet
# (docs/remote-access.md, "The helper") and needs the version of Go
# tailnet/go.mod names. The app icon is compiled from
# assets/icons by Xcode's actool, which needs Xcode 26 or later: light and dark
# appearances, tinted and clear styles from the same mark, and a
# light tern.icns for older macOS.
# Pass --install to copy it to /Applications. A locally built app carries no
# quarantine attribute, so it runs without Developer ID signing or notarization.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
source "$root/scripts/cargo-path.sh"
version="$(sed -n 's/^version = "\(.*\)"$/\1/p' "$root/Cargo.toml" | head -n 1)"
target="$(cargo metadata --format-version 1 --no-deps --manifest-path "$root/Cargo.toml" |
	python3 -c 'import json, sys; print(json.load(sys.stdin)["target_directory"])')"
app="$target/release/tern.app"

# A crash report names the commit (docs/crash-reports.md). Outside a checkout it
# leaves it out.
TERN_COMMIT="$(git -C "$root" rev-parse HEAD 2>/dev/null || true)"
export TERN_COMMIT
cargo build --release --locked -p tern -p tern-server --manifest-path "$root/Cargo.toml"

rm -rf "$app"
mkdir -p "$app/Contents/MacOS"
cp "$target/release/tern" "$app/Contents/MacOS/tern"
cp "$target/release/tern-server" "$app/Contents/MacOS/tern-server"
"$root/scripts/bundle-bridge.sh" "$app/Contents/Resources/bridge"
"$root/scripts/bundle-web.sh" "$app/Contents/Resources/web"
cp "$root/LICENSE" "$app/Contents/Resources/"
mkdir -p "$app/Contents/Resources/licenses"
"$root/scripts/bundle-tailnet.sh" "$app/Contents/MacOS" "$app/Contents/Resources/licenses/TAILNET"
cp "$root/licenses/T3-CODE" "$app/Contents/Resources/licenses/T3-CODE"
cp "$root/licenses/LUCIDE" "$app/Contents/Resources/licenses/LUCIDE"
cp "$root/licenses/OCTICONS" "$app/Contents/Resources/licenses/OCTICONS"
cp "$root/licenses/AWS-LC" "$app/Contents/Resources/licenses/AWS-LC"
cp "$root/crates/explorer-view/assets/file-icons/LICENSE.md" "$app/Contents/Resources/licenses/PIERRE"
cp "$app/Contents/Resources/web/dist/THIRD-PARTY-LICENSES.txt" "$app/Contents/Resources/licenses/WEB-CLIENT"
icons="$(mktemp -d)"
trap 'rm -rf "$icons"' EXIT
python3 "$root/scripts/generate-native-icons.py" --icon-composer "$icons"
if ! xcrun actool "$icons/tern.icon" --compile "$app/Contents/Resources" --app-icon tern \
	--platform macosx --minimum-deployment-target 11.0 \
	--output-partial-info-plist "$icons/icon.plist" --output-format human-readable-text >"$icons/actool.log" 2>&1 ||
	[[ ! -s "$app/Contents/Resources/Assets.car" || ! -s "$app/Contents/Resources/tern.icns" ]]; then
	cat "$icons/actool.log" >&2
	echo 'Could not compile the app icon. Install Xcode 26 or later and select it with xcode-select.' >&2
	exit 1
fi
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleExecutable</key>
	<string>tern</string>
	<key>CFBundleIconFile</key>
	<string>tern</string>
	<key>CFBundleIconName</key>
	<string>tern</string>
	<key>CFBundleIdentifier</key>
	<string>io.github.opficdev.tern</string>
	<key>CFBundleName</key>
	<string>tern</string>
	<key>CFBundlePackageType</key>
	<string>APPL</string>
	<key>CFBundleShortVersionString</key>
	<string>${version}</string>
	<key>CFBundleVersion</key>
	<string>${version}</string>
	<key>NSCameraUsageDescription</key>
	<string>Let a site you approve in a browser tab use the camera.</string>
	<key>NSMicrophoneUsageDescription</key>
	<string>Let a site you approve in a browser tab use the microphone.</string>
	<key>NSLocationUsageDescription</key>
	<string>Let a site you approve in a browser tab use your location.</string>
	<key>NSHighResolutionCapable</key>
	<true/>
</dict>
</plist>
PLIST
# Sign with a certificate when there is one. The Keychain remembers "Always
# Allow" by the app's signature: with a certificate it stays the same across
# builds, while an ad-hoc signature changes with every build and the Keychain
# asks again. TERN_SIGN_IDENTITY picks the certificate (its name or SHA-1);
# otherwise the first Apple Development certificate is used, and without one
# the bundle gets an ad-hoc signature, which Apple Silicon needs to run it.
# Every build is signed with the hardened runtime, which notarization needs,
# so what runs here and in the release tests is what the release signs again
# with the Developer ID certificate (scripts/sign-macos-release.sh).
identity="${TERN_SIGN_IDENTITY:-}"
if [[ -z "$identity" ]]; then
	identity="$(security find-identity -v -p codesigning 2>/dev/null |
		sed -n 's/^ *[0-9]*) \([0-9A-F]\{40\}\) "Apple Development: .*"$/\1/p' | head -n 1)"
fi
# Nested code is signed before the bundle that seals it.
for program in tern-server tern-tailnet; do
	codesign --force --options runtime --sign "${identity:--}" "$app/Contents/MacOS/$program"
done
codesign --force --options runtime --entitlements "$root/scripts/tern.entitlements" --sign "${identity:--}" "$app"

if [[ "${1:-}" == "--install" ]]; then
	rm -rf /Applications/tern.app
	cp -R "$app" /Applications/
	echo "installed /Applications/tern.app"
else
	echo "$app"
fi
