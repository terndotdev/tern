#!/usr/bin/env bash
# Stores a pull request's screenshots in the repository under
# refs/screenshots/pr-<number> and prints an address for each, to link in the
# body (docs/git.md, "Screenshots").
#
# The ref is outside refs/heads on purpose: it shows in no branch list and no
# clone fetches it, so the images can stay after the merge. Each run commits on
# top of what the ref holds, so addresses printed earlier keep loading.
#
# usage: scripts/pr-images.sh <pull request number> <image>...
set -euo pipefail

usage() {
	echo "usage: $0 <pull request number> <image>..." >&2
	exit 2
}

fail() {
	echo "$0: $1" >&2
	exit 1
}

[[ $# -ge 2 && "$1" =~ ^[1-9][0-9]*$ ]] || usage
number="$1"
shift

# Check every image before anything is written.
names=" "
for image in "$@"; do
	[[ -f "$image" ]] || fail "no such file: $image"
	name="$(basename "$image")"
	[[ "$name" =~ ^[A-Za-z0-9][A-Za-z0-9._-]*\.(png|jpg|gif)$ ]] ||
		fail "name it with letters, digits, '.', '_' or '-' and end it in .png, .jpg or .gif: $name"
	[[ "$names" != *" $name "* ]] || fail "two images are named $name; rename one"
	names+="$name "
done

url="$(git remote get-url origin)"
slug="$(printf '%s\n' "$url" | sed -E 's#^.*github\.com[:/]##; s#\.git$##; s#/$##')"
ref="refs/screenshots/pr-$number"

scratch="$(mktemp -d)"
trap 'rm -rf "$scratch"' EXIT
export GIT_INDEX_FILE="$scratch/index"

parent=()
found="$(git ls-remote origin "$ref")" || fail "could not read $ref from origin"
if [[ -n "$found" ]]; then
	git fetch --quiet --no-tags origin "$ref" || fail "could not fetch $ref from origin"
	tip="$(git rev-parse FETCH_HEAD)"
	git read-tree "$tip"
	parent=(-p "$tip")
fi

for image in "$@"; do
	blob="$(git hash-object -w "$image")"
	git update-index --add --cacheinfo "100644,$blob,$(basename "$image")"
done

tree="$(git write-tree)"
commit="$(git commit-tree "$tree" ${parent[@]+"${parent[@]}"} -m "screenshots for #$number")"
# A plain push: it is refused if the ref moved since it was read, so run again.
git push --quiet origin "$commit:$ref" || fail "could not push $ref; if someone else just added to it, run this again"

for image in "$@"; do
	echo "https://raw.githubusercontent.com/$slug/$commit/$(basename "$image")"
done
