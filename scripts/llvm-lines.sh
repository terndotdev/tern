#!/usr/bin/env bash
# Prints the functions that produce the most LLVM IR in the composition roots and the largest
# crates, with `cargo llvm-lines`, then each crate's lines by the crate that defines the
# function. A generic that shows up with many copies, or another tern crate with a large share,
# is code compiled again in every crate that uses it (docs/crates.md, "Generics and dyn"). Run it
# by hand before and after a big refactor and compare the two. CI does not run it.
#
# Usage: scripts/llvm-lines.sh [-n <count>] [-s lines|copies] [<package>[:lib | :bin=<name>] ...]
#   -n <count>  how many functions and defining crates to print for each crate (default 20)
#   -s copies   sort by how many copies were compiled instead of by lines; generics that many
#               callers instantiate show up this way
#   <package>   a workspace package, with `:lib` or `:bin=<name>` when it has more than one
#               target; with none, the composition roots and the largest crates below
#
# Each crate is built in the dev profile, so the first run builds the workspace. Set
# CARGO_TARGET_DIR as you do for other builds. Needs python3.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
source "$root/scripts/cargo-path.sh"
count=20
sort=lines

usage() {
	sed -n '8,14p' "$0" | sed 's/^# \{0,1\}//'
}

while getopts "n:s:h" option; do
	case $option in
		n)
			if [[ ! $OPTARG =~ ^[1-9][0-9]*$ ]]; then
				echo "-n takes a positive number of functions, not '$OPTARG'." >&2
				exit 2
			fi
			count=$OPTARG
			;;
		s)
			if [[ $OPTARG != lines && $OPTARG != copies ]]; then
				echo "-s takes lines or copies, not '$OPTARG'." >&2
				exit 2
			fi
			sort=$OPTARG
			;;
		h)
			usage
			exit 0
			;;
		*)
			usage >&2
			exit 2
			;;
	esac
done
shift $((OPTIND - 1))

if ! cargo llvm-lines --version >/dev/null 2>&1; then
	cat >&2 <<'EOF'
cargo-llvm-lines is not installed. Install it once with

    cargo install cargo-llvm-lines --locked

and run this script again.
EOF
	exit 1
fi
if ! command -v python3 >/dev/null 2>&1; then
	echo "python3 is not installed; this script needs it to group the table." >&2
	exit 1
fi

# Rust names symbols with the v0 scheme, which keeps each copy's type arguments and crate hashes
# in its name, so `cargo llvm-lines` lists every copy of a generic on a line of its own. This
# drops them and adds the copies of one function together, as the tool does for the legacy
# scheme. `<A as B>` paths stay; only the arguments after a name or `::` go.
group='
import re, sys

sort, count = sys.argv[1], int(sys.argv[2])
row = re.compile(r"^\s*(\d+) \([^)]*\)\s+(\d+) \([^)]*\)\s+(.*)$")
crate_hash = re.compile(r"\[[0-9a-f]+\]")

def base(name):
    name = crate_hash.sub("", name)
    out, depth = [], 0
    for i, c in enumerate(name):
        if depth:
            if c == "<":
                depth += 1
            elif c == ">" and name[i - 1] != "-":
                depth -= 1
            continue
        if c == "<" and i > 0 and (name[i - 1].isalnum() or name[i - 1] in "_:"):
            if name[i - 1] == ":":
                del out[-2:]
            depth = 1
            continue
        out.append(c)
    return "".join(out)

# The crate a function is defined in: the first path segment, inside any `<`, `&` or `dyn`.
defining_crate = re.compile(r"^[<&\s]*(?:dyn |mut )*([A-Za-z_][A-Za-z0-9_]*)::")

lines, copies, crates = {}, {}, {}
for text in sys.stdin:
    found = row.match(text)
    if not found:
        continue
    name = base(found.group(3))
    lines[name] = lines.get(name, 0) + int(found.group(1))
    copies[name] = copies.get(name, 0) + int(found.group(2))
    owner = defining_crate.match(name)
    owner = owner.group(1) if owner else "other"
    crates[owner] = crates.get(owner, 0) + int(found.group(1))

if not lines:
    sys.exit("cargo llvm-lines printed no table.")
total_lines, total_copies = sum(lines.values()), sum(copies.values())
first, second = (copies, lines) if sort == "copies" else (lines, copies)
names = sorted(lines, key=lambda name: (-first[name], -second[name], name))
print("%9s %7s %7s %7s %s" % ("Lines", "", "Copies", "", "Function"))
print("%9d %7s %7d %7s %s" % (total_lines, "", total_copies, "", "(total)"))
for name in names[:count]:
    print(
        f"{lines[name]:>9} {lines[name] / total_lines:>7.1%}"
        f" {copies[name]:>7} {copies[name] / total_copies:>7.1%} {name}"
    )
owners = sorted(crates, key=lambda owner: (-crates[owner], owner))[:count]
print("Lines by the crate that defines the function (a tern crate other than this one is")
print("code that crate hands up, such as a public generic or async fn):")
print("  " + ", ".join("%s %.1f%%" % (owner, 100 * crates[owner] / total_lines) for owner in owners))
'

if (($# == 0)); then
	set -- \
		tern:bin=tern \
		tern-server:lib \
		tern-server-acp-adapter \
		tern-server-threads \
		tern-server-vcs \
		tern-server-claude \
		tern-server-projection \
		tern-conversation
fi

log="$(mktemp)"
trap 'rm -f "$log"' EXIT

failed=0
for spec in "$@"; do
	package=${spec%%:*}
	target=""
	if [[ $spec == *:* ]]; then
		target=${spec#*:}
	fi
	args=(-p "$package")
	case $target in
		"") ;;
		lib) args+=(--lib) ;;
		bin=?*) args+=(--bin "${target#bin=}") ;;
		*)
			echo "'$spec': name a target as <package>:lib or <package>:bin=<name>." >&2
			exit 2
			;;
	esac

	echo "== $package${target:+ ($target)}"
	if ! table="$(cd "$root" && cargo llvm-lines --locked "${args[@]}" 2>"$log")"; then
		echo "cargo llvm-lines failed for $spec. The end of its output:" >&2
		tail -n 20 "$log" >&2
		failed=1
		echo
		continue
	fi
	if ! printf '%s\n' "$table" | python3 -c "$group" "$sort" "$count"; then
		failed=1
	fi
	echo
done

exit "$failed"
