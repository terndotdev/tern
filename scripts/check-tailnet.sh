#!/usr/bin/env bash
# Checks the Go helper that joins a tailnet (tailnet/):
# - its modules are the ones go.sum names, and the code is formatted and passes
#   go vet on macOS, Linux and Windows;
# - it builds for all three, and in each of those programs Tailscale's code asks
#   the helper before it opens a port;
# - its unit tests pass, and then the ones that run it against the control
#   server and relay of Tailscale's own tests. They use no Tailscale account and
#   stay on this computer.
#
# TERN_GO names Go (default: go on PATH). On Windows it runs in Git Bash.
#
# usage: scripts/check-tailnet.sh [--without-running]
#   --without-running  leaves out the tests that start the helper
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
case "${1:-}" in
	"") packages=(./...) ;;
	--without-running) packages=(. ./internal/...) ;;
	*)
		echo "usage: scripts/check-tailnet.sh [--without-running]" >&2
		exit 2
		;;
esac
source "$root/scripts/tailnet-env.sh"
cd "$root/tailnet"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

go mod verify
go mod tidy -diff
unformatted="$(gofmt -l .)"
if [[ -n "$unformatted" ]]; then
	printf 'Run gofmt -w on:\n%s\n' "$unformatted" >&2
	exit 1
fi

for system in darwin/arm64 linux/amd64 windows/amd64; do
	export GOOS="${system%/*}" GOARCH="${system#*/}"
	go vet -tags "$tailnet_tags" ./...
	program="$("$root/scripts/bundle-tailnet.sh" "$work/$GOOS")"
	# The helper keeps Tailscale from opening a port through a private variable of its
	# (tailnet/internal/quiet). Here both have to use the one variable, which shows only in a
	# program that kept its names. Go names variables in amd64's code alone, and none of this
	# depends on the processor. RefusePorts is a part of main there.
	GOARCH=amd64 go build -trimpath -buildvcs=false -tags "$tailnet_tags" -o "$work/named" .
	for user in 'ipnlocal\.\(\*peerAPIServer\)\.listen$' '^main\.main$'; do
		go tool objdump -s "$user" "$work/named" >"$work/code"
		if ! grep -q 'tailscale\.com/ipn/ipnlocal\.initListenConfig(SB)' "$work/code"; then
			echo "For $system, no code in $user uses Tailscale's initListenConfig. The helper would open a port: see tailnet/internal/quiet." >&2
			exit 1
		fi
	done
	echo "$system: $(wc -c <"$program") bytes, and Tailscale asks the helper before it opens a port"
done
unset GOOS GOARCH

go test -tags "$tailnet_tags" -count=1 "${packages[@]}"
