#!/usr/bin/env bash
# Sets the workspace version to 1.<YYYYMMDD>.<n> using today's date in Korea
# (KST), the time zone releases are dated and planned in (CLAUDE.md).
# n starts at 0 each day and counts up for later releases on the same day.
# It runs on macOS and Linux alike: the Release: Cut workflow runs it on Linux
# (docs/release.md, "Cutting a release").
set -euo pipefail

major=1
root="$(cd "$(dirname "$0")/.." && pwd)"
source "$root/scripts/cargo-path.sh"
today="$(TZ=Asia/Seoul date +%Y%m%d)"
manifest="$root/Cargo.toml"
current="$(sed -n 's/^version = "\(.*\)"$/\1/p' "$manifest" | head -n 1)"
IFS=. read -r current_major day n <<< "$current"

if [[ "$current_major" == "$major" && "$day" == "$today" ]]; then
	next="$major.$today.$((n + 1))"
else
	next="$major.$today.0"
fi

# BSD and GNU sed spell an in-place edit differently, so the edit goes through
# a file beside the manifest, which is then copied back over it so the
# manifest keeps its own permissions.
edited="$(mktemp "$manifest.XXXXXX")"
trap 'rm -f "$edited"' EXIT
sed "s/^version = \"$current\"$/version = \"$next\"/" "$manifest" > "$edited"
cat "$edited" > "$manifest"
cargo update --workspace --offline --manifest-path "$manifest" --quiet
echo "$next"
