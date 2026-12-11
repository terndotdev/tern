#!/usr/bin/env python3
"""Decides which CI jobs a change needs, from the paths it touches (docs/ci.md).

Prints `<job>=true|false` for each job, as GitHub Actions takes outputs. A path
no rule below knows runs every job, so a new kind of file is checked until a
rule says what it can break.

With `--event`, it reads the GitHub Actions event (`GITHUB_EVENT_NAME` and
`GITHUB_EVENT_PATH`) and diffs the commits the event compares: a pull request's
merge commit against its first parent, and a merge queue group's head against
the queue's base, which it fetches when the checkout lacks it. Any other event,
such as a push to `main`, runs every job. Without it, it reads the changed
paths, one per line, on standard input.

usage: scripts/ci-changes.py --event
       git diff --name-only <base> <head> | scripts/ci-changes.py
       scripts/ci-changes.py --all
"""

import fnmatch
import json
import os
import subprocess
import sys

JOBS = ("lint", "server", "client", "macos", "bridge", "harnesses")

# The first rule a path matches says which jobs it needs. Patterns are fnmatch's,
# where `*` also matches `/`.
RULES = [
    # Text no build reads.
    (("docs/*", "*.md", "LICENSE", ".github/dependabot.yml", ".gitignore"), ()),
    # tern-server and its areas: no GPUI, but the smoke run and the harnesses start it.
    (
        ("crates/server/*", "crates/server-*"),
        ("lint", "server", "macos", "bridge", "harnesses"),
    ),
    # The client's crates.
    (("crates/*",), ("lint", "client", "macos")),
    # The Claude adapter, which the harnesses run from source.
    (("bridge/*",), ("bridge", "harnesses")),
    # Its pack and the checks on it.
    (
        ("scripts/bundle-bridge.sh", "scripts/check-bridge.sh", "scripts/smoke-server.mjs"),
        ("bridge",),
    ),
    # The harnesses' runner and upstream's baseline, which they compare with.
    (("scripts/fetch-upstream.sh", "scripts/run-harnesses.sh", "UPSTREAM_REF"), ("harnesses",)),
    # Harness group definitions are checked by lint and executed by harnesses.
    (("scripts/harness-groups.py",), ("lint", "harnesses")),
    # Finds cargo for the harnesses' runner, and its tests run in lint.
    (("scripts/cargo-path.sh",), ("lint", "harnesses")),
    # What lint checks besides the crates, and the scripts' own tests, which lint runs.
    (
        (
            "scripts/check-colors.sh",
            "scripts/check-layers.py",
            "scripts/cargo_path.py",
            "scripts/layers-allowed.txt",
            "scripts/test_*.py",
        ),
        ("lint",),
    ),
    # The macOS release bundle runs on v* tags in release-bundle.yml, not in ci.yml.
    (("scripts/bundle-macos.sh",), ()),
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


def jobs_for_paths(paths):
    needed = set()
    for path in paths:
        path = path.strip()
        if path:
            needed |= jobs_for(path)
    return needed


def diff_range(event_name, event):
    """The commits whose difference decides the jobs, as `(base, head)`, or None
    when the event runs every job."""
    if event_name == "pull_request":
        # A pull request's checkout is its merge commit, whose first parent is
        # the base it merges into.
        return ("HEAD^1", "HEAD")
    if event_name == "merge_group":
        # The group's head holds `main` at the queue's base and every pull
        # request queued up to this one, so its difference from that base is
        # what the group changes together.
        group = event["merge_group"]
        return (group["base_sha"], group["head_sha"])
    return None


def git(*args, capture=False):
    # Only the job list goes to standard output, which CI appends to its outputs.
    result = subprocess.run(
        ["git", *args], check=True, text=True, stdout=subprocess.PIPE if capture else sys.stderr
    )
    return result.stdout if capture else None


def changed_paths(base, head):
    for commit in (base, head):
        # The checkout is shallow, so a queue's base, which is not the head's
        # parent once several pull requests are queued, may need fetching.
        present = subprocess.run(
            ["git", "cat-file", "-e", f"{commit}^{{commit}}"], stderr=subprocess.DEVNULL
        )
        if present.returncode != 0:
            git("fetch", "--no-tags", "--depth=1", "origin", commit)
    return git("diff", "--name-only", base, head, capture=True).splitlines()


def jobs_for_event():
    event_name = os.environ.get("GITHUB_EVENT_NAME", "")
    event_path = os.environ.get("GITHUB_EVENT_PATH")
    event = {}
    if event_path:
        with open(event_path, encoding="utf-8") as file:
            event = json.load(file)
    commits = diff_range(event_name, event)
    if commits is None:
        print(f"{event_name or 'This event'} runs every job", file=sys.stderr)
        return set(JOBS)
    paths = changed_paths(*commits)
    print(f"Changed between {commits[0]} and {commits[1]}:", file=sys.stderr)
    for path in paths:
        print(f"  {path}", file=sys.stderr)
    return jobs_for_paths(paths)


def main():
    if sys.argv[1:] == ["--all"]:
        needed = set(JOBS)
    elif sys.argv[1:] == ["--event"]:
        needed = jobs_for_event()
    elif sys.argv[1:]:
        sys.exit("usage: " + __doc__.split("usage: ", 1)[1].rstrip())
    else:
        needed = jobs_for_paths(sys.stdin)
    for job in JOBS:
        print(f"{job}={'true' if job in needed else 'false'}")


if __name__ == "__main__":
    main()
