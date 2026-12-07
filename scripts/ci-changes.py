#!/usr/bin/env python3
"""Decides which CI jobs a change needs, from the paths it touches (docs/ci.md).

Reads the changed paths, one per line, on standard input and prints
`<job>=true|false` for each job, as GitHub Actions takes outputs. A path no rule
below knows runs every job, so a new kind of file is checked until a rule says
what it can break.

usage: git diff --name-only <base> <head> | scripts/ci-changes.py
       scripts/ci-changes.py --all
"""

import fnmatch
import sys

JOBS = ("lint", "server", "client", "macos", "upstream")

# The first rule a path matches says which jobs it needs. Patterns are fnmatch's,
# where `*` also matches `/`.
RULES = [
    # Text no build reads.
    (("docs/*", "*.md", "LICENSE", ".github/dependabot.yml", ".gitignore"), ()),
    # tern-server and its areas: no GPUI, but the harnesses and the bridge run them.
    (("crates/server/*", "crates/server-*"), ("lint", "server", "macos", "upstream")),
    (("scripts/smoke-linux-window.sh",), ("client",)),
    # The client's crates.
    (("crates/*",), ("lint", "client", "macos")),
    # The provider bridge, its packer and upstream's baseline.
    (
        (
            "bridge/*",
            "scripts/bundle-bridge.sh",
            "scripts/check-bridge.sh",
            "scripts/fetch-upstream.sh",
            "scripts/run-harnesses.sh",
            "scripts/smoke-server.mjs",
            "UPSTREAM_REF",
        ),
        ("upstream",),
    ),
    # Harness group definitions are checked by lint and executed by harnesses.
    (("scripts/harness-groups.py",), ("lint", "upstream")),
    # What lint checks besides the crates.
    (
        ("scripts/check-colors.sh", "scripts/check-layers.py", "scripts/layers-allowed.txt"),
        ("lint",),
    ),
    # The macOS release bundle runs on v* tags in release-bundle.yml, not in ci.yml.
    (("scripts/bundle-macos.sh", "scripts/install-linux.sh"), ()),
    # The workspace, the toolchain and CI itself: everything.
    (
        (
            "Cargo.toml",
            "Cargo.lock",
            "rust-toolchain.toml",
            ".cargo/*",
            "clippy.toml",
            "rustfmt.toml",
            ".github/workflows/*",
            "scripts/ci-changes.py",
            "scripts/ci-gpui-packages.sh",
        ),
        JOBS,
    ),
]


def jobs_for(path):
    for patterns, jobs in RULES:
        if any(fnmatch.fnmatchcase(path, pattern) for pattern in patterns):
            return set(jobs)
    return set(JOBS)


def main():
    if sys.argv[1:] == ["--all"]:
        needed = set(JOBS)
    else:
        needed = set()
        for line in sys.stdin:
            path = line.strip()
            if path:
                needed |= jobs_for(path)
    for job in JOBS:
        print(f"{job}={'true' if job in needed else 'false'}")


if __name__ == "__main__":
    main()
