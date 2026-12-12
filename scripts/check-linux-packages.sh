#!/usr/bin/env bash
# Build the Arch package and install each package in a disposable container.
# Run on an amd64 machine with Docker and the modern Node used by smoke-server.mjs.
# usage: scripts/check-linux-packages.sh <bundle-linux output>
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
out="$(realpath "${1:?pass the bundle-linux output directory}")"
node="$(realpath "$(command -v node)")"
scratch="$(mktemp -d)"
container=
cleanup() {
	if [[ -n "$container" ]]; then docker rm -f "$container" >/dev/null || true; fi
	rm -rf "$scratch"
}
trap cleanup EXIT
chmod 755 "$scratch"
install -Dm755 "$node" "$scratch/node"
install -Dm755 "$root/scripts/smoke-linux-installed.sh" "$scratch/scripts/smoke-linux-installed.sh"
install -Dm644 "$root/scripts/smoke-server.mjs" "$scratch/scripts/smoke-server.mjs"
install -Dm644 "$root/bridge/test/fixtures/fake-claude.mjs" "$scratch/bridge/test/fixtures/fake-claude.mjs"

# makepkg needs fakeroot and refuses to run as root. --nodeps is appropriate
# for repackaging binaries here. A fresh Arch container resolves the Depends.
docker run --rm --init \
	--mount "type=bind,src=$out/arch,dst=/out" \
	--env "PACKAGE_UID=$(id -u)" --env "PACKAGE_GID=$(id -g)" archlinux:base \
	bash -euc '
		pacman -Syu --needed --noconfirm base-devel
		groupadd -o -g "$PACKAGE_GID" package-build
		useradd -o -u "$PACKAGE_UID" -g package-build -d /tmp/builder package-build
		install -d -m 755 -o "$PACKAGE_UID" -g "$PACKAGE_GID" /tmp/builder
		cd /out
		exec runuser -u package-build -- makepkg --nodeps --noconfirm
	'

check_package() {
	local image="$1" package="$2"
	container="$(docker create --init --network bridge \
		--mount "type=bind,src=$package,dst=/package/${package##*/},readonly" \
		--mount "type=bind,src=$scratch,dst=/check,readonly" "$image" sleep infinity)"
	docker start "$container" >/dev/null
	docker exec "$container" bash -euc '
		case "$1" in
			*.deb)
				export DEBIAN_FRONTEND=noninteractive
				apt-get update -q
				apt-get install -yq --no-install-recommends "$1"
				dpkg-query -S /usr/bin/tern-desktop
				apt-get install -yq --no-install-recommends dbus desktop-file-utils fonts-dejavu-core \
					mesa-vulkan-drivers openbox procps wmctrl xauth xdotool xvfb
				;;
			*.pkg.tar.zst)
				pacman -Syu --noconfirm
				pacman -U --noconfirm "$1"
				pacman -Qo /usr/bin/tern-desktop
				pacman -S --needed --noconfirm dbus desktop-file-utils openbox procps-ng \
					ttf-dejavu vulkan-swrast wmctrl xdotool xorg-server-xvfb xorg-xauth
				;;
		esac
		useradd -m -d /tmp/package-test -s /bin/bash package-test
	' setup "/package/${package##*/}"
	docker network disconnect bridge "$container"
	docker exec --user package-test "$container" env -i HOME=/tmp/package-test PATH=/usr/bin:/bin \
		bash -euc '
			cd "$HOME"
			TERN_NODE=/usr/bin/node /check/node /check/scripts/smoke-server.mjs \
				/usr/lib/tern-desktop/tern-server - "$HOME/server-smoke"
			timeout 210s xvfb-run -a -s "-screen 0 1600x1000x24" dbus-run-session -- \
				/check/scripts/smoke-linux-installed.sh /check/bridge/test/fixtures/fake-claude.mjs
		'
	docker rm -f "$container" >/dev/null
	container=
}

deb=("$out"/deb/*.deb)
arch=("$out"/arch/*.pkg.tar.zst)
if [[ "${#deb[@]}" != 1 || "${#arch[@]}" != 1 || ! -f "${deb[0]}" || ! -f "${arch[0]}" ]]; then
	echo 'Expected one .deb and one .pkg.tar.zst.' >&2
	exit 1
fi
check_package ubuntu:24.04 "${deb[0]}"
check_package ubuntu:26.04 "${deb[0]}"
check_package archlinux:base "${arch[0]}"
