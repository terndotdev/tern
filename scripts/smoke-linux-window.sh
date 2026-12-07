#!/usr/bin/env bash
# Run inside a disposable X display, e.g. dbus-run-session -- xvfb-run -a ...
set -euo pipefail
client=$(realpath "${1:?pass the built tern executable}")
scratch=$(mktemp -d)
pid=''
cleanup() {
    if [[ -n $pid ]]; then kill "$pid" 2>/dev/null || true; wait "$pid" 2>/dev/null || true; fi
    rm -rf -- "$scratch"
}
trap cleanup EXIT
export HOME="$scratch" T3CODE_HOME="$scratch/t3" TERN_KEYCHAIN=off
unset WAYLAND_DISPLAY XDG_CONFIG_HOME XDG_STATE_HOME XDG_DATA_HOME TERN_SERVER TERN_TOKEN
mkdir -p "$HOME/.config/tern"
echo '{"localServersDismissed":["ws://127.0.0.1:3773"]}' > "$HOME/.config/tern/settings.json"
"$client" >"$scratch/client.log" 2>&1 &
pid=$!
for ((i=0; i<150; i++)); do
    if xdotool search --onlyvisible --pid "$pid" >/dev/null; then exit 0; fi
    kill -0 "$pid" 2>/dev/null || break
    sleep 0.2
done
cat "$scratch/client.log" >&2
echo 'The client did not map a visible window.' >&2
exit 1
