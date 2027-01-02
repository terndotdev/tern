#!/usr/bin/env bash
# Builds the Go helper that joins a tailnet (tailnet/) as tern ships it, into
# <folder>/tern-tailnet, or tern-tailnet.exe for Windows. It is for the system
# this runs on, or the one GOOS and GOARCH name. With a second argument it writes
# the licenses of what is in it there, which every package holds
# (scripts/go-licenses.py, which needs Python). On Windows it runs in Git Bash.
#
# usage: scripts/bundle-tailnet.sh <folder> [<file for the licenses>]
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
out="${1:?usage: scripts/bundle-tailnet.sh <folder> [<file for the licenses>]}"
licenses="${2:-}"
source "$root/scripts/tailnet-env.sh"

mkdir -p "$out"
out="$(cd "$out" && pwd)"
program="$out/tern-tailnet"
if [[ "$(go env GOOS)" == windows ]]; then
	program+=.exe
fi
if [[ -n "$licenses" ]]; then
	# On Windows python3 may only open the Store.
	python=python3
	if [[ "$(go env GOHOSTOS)" == windows ]]; then
		python=python
	fi
	TAGS="$tailnet_tags" "$python" "$root/scripts/go-licenses.py" "$licenses"
fi
cd "$root/tailnet"
# No path of this computer is in it, and the same commit gives the same bytes.
go build -trimpath -buildvcs=false -tags "$tailnet_tags" -ldflags "-s -w" -o "$program" .
echo "$program"
