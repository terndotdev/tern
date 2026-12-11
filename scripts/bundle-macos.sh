#!/usr/bin/env bash
# Builds tern.app in the release folder of cargo's target directory, which
# follows CARGO_TARGET_DIR or a local .cargo/config.toml. tern-server ships
# beside tern in Contents/MacOS, where tern starts it in front of the server
# on this Mac (docs/server.md), and the Claude adapter it runs in own mode in
# Contents/Resources/bridge: scripts/bundle-bridge.sh packs it with the Claude
# Agent SDK, the SDK's license and a NOTICE, and needs Node with npm
# (TERN_NODE, default: node on PATH).
# Pass --install to copy it to /Applications. A locally built app carries no
# quarantine attribute, so it runs without Developer ID signing or notarization.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
source "$root/scripts/cargo-path.sh"
version="$(sed -n 's/^version = "\(.*\)"$/\1/p' "$root/Cargo.toml" | head -n 1)"
target="$(cargo metadata --format-version 1 --no-deps --manifest-path "$root/Cargo.toml" |
	python3 -c 'import json, sys; print(json.load(sys.stdin)["target_directory"])')"
app="$target/release/tern.app"

cargo build --release --locked -p tern -p tern-server --manifest-path "$root/Cargo.toml"

rm -rf "$app"
mkdir -p "$app/Contents/MacOS"
cp "$target/release/tern" "$app/Contents/MacOS/tern"
cp "$target/release/tern-server" "$app/Contents/MacOS/tern-server"
"$root/scripts/bundle-bridge.sh" "$app/Contents/Resources/bridge"
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleExecutable</key>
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
identity="${TERN_SIGN_IDENTITY:-}"
if [[ -z "$identity" ]]; then
	identity="$(security find-identity -v -p codesigning 2>/dev/null |
		sed -n 's/^ *[0-9]*) \([0-9A-F]\{40\}\) "Apple Development: .*"$/\1/p' | head -n 1)"
fi
# Nested code is signed before the bundle that seals it.
codesign --force --sign "${identity:--}" "$app/Contents/MacOS/tern-server"
codesign --force --sign "${identity:--}" "$app"

if [[ "${1:-}" == "--install" ]]; then
	rm -rf /Applications/tern.app
	cp -R "$app" /Applications/
	echo "installed /Applications/tern.app"
else
	echo "$app"
fi
