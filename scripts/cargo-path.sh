# shellcheck shell=bash
# Sourced by the scripts that run cargo, so they work from a shell that never
# read the profile rustup set up, such as a GUI app's or a non-login shell's,
# without anyone editing ~/.zshrc. When cargo is not on PATH, it puts the folder
# rustup installs cargo in ($CARGO_HOME/bin, default: ~/.cargo/bin) in front of
# PATH, and when cargo is in neither it stops the script with what to do next.
# A script that runs cargo from $CARGO is left as it is when $CARGO is set.
#
# usage: source "$root/scripts/cargo-path.sh"

if [[ -z "${CARGO:-}" ]] && ! command -v cargo >/dev/null 2>&1; then
	for tern_cargo_bin in ${CARGO_HOME:+"$CARGO_HOME/bin"} ${HOME:+"$HOME/.cargo/bin"}; do
		if [[ -x "$tern_cargo_bin/cargo" ]]; then
			export PATH="$tern_cargo_bin${PATH:+:$PATH}"
			break
		fi
	done
	unset tern_cargo_bin
	if ! command -v cargo >/dev/null 2>&1; then
		# printf is a builtin, so the message prints whatever PATH holds.
		# shellcheck disable=SC2016 # The message names $CARGO_HOME, not its value.
		printf '%s\n' \
			'cargo is not on PATH, nor in $CARGO_HOME/bin or ~/.cargo/bin. Install Rust' \
			'with rustup (https://rustup.rs), or put the folder that holds cargo on PATH or' \
			"cargo's path in CARGO, and run this script again." >&2
		exit 1
	fi
fi
