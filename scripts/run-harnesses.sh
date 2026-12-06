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
# git and OpenSSL. TERN_HARNESS_JOBS sets how many run at once (default: 2),
# TERN_HARNESS_ROOT where the scratch folders go (default: a new temporary
# folder), and TERN_HARNESS_SHARD=<k>/<n> runs the k-th of n shares of the
# tests, as CI's runners split them. Arguments filter the tests by name, as
# `own_turns::differential` or just `own_turns`.
#
# Only the test targets the run needs are built. `--build-only` builds them and
# stops, so CI builds while it restores upstream; the run after it finds them
# built.
#
# usage: scripts/run-harnesses.sh [--build-only] [filter...]
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
cargo="${CARGO:-cargo}"
build_only=""
if [[ "${1:-}" == --build-only ]]; then
	build_only=1
	shift
fi

scratch="${TERN_HARNESS_ROOT:-$(mktemp -d "${TMPDIR:-/tmp}/tern-harness.XXXXXX")}"
mkdir -p "$scratch"
scratch="$(cd "$scratch" && pwd)"

# `<target>\t<test>` for each ignored test the filters and the shard keep, read from the
# sources so the shard is known before anything is built.
# Every one of them, filtered or not, goes to `sources.txt`.
tests="$scratch/tests.txt"
sources="$scratch/sources.txt"
python3 - "$root/crates/server/tests" "$sources" "${TERN_HARNESS_SHARD:-}" "$@" > "$tests" <<'PY'
import pathlib, re, sys

folder, sources, shard, filters = pathlib.Path(sys.argv[1]), sys.argv[2], sys.argv[3], sys.argv[4:]
IGNORED = re.compile(r"#\[ignore\b[^\]]*\]\s*(?:#\[[^\]]*\]\s*)*(?:pub\s+)?(?:async\s+)?fn\s+(\w+)")
every = [
    (source.stem, test)
    for source in sorted(folder.glob("own*.rs"))
    for test in IGNORED.findall(source.read_text())
    if test != "measure"
]
with open(sources, "w") as out:
    out.writelines(f"{target}\t{test}\n" for target, test in every)
found = [
    (target, test)
    for target, test in every
    if not filters or any(f in (f"{target}::{test}", target) for f in filters)
]

# A shard takes the tests the longest first, each to the share with the least time so far,
# by how long each took on CI's runners two at a time (seconds; a test not listed counts 30),
# and runs its own the longest first, so the short ones fill in beside the long.
TAKES = {
    "own_agent_threads::differential": 76, "own_commands::differential": 76,
    "own_limit_stop::differential": 74, "own_thread_reads::differential": 74,
    "own_scheduled_tasks::differential": 60, "own_steering::differential": 54,
    "own_forks::differential": 52, "own_restart_note::differential": 52,
    "own_recovery::differential": 51, "own_requests::differential": 50,
    "own_shell_reads::differential": 50, "own_turns::differential": 46,
    "own_rendered_files::differential": 36, "own_tracked_folders::differential": 36,
    "own_background_work::differential": 33, "own_manual_continuation::differential": 32,
    "own_composer_context::differential": 30, "own_source_control::differential": 30,
    "own_pull_request_watch::differential": 40,
    "own_agent_tools::differential": 28, "own_fresh::differential": 28,
    "own_legacy_import::differential": 28, "own_mcp_sessions::differential": 26,
    "own_projects::differential": 25, "own_vcs::differential": 25,
    "own_devices::differential": 24, "own_subagents::differential": 24,
    "own_threads::differential": 24, "own_git_actions::differential": 22,
    "own_imports::differential": 22, "own_checkpoints::differential": 21,
    "own_rollback::differential": 21, "own_switch::differential": 18, "own_usage_limits::differential": 12,
    "own_attachments::differential": 16, "own_documents::differential": 10, "own_turns::launch_titles": 10,
    "own_workspace::automatic_settlement": 10, "own_turns::idle_release": 6,
    "own_workspace::worktree_launches": 6, "own_workspace::terminals": 5,
}
takes = lambda test: TAKES.get("::".join(test), 30)
longest_first = sorted(sorted(found), key=takes, reverse=True)
if shard:
    index, shards = (int(part) for part in shard.split("/"))
    loads = [0] * shards
    mine = []
    for test in longest_first:
        share = loads.index(min(loads))
        loads[share] += takes(test)
        if share == index - 1:
            mine.append(test)
    longest_first = mine
for target, test in longest_first:
    print(target, test, sep="\t")
PY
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
	echo "built $count harnesses"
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
node="$(cd "$(dirname "$node")" && pwd)/$(basename "$node")"
jobs="${TERN_HARNESS_JOBS:-2}"
echo "running $count harnesses, $jobs at a time, in $scratch"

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
	rm -rf "$dir"
	mkdir -p "$dir"
	# Only what a harness needs reaches it: a runner's own environment (an Android SDK, a
	# proxy, a forge host, its time zone's name) would reach upstream and not own mode's
	# bridge, or the other way.
	if env -i HOME="$HOME" PATH="$PATH" TMPDIR="${TMPDIR:-/tmp}" LANG=C.UTF-8 TZ=Asia/Seoul \
		USER="${USER:-runner}" TERN_UPSTREAM_DIR="$upstream" TERN_NODE="$node" \
		TERN_HARNESS_DIR="$dir/scratch" T3CODE_PROVIDER_COMMIT_BATCHING=false TERN_KEYCHAIN=off \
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
