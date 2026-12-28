#!/usr/bin/env bash
# Installs the system libraries the Linux desktop client links against, for CI's
# Linux runners: `start` installs them in the background, so the install
# overlaps the cache restore that follows it, and `wait` waits for it and
# fails as the install failed. Add new desktop library dependencies to the list.
# `start run` installs what a runner without a display and a GPU needs to open
# the app as well.
#
# The install takes under a minute, but now and then a mirror takes 6 to 20
# minutes for the same files. So a download is stopped after a limit and tried
# again from the next mirror, keeping the files it has. `wait` fails with the
# install's log when every try failed, when the install stopped without saying
# how it ended, or when it is not done after `limit` seconds.
#
# usage: scripts/ci-gpui-packages.sh start [run]
#        scripts/ci-gpui-packages.sh wait
set -euo pipefail

packages=(pkg-config libfontconfig-dev libfreetype-dev libwayland-dev libxkbcommon-dev
	libxkbcommon-x11-dev libx11-xcb-dev libxcb1-dev libvulkan-dev libgtk-4-dev libwebkitgtk-6.0-dev)
# A virtual display, a window manager and a bus, and a Vulkan device in software
# with the tool that names it, as scripts/check-linux-packages.sh installs them.
if [[ "${2:-}" == run ]]; then
	packages+=(xvfb xauth openbox dbus fonts-dejavu-core mesa-vulkan-drivers vulkan-tools)
fi
state="${RUNNER_TEMP:-/tmp}/gpui-packages"
# GitHub's images list the mirrors apt uses here, the preferred one first.
mirrors=/etc/apt/apt-mirrors.txt
tries=3
limit=660

# Runs apt-get as root for at most $1 seconds. `timeout` runs as root too: it
# could not stop root's apt-get otherwise.
apt_within() {
	sudo timeout --kill-after=10 "$1" apt-get "${@:2}"
}

download() {
	apt_within 60 update -q &&
		apt_within 120 install -y -q --no-install-recommends --download-only "${packages[@]}"
}

install() {
	# man-db rebuilds its index after each install, which nothing here reads.
	sudo rm -f /var/lib/man-db/auto-update
	local try
	for ((try = 1; ; try++)); do
		if download; then break; fi
		echo "Download $try of $tries failed or took too long"
		if ((try == tries)); then return 1; fi
		# The other tries go to the next mirror.
		if ((try == 1)) && [[ -f "$mirrors" && "$(wc -l < "$mirrors")" -gt 1 ]]; then
			sudo sed -i 1d "$mirrors"
		fi
	done
	sudo apt-get install -y -q --no-install-recommends --no-download "${packages[@]}"
}

fail() {
	echo "$1 Its log:"
	cat "$state.log"
	exit 1
}

case "${1:-}" in
start)
	nohup "$0" install "${2:-}" > "$state.log" 2>&1 &
	echo "$!" > "$state.pid"
	;;
install)
	# What `start` runs in the background.
	status=0
	(install) || status=$?
	echo "$status" > "$state.status"
	;;
wait)
	pid="$(cat "$state.pid")"
	until [[ -s "$state.status" ]]; do
		# It writes how it ended before it exits, so look again once it is gone.
		if ! kill -0 "$pid" 2> /dev/null && [[ ! -s "$state.status" ]]; then
			fail "The package install stopped without saying how it ended."
		fi
		((SECONDS < limit)) || fail "The package install was not done after $limit seconds."
		sleep 1
	done
	[[ "$(cat "$state.status")" == 0 ]] || fail "The package install failed."
	# How much it downloaded and how fast, and the tries that failed.
	grep -E '^(Fetched|Download) ' "$state.log" || true
	;;
*)
	echo "usage: $0 start [run] | wait" >&2
	exit 2
	;;
esac
