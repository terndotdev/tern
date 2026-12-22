#!/usr/bin/env bash
# Runs in a clean package-test container as an unprivileged user, under Xvfb
# and a private D-Bus session. Only the fake Claude fixture is needed, and the
# pinned Claude Agent SDK's package folder in TERN_SMOKE_CLAUDE_SDK, which the
# package does not ship: it goes where tern-server installs it, so the adapter
# probes the fake Claude through it.
#
# A home with tern's folder from before the XDG ones must keep using it, and one
# without must use the XDG folders.
#
# usage: smoke-linux-installed.sh <fake Claude> [<home> [<installer> <version tag>]]
set -euo pipefail

if ((EUID == 0)); then
	echo 'Run the installed app smoke test as an unprivileged user.' >&2
	exit 1
fi
fixture="$(realpath "${1:?pass the fake Claude fixture}")"
scratch="$(mktemp -d)"
app=
wm=
cleanup() {
	if [[ -n "$app" ]]; then kill "$app" 2>/dev/null || true; fi
	if [[ -n "$wm" ]]; then kill "$wm" 2>/dev/null || true; fi
	rm -rf "$scratch"
}
trap cleanup EXIT

if (exec 3<>/dev/tcp/127.0.0.1/3773) 2>/dev/null; then
	echo 'Unexpected listener on the default local server port.' >&2
	exit 1
fi

app_id=io.github.terndotdev.tern
lib=/usr/lib/tern-desktop
desktop="/usr/share/applications/$app_id.desktop"
desktop-file-validate "$desktop"
grep -Fx 'Exec=tern-desktop' "$desktop"
grep -Fx "Icon=$app_id" "$desktop"
grep -Fx "StartupWMClass=$app_id" "$desktop"
test -s "/usr/share/icons/hicolor/scalable/apps/$app_id.svg"
# The single Linux icon is the dark artwork, a white tern on a dark background.
grep -Fq 'fill="#0b0b0c"' "/usr/share/icons/hicolor/scalable/apps/$app_id.svg"
test "$(readlink -f /usr/bin/tern-desktop)" = "$lib/tern"
for binary in "$lib/tern" "$lib/tern-server"; do
	links="$(ldd "$binary")"
	if [[ "$links" == *'not found'* ]]; then
		printf '%s\n' "$links" >&2
		exit 1
	fi
done

export HOME="${2:-$scratch/home}" XDG_CONFIG_HOME="$scratch/config" XDG_DATA_HOME="$scratch/data"
export XDG_STATE_HOME="$scratch/state" XDG_CACHE_HOME="$scratch/cache"
export XDG_RUNTIME_DIR="$scratch/runtime" TERN_KEYCHAIN=off
export PATH="$scratch/bin:/usr/bin:/bin"
mkdir -m 700 "$XDG_RUNTIME_DIR"
former="$HOME/Library/Application Support/tern"
if [[ -e "$former" ]]; then
	config="$former"
	data="$former"
else
	config="$XDG_CONFIG_HOME/tern"
	data="$XDG_DATA_HOME/tern"
fi
mkdir -p "$HOME" "$config" "$data" "$scratch/bin"
if [[ ! -e "$config/settings.json" ]]; then
	printf '%s\n' '{"localServerPort":3774,"localServersDismissed":["ws://127.0.0.1:3773"]}' > "$config/settings.json"
fi
sdk="${TERN_SMOKE_CLAUDE_SDK:?pass the Claude Agent SDK package folder in TERN_SMOKE_CLAUDE_SDK}"
sdk_version="$(/usr/bin/node -p 'require(process.argv[1]).version' "$sdk/package.json")"
installed_sdk="$data/server/tools/claude-agent-sdk/$sdk_version"
rm -rf "$installed_sdk"
mkdir -p "$(dirname "$installed_sdk")"
cp -R "$sdk" "$installed_sdk"
unset TERN_NODE TERN_BRIDGE TERN_SERVER TERN_TOKEN TERN_SMOKE_CLAUDE_SDK
cat > "$scratch/bin/claude" <<EOF
#!/bin/sh
case " \$* " in
	*" --output-format stream-json "*) touch "$scratch/sdk-probed" ;;
esac
exec /usr/bin/node "$fixture" "\$@"
EOF
chmod +x "$scratch/bin/claude"

cd "$scratch"
openbox > "$scratch/wm.log" 2>&1 &
wm=$!
tern-desktop > "$scratch/app.log" 2>&1 &
app=$!

wait_for() {
	local deadline=$((SECONDS + 90))
	until "$@"; do
		if ((SECONDS >= deadline)); then
			echo "Timed out waiting for $1." >&2
			tail -n 30 "$scratch/app.log" >&2
			return 1
		fi
		sleep 0.2
	done
}
window_ready() {
	window="$(xdotool search --all --limit 1 --onlyvisible --pid "$app" \
		--class '^io\.github\.terndotdev\.tern$')"
}
adapter_ready() {
	server="$(pgrep -P "$app" -x tern-server)" &&
		test "$(readlink -f "/proc/$server/exe")" = "$lib/tern-server" &&
		adapter="$(pgrep -P "$server" -f '^/usr/bin/node /usr/lib/tern-desktop/bridge/bin\.mjs ')" &&
		test -f "$scratch/sdk-probed"
}
all_closed() {
	test ! -e "/proc/$app" && test ! -e "/proc/$server" && test ! -e "/proc/$adapter"
}

wait_for window_ready
test "$(readlink -f "/proc/$app/exe")" = "$lib/tern"
wait_for adapter_ready
echo "smoke: installed launcher used the packaged server and adapter with $(/usr/bin/node --version)"
if [[ -n "${3:-}" ]]; then
	if "$3" "${4:?pass the package version tag}" 0000000000000000000000000000000000000000 > "$scratch/install.log" 2>&1; then
		echo 'The installer accepted an upgrade while tern was running.' >&2
		exit 1
	fi
	grep -F 'Close tern and let its server exit' "$scratch/install.log"
	kill -0 "$app" "$server" "$adapter"
fi
# Openbox handles Alt+F4 by asking this window to close.
xdotool windowactivate --sync "$window"
xdotool key alt+F4
wait_for all_closed
wait "$app"
app=
test -s "$data/server/userdata/statev2.sqlite"
test -f "$data/tern-server.log"
if [[ "$data" != "$former" ]]; then
	test ! -e "$former"
fi
echo "smoke: the launcher, server and adapter all exited, with their files in $data"
