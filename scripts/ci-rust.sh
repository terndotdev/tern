#!/usr/bin/env bash
# Runs one of CI's Rust checks on the crates scripts/ci-changes.py selected, so
# Linux, macOS and Windows check them with the same commands (docs/ci.md,
# "Jobs"):
#
#   clippy  clippy with -D warnings on every target of the crates, and when
#           they include the app, once more with tern-state built as a module
#           of the app, where rustc sees what nobody uses of it (docs/ci.md,
#           "The app's second check")
#   test    their tests, with cargo-nextest
#   doc     their doc tests, which nextest does not run (give only crates
#           that have a library: cargo refuses a list with none)
#   node    tern-server's tests that need Node, which are #[ignore]d
#           elsewhere (docs/ci.md, "Tests that need Node"). Given the crates
#           the job tested, it builds with them, so nothing is compiled
#           again for another set of features; given none, tern-server
#           alone.
#
# On Windows the tests leave out the ones scripts/windows-test-skips.txt lists
# as not passing there yet.
#
# In CI, `test` and `node` also give their step two outputs for the run's summary
# (docs/ci.md, "Tests on each system"): `ran` and `skipped`, as nextest counts them.
#
# The crates come as one argument, cargo's `-p` arguments as
# scripts/ci-changes.py prints them.
#
# usage: scripts/ci-rust.sh clippy|test|doc "-p <crate> -p <crate> ..."
#        scripts/ci-rust.sh node ["-p <crate> -p <crate> ..."]
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
source "$root/scripts/cargo-path.sh"
cd "$root"

usage() {
	printf '%s\n' \
		'usage: scripts/ci-rust.sh clippy|test|doc "-p <crate> -p <crate> ..."' \
		'       scripts/ci-rust.sh node ["-p <crate> -p <crate> ..."]' >&2
	exit 2
}

check=${1:-}
crates=()
if [[ "$check" == node ]]; then
	[[ $# -le 2 ]] || usage
	read -r -a crates <<<"${2:-}"
	[[ ${#crates[@]} -gt 0 ]] || crates=(-p tern-server)
else
	[[ $# -eq 2 ]] || usage
	read -r -a crates <<<"$2"
	[[ ${#crates[@]} -gt 0 ]] || usage
fi

# The tests Windows leaves out, as a nextest filterset, or none elsewhere.
windows=
if [[ "${RUNNER_OS:-}" == Windows ]]; then
	windows=$(python scripts/windows-test-filter.py)
fi
filter=()
[[ -z "$windows" ]] || filter=(-E "$windows")

# Runs tests with nextest, and in CI says how many, also when some failed.
run_tests() {
	if [[ -z "${GITHUB_OUTPUT:-}" ]]; then
		cargo nextest run "$@"
		return
	fi
	local log status=0 summary ran='([0-9]+)(/[0-9]+)? tests? run:' skipped='([0-9]+) skipped'
	log=$(mktemp)
	cargo nextest run "$@" 2>&1 | tee "$log" || status=$?
	# Nothing when the tests did not build: a count of 0 would say that there are none.
	summary=$(grep -E '^ *Summary \[' "$log" | tail -n 1) || true
	rm -f "$log"
	if [[ "$summary" =~ $ran ]]; then
		echo "ran=${BASH_REMATCH[1]}" >>"$GITHUB_OUTPUT"
		[[ "$summary" =~ $skipped ]] && echo "skipped=${BASH_REMATCH[1]}" >>"$GITHUB_OUTPUT"
	fi
	return "$status"
}

case "$check" in
clippy)
	cargo clippy "${crates[@]}" --all-targets --locked -- -D warnings
	for crate in "${crates[@]}"; do
		[[ "$crate" == tern || "$crate" == --workspace ]] || continue
		# Only the app has default features, and with the same crates and
		# targets it finds everything else built.
		cargo clippy "${crates[@]}" --no-default-features --all-targets --locked -- -D warnings
		break
	done
	;;
test)
	# A crate without tests is no failure: a change may select only such crates.
	run_tests "${crates[@]}" --locked --no-fail-fast --no-tests=pass ${filter[@]+"${filter[@]}"}
	;;
doc)
	cargo test "${crates[@]}" --doc --locked
	;;
node)
	# Other crates #[ignore] tests for other reasons, such as the ones that
	# write fixtures, so only tern-server's run.
	run_tests "${crates[@]}" --locked --no-fail-fast --no-tests=pass --run-ignored only \
		-E "package(tern-server)${windows:+ & ($windows)}"
	;;
*)
	usage
	;;
esac
