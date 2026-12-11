#!/usr/bin/env bash
# Sets the workspace version to 1.<YYYYMMDD>.<n> using today's date in Korea
# (KST), the time zone releases are dated and planned in (CLAUDE.md).
# n starts at 0 each day and counts up for later releases on the same day.
set -euo pipefail

major=1
root="$(cd "$(dirname "$0")/.." && pwd)"
source "$root/scripts/cargo-path.sh"
today="$(TZ=Asia/Seoul date +%Y%m%d)"
current="$(sed -n 's/^version = "\(.*\)"$/\1/p' "$root/Cargo.toml" | head -n 1)"
IFS=. read -r current_major day n <<< "$current"

if [[ "$current_major" == "$major" && "$day" == "$today" ]]; then
	next="$major.$today.$((n + 1))"
else
	next="$major.$today.0"
fi

sed -i '' "s/^version = \"$current\"$/version = \"$next\"/" "$root/Cargo.toml"
cargo update --workspace --offline --manifest-path "$root/Cargo.toml" --quiet
echo "$next"
