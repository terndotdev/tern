#!/usr/bin/env bash
# Builds the Go helper that joins a tailnet (tailnet/) as tern ships it, into
# <folder>/tern-tailnet, or tern-tailnet.exe for Windows. It is for the system
# this runs on, or the one GOOS and GOARCH name. On Windows it runs in Git Bash.
#
# usage: scripts/bundle-tailnet.sh <folder>
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
out="${1:?usage: scripts/bundle-tailnet.sh <folder>}"
source "$root/scripts/tailnet-env.sh"

mkdir -p "$out"
out="$(cd "$out" && pwd)"
program="$out/tern-tailnet"
if [[ "$(go env GOOS)" == windows ]]; then
	program+=.exe
fi
cd "$root/tailnet"
# No path of this computer is in it, and the same commit gives the same bytes.
go build -trimpath -buildvcs=false -tags "$tailnet_tags" -ldflags "-s -w" -o "$program" .
echo "$program"
