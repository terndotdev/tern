"""Puts cargo on PATH for the Python scripts that run it, as
scripts/cargo-path.sh does for the shell ones: from a shell that never read the
profile rustup set up, such as a GUI app's or a non-login shell's, cargo is
found in the folder rustup installs it in ($CARGO_HOME/bin, default:
~/.cargo/bin) without anyone editing ~/.zshrc. A script that runs cargo from
$CARGO is left as it is when $CARGO is set.

usage: import cargo_path; cargo_path.ensure()
"""

import os
import shutil
import sys

MISSING = (
    "cargo is not on PATH, nor in $CARGO_HOME/bin or ~/.cargo/bin. Install Rust\n"
    "with rustup (https://rustup.rs), or put the folder that holds cargo on PATH or\n"
    "cargo's path in CARGO, and run this script again."
)


def candidates(env):
    """The folders rustup installs cargo in, in the order it looks."""
    folders = []
    if env.get("CARGO_HOME"):
        folders.append(os.path.join(env["CARGO_HOME"], "bin"))
    if env.get("HOME"):
        folders.append(os.path.join(env["HOME"], ".cargo", "bin"))
    return folders


def ensure(env=None):
    """Puts the folder that holds cargo in front of PATH in `env` (default: this
    process's environment) when cargo is not on it, and exits with what to do
    next when cargo is nowhere to be found."""
    env = os.environ if env is None else env
    if env.get("CARGO") or shutil.which("cargo", path=env.get("PATH", "")):
        return
    for folder in candidates(env):
        if shutil.which("cargo", path=folder):
            env["PATH"] = folder + (os.pathsep + env["PATH"] if env.get("PATH") else "")
            return
    sys.exit(MISSING)
