#!/usr/bin/env bash
# Installs the system libraries the Linux desktop client links against, for CI's
# Linux runners: `start` installs them in the background, so the install
# overlaps the cache restore that follows it, and `wait` waits for it and
# fails as the install failed. Add new desktop library dependencies to the list.
#
# usage: scripts/ci-gpui-packages.sh start|wait
set -euo pipefail

packages=(pkg-config libfontconfig-dev libfreetype-dev libwayland-dev libxkbcommon-dev
	libxkbcommon-x11-dev libx11-xcb-dev libxcb1-dev libvulkan-dev libgtk-3-dev libwebkit2gtk-4.1-dev)
state="${RUNNER_TEMP:-/tmp}/gpui-packages"

case "${1:-}" in
start)
	# man-db rebuilds its index after each install, which nothing here reads.
	sudo rm -f /var/lib/man-db/auto-update
	nohup bash -c '
		status=0
		{ sudo apt-get update -q && sudo apt-get install -y -q --no-install-recommends "${@:2}"; } \
			> "$1.log" 2>&1 || status=$?
		echo "$status" > "$1.status"
	' _ "$state" "${packages[@]}" > /dev/null 2>&1 &
	;;
wait)
	until [[ -f "$state.status" ]]; do sleep 1; done
	status="$(cat "$state.status")"
	if [[ "$status" -ne 0 ]]; then
		cat "$state.log"
		exit "$status"
	fi
	tail -n 1 "$state.log"
	;;
*)
	echo "usage: $0 start|wait" >&2
	exit 2
	;;
esac
