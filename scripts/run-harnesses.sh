#!/usr/bin/env bash
# Runs tern-server's upstream differential harnesses: the `#[ignore]` tests in
# crates/server/tests/own_*.rs that start a scratch upstream server and compare own mode
# with it. Each test runs in its own empty scratch folder, several at a time.
#
# The `measure` tests time both servers in release builds and compare nothing,
# so they stay manual (docs/ci.md), as do tests run with TERN_RECORD.
#
# Needs an installed upstream checkout at UPSTREAM_REF (TERN_UPSTREAM_DIR,
# default: upstream/ here), Node 26.13.1 (TERN_NODE, default: node on PATH),
# the Claude adapter's packages (`npm ci --omit=optional` in bridge/), which
# own mode runs from source, git and OpenSSL. TERN_HARNESS_JOBS sets how many run at once (default: 2),
# TERN_HARNESS_ROOT where the scratch folders go (default: a new temporary
# folder), and TERN_HARNESS_GROUP=<name> (or --group <name>) runs one named
# domain group from scripts/harness-groups.py, as CI's matrix jobs split them.
# Arguments filter the tests by name, as `own_turns::differential` or just
# `own_turns`.
#
# Only the test targets the run needs are built. `--build-only` builds them and
# stops, so CI builds while it restores upstream; the run after it finds them
# built. `--list-groups` prints the named groups and exits.
#
# usage: scripts/run-harnesses.sh [--build-only] [--group <name>] [filter...]
#        scripts/run-harnesses.sh --list-groups
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
source "$root/scripts/cargo-path.sh"
cargo="${CARGO:-cargo}"
build_only=""
group="${TERN_HARNESS_GROUP:-}"
if [[ -n "${TERN_HARNESS_SHARD:-}" ]]; then
	echo "TERN_HARNESS_SHARD was replaced by TERN_HARNESS_GROUP / --group (see --list-groups)" >&2
	exit 2
fi
while [[ $# -gt 0 ]]; do
	case "$1" in
	--build-only)
		build_only=1
		shift
		;;
	--list-groups)
		exec python3 "$root/scripts/harness-groups.py" --list-groups
		;;
	--group)
		if [[ $# -lt 2 || -z "$2" ]]; then
			echo "--group requires a group name (see --list-groups)" >&2
			exit 2
		fi
		group="$2"
		shift 2
		;;
	--group=*)
		group="${1#--group=}"
		if [[ -z "$group" ]]; then
			echo "--group requires a group name (see --list-groups)" >&2
			exit 2
		fi
		shift
		;;
	--)
		shift
		break
		;;
	-*)
		echo "unknown option: $1" >&2
		echo "usage: scripts/run-harnesses.sh [--build-only] [--group <name>] [filter...]" >&2
		exit 2
		;;
	*)
		break
		;;
	esac
done

scratch="${TERN_HARNESS_ROOT:-$(mktemp -d "${TMPDIR:-/tmp}/tern-harness.XXXXXX")}"
mkdir -p "$scratch"
scratch="$(cd "$scratch" && pwd)"

# `<target>\t<test>` for each ignored test the group and filters keep, read from the
# sources and validated against scripts/harness-groups.py before anything is built.
# Every one of them, filtered or not, goes to `sources.txt`.
tests="$scratch/tests.txt"
sources="$scratch/sources.txt"
python3 "$root/scripts/harness-groups.py" --select \
	--sources "$sources" \
	--group "$group" \
	-- "$@" > "$tests"
count="$(wc -l < "$tests" | tr -d ' ')"
if [[ "$count" -eq 0 ]]; then
	echo "no harness matches" >&2
	exit 1
fi

# The test binaries the run needs: `<target>\t<executable>`.
binaries="$scratch/binaries.txt"
targets=()
while read -r target; do
	targets+=(--test "$target")
done < <(cut -f1 "$tests" | sort -u)
"$cargo" test -p tern-server --locked --no-run --message-format=json \
	--manifest-path "$root/Cargo.toml" "${targets[@]}" |
	python3 -c '
import json, sys
for line in sys.stdin:
    try:
        message = json.loads(line)
    except ValueError:
        continue
    target = message.get("target") or {}
    if message.get("reason") == "compiler-artifact" and "test" in target.get("kind", []) \
            and message.get("executable"):
        print(target["name"], message["executable"], sep="\t")
' > "$binaries"
# Each built target's ignored tests, as its binary lists them, are the ones read from its source.
while read -r target executable; do
	listed="$("$executable" --list --ignored | sed -n 's/: test$//p' | grep -vx measure | sort || true)"
	read_from_source="$(awk -F'\t' -v target="$target" '$1 == target { print $2 }' "$sources" | sort)"
	if [[ "$listed" != "$read_from_source" ]]; then
		echo "$target's ignored tests are not the ones read from its source:" >&2
		diff <(echo "$read_from_source") <(echo "$listed") >&2 || true
		exit 1
	fi
done < "$binaries"
if [[ -n "$build_only" ]]; then
	if [[ -n "$group" ]]; then
		echo "built $count harnesses ($group)"
	else
		echo "built $count harnesses"
	fi
	exit 0
fi

upstream="$(cd "${TERN_UPSTREAM_DIR:-$root/upstream}" && pwd)"
node="${TERN_NODE:-$(command -v node || true)}"
baseline="$(tr -d '[:space:]' < "$root/UPSTREAM_REF")"
if [[ "$(git -C "$upstream" rev-parse HEAD)" != "$baseline" ]]; then
	echo "$upstream is not at UPSTREAM_REF ($baseline)" >&2
	exit 1
fi
if [[ ! -d "$upstream/node_modules" ]]; then
	echo "$upstream has no packages installed (pnpm install --frozen-lockfile there)" >&2
	exit 1
fi
if [[ -z "$node" || "$("$node" --version)" != "v26.13.1" ]]; then
	echo "the harnesses run upstream with Node 26.13.1; set TERN_NODE" >&2
	exit 1
fi
# Own mode runs the Claude adapter from source, on the packages installed in bridge/.
if [[ ! -f "$root/bridge/node_modules/@anthropic-ai/claude-agent-sdk/package.json" ]]; then
	echo "the Claude adapter's packages are not installed (npm ci --omit=optional in bridge/)" >&2
	exit 1
fi
node="$(cd "$(dirname "$node")" && pwd)/$(basename "$node")"
jobs="${TERN_HARNESS_JOBS:-2}"
if [[ -n "$group" ]]; then
	echo "running $count harnesses ($group), $jobs at a time, in $scratch"
else
	echo "running $count harnesses, $jobs at a time, in $scratch"
fi

# Runs the test on line $1 of the list, in an empty scratch folder of its own. A test that
# fails fails the run: a harness compares two servers at points where both hold still, so a
# difference is a difference, whatever the runner's timing (docs/ci.md).
run_one() {
	local target test
	IFS=$'\t' read -r target test < <(sed -n "$1p" "$tests")
	local executable
	executable="$(awk -F'\t' -v target="$target" '$1 == target { print $2 }' "$binaries")"
	local dir="$scratch/$target-$test"
	local log="$scratch/$target-$test.log"
	local started=$SECONDS
	local git_dates=()
	if [[ "$target" == own_git_actions ]]; then
		git_dates=(GIT_AUTHOR_DATE=2026-12-01T00:00:00Z GIT_COMMITTER_DATE=2026-12-01T00:00:00Z)
	fi
	rm -rf "$dir"
	mkdir -p "$dir"/{home,config,data,cache,state,t3}
	# Only what a harness needs reaches it: a runner's own environment (an Android SDK, a
	# proxy, a forge host, its time zone's name) would reach upstream and not own mode's
	# bridge, or the other way.
	if env -i HOME="$dir/home" XDG_CONFIG_HOME="$dir/config" XDG_DATA_HOME="$dir/data" \
		XDG_CACHE_HOME="$dir/cache" XDG_STATE_HOME="$dir/state" T3CODE_HOME="$dir/t3" \
		PATH="$PATH" TMPDIR="${TMPDIR:-/tmp}" LANG=C.UTF-8 TZ=Asia/Seoul \
		USER="${USER:-runner}" TERN_UPSTREAM_DIR="$upstream" TERN_NODE="$node" \
		TERN_HARNESS_DIR="$dir/scratch" T3CODE_PROVIDER_COMMIT_BATCHING=false TERN_KEYCHAIN=off "${git_dates[@]}" \
		"$executable" --ignored --exact "$test" --nocapture > "$log" 2>&1; then
		echo "ok    $target::$test ($((SECONDS - started)) s)"
	else
		echo "FAIL  $target::$test ($((SECONDS - started)) s)"
		return 1
	fi
}
export -f run_one
export scratch tests binaries upstream node

started=$SECONDS
status=0
seq 1 "$count" | xargs -P "$jobs" -I{} bash -c 'run_one {}' > "$scratch/results.txt" || status=$?
sort -k2 "$scratch/results.txt"
echo "$count harnesses in $((SECONDS - started)) s"
if [[ "$status" -ne 0 ]]; then
	grep '^FAIL' "$scratch/results.txt" | while read -r _ id _; do
		echo "::group::$id"
		tail -n 200 "$scratch/${id/::/-}.log"
		echo "::endgroup::"
	done
	exit 1
fi
