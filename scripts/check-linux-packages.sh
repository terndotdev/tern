#!/usr/bin/env bash
# Build the Arch package and install each package in a disposable container.
# Run on an amd64 machine with Docker, the modern Node used by smoke-server.mjs
# and the version of Go tailnet/go.mod names.
# A failure of the installed app scenario leaves the app's and the server's logs
# in <bundle-linux output>/logs, in a folder for each system.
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
install -Dm755 "$root/scripts/install-linux.sh" "$scratch/scripts/install-linux.sh"
install -Dm755 "$root/scripts/check-linux-installation.sh" "$scratch/scripts/check-linux-installation.sh"
install -Dm644 "$root/scripts/smoke-server.mjs" "$scratch/scripts/smoke-server.mjs"
install -Dm644 "$root/scripts/smoke-installed-app.mjs" "$scratch/scripts/smoke-installed-app.mjs"
install -Dm644 -t "$scratch/scripts/installed-app" "$root"/scripts/installed-app/*.mjs
install -Dm644 "$root/bridge/test/fixtures/fake-claude.mjs" "$scratch/bridge/test/fixtures/fake-claude.mjs"
# The tests that run tern-tailnet, as a program, since no container has Go.
(
	source "$root/scripts/tailnet-env.sh"
	cd "$root/tailnet"
	go test -c -trimpath -tags "$tailnet_tags" -o "$scratch/tailnet-tests" ./e2e
)
# The packages ship no Claude Agent SDK; the container is offline, so the
# smoke checks get the pinned one here and put it where tern-server installs it.
"$root/scripts/stage-claude-sdk.sh" "$scratch/claude-agent-sdk"
chmod -R a+rX "$scratch/claude-agent-sdk"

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
		runuser -u package-build -- makepkg --nodeps --noconfirm
		# Synthetic predecessor with the same payload and a lower package revision.
		install -d -o "$PACKAGE_UID" -g "$PACKAGE_GID" /out/prior
		sed "s/^pkgrel=1$/pkgrel=0.1/" PKGBUILD > /out/prior/PKGBUILD
		chmod 644 /out/prior/PKGBUILD
		ln -s ../payload.tar /out/prior/payload.tar
		cd /out/prior
		exec runuser -u package-build -- makepkg --nodeps --noconfirm
	'

check_package() {
	local image="$1" package="$2" previous="$3" version="$4"
	local logs="$out/logs/${image//:/-}"
	mkdir -p "$logs"
	chmod 777 "$logs" # The container's user is not this one.
	container="$(docker create --init --network bridge \
		--mount "type=bind,src=$package,dst=/package/${package##*/},readonly" \
		--mount "type=bind,src=$previous,dst=/package/${previous##*/},readonly" \
		--mount "type=bind,src=$scratch,dst=/check,readonly" \
		--mount "type=bind,src=$logs,dst=/logs" "$image" sleep infinity)"
	docker start "$container" >/dev/null
	docker exec "$container" bash -euc '
		case "$1" in
			*.deb)
				export DEBIAN_FRONTEND=noninteractive
				apt-get update -q
				apt-get install -yq --no-install-recommends "$1"
				apt-get install -yq --no-install-recommends curl dbus desktop-file-utils fonts-dejavu-core \
					gnupg mesa-vulkan-drivers openbox procps sudo xauth xdotool xvfb
				;;
			*.pkg.tar.zst)
				pacman -Syu --noconfirm
				pacman -U --noconfirm "$1"
				pacman -S --needed --noconfirm curl dbus desktop-file-utils gnupg openbox procps-ng \
					sudo ttf-dejavu vulkan-swrast xdotool xorg-server-xvfb xorg-xauth
				;;
		esac
		useradd -m -d /tmp/package-test -s /bin/bash package-test
	' setup "/package/${previous##*/}"
	# The installed tern-tailnet, by a user without rights. Its tests stay inside the container,
	# but without any network Tailscale's code would wait for one.
	docker exec --workdir /tmp/package-test "$container" runuser -u package-test -- \
		env -i HOME=/tmp/package-test PATH=/usr/bin:/bin \
		TERN_TAILNET=/usr/lib/tern-desktop/tern-tailnet /check/tailnet-tests -test.timeout 5m
	docker network disconnect bridge "$container"
	docker exec "$container" /check/scripts/check-linux-installation.sh "/package/${package##*/}" \
		"$version" "/package/${previous##*/}"
	docker rm -f "$container" >/dev/null
	container=
}

deb=("$out"/deb/*.deb)
arch=("$out"/arch/*.pkg.tar.zst)
prior_arch=("$out"/arch/prior/*.pkg.tar.zst)
if [[ "${#deb[@]}" != 1 || "${#arch[@]}" != 1 || "${#prior_arch[@]}" != 1 ||
	! -f "${deb[0]}" || ! -f "${arch[0]}" || ! -f "${prior_arch[0]}" ]]; then
	echo 'Expected one .deb, one .pkg.tar.zst and one synthetic predecessor.' >&2
	exit 1
fi
version="$(dpkg-deb -f "${deb[0]}" Version)"
prior_deb="$scratch/tern-desktop_${version}~profile-test_amd64.deb"
dpkg-deb --raw-extract "${deb[0]}" "$scratch/prior"
sed -i '/^Version: /s/$/~profile-test/' "$scratch/prior/DEBIAN/control"
dpkg-deb --root-owner-group -Zzstd --build "$scratch/prior" "$prior_deb"
rm -rf "$scratch/prior"
check_package ubuntu:24.04 "${deb[0]}" "$prior_deb" "$version"
check_package ubuntu:26.04 "${deb[0]}" "$prior_deb" "$version"
check_package archlinux:base "${arch[0]}" "${prior_arch[0]}" "$version"
