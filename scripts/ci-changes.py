#!/usr/bin/env python3
"""Decides which CI jobs a change needs, from the paths it touches (docs/ci.md).

Prints `<job>=true|false` for each job, as GitHub Actions takes outputs. A path
no rule below knows runs every job, so a new kind of file is checked until a
rule says what it can break.

With `--event`, it reads the GitHub Actions event (`GITHUB_EVENT_NAME` and
`GITHUB_EVENT_PATH`) and diffs the commits the event compares: a pull request's
merge commit against its first parent, and a merge queue group's head against
the queue's base, which it fetches when the checkout lacks it. Any other event,
such as a push to `main`, runs every job. A pull request or queue group that
changes nothing but the release version, as Cut release's pull request does,
needs no job: the release workflow builds and tests that commit on its tag.
Without `--event`, it reads the changed paths, one per line, on standard input.

usage: scripts/ci-changes.py --event
       git diff --name-only <base> <head> | scripts/ci-changes.py
       scripts/ci-changes.py --all
"""

import fnmatch
import json
import os
import re
import subprocess
import sys

JOBS = ("lint", "server", "client", "macos", "windows", "bridge")

# The first rule a path matches says which jobs it needs. Patterns are fnmatch's,
# where `*` also matches `/`.
RULES = [
    # Text and images no build reads, such as the README's screenshots.
    (
        ("docs/*", "*.md", "LICENSE", ".github/dependabot.yml", ".github/readme/*", ".gitignore"),
        (),
    ),
    # tern-server and its areas: no GPUI, but the smoke run starts it.
    (("crates/server/*", "crates/server-*"), ("lint", "server", "macos", "windows", "bridge")),
    # The client's crates.
    (("crates/*",), ("lint", "client", "macos", "windows")),
    # The tests windows-test leaves out, and the filter it makes of them,
    # whose own tests lint runs.
    (("scripts/windows-test-skips.txt", "scripts/windows-test-filter.py"), ("lint", "windows")),
    # The Claude adapter, which tern-server's tests that need Node run from source.
    (("bridge/*",), ("bridge", "server")),
    # Its pack and the checks on it.
    (
        ("scripts/bundle-bridge.sh", "scripts/check-bridge.sh", "scripts/smoke-server.mjs"),
        ("bridge",),
    ),
    # Upstream's baseline and how to fetch it, which only porting reads.
    (("scripts/fetch-upstream.sh", "UPSTREAM_REF"), ()),
    # Finds cargo for the scripts, and its tests run in lint.
    (("scripts/cargo-path.sh",), ("lint",)),
    # What lint checks besides the crates, and the scripts' own tests, which lint runs.
    (
        (
            "scripts/base_commit.py",
            "scripts/check-colors.sh",
            "scripts/check-layers.py",
            "scripts/check-schema.py",
            "scripts/cargo_path.py",
            "scripts/crate_size.py",
            "scripts/hubs.txt",
            "scripts/layers-allowed.txt",
            "scripts/sizes-allowed.txt",
            "scripts/test_*.py",
            "scripts/wire_compat.py",
            "scripts/wire_schema.py",
            # What agents run before a push, and the hook that points them at it.
            "scripts/verify",
            "scripts/cargo-slot",
            "scripts/cargo_slot.py",
            "scripts/claude-cargo-guard.py",
            "scripts/seed-target.py",
            "scripts/measure-loop.py",
            ".claude/*",
        ),
        ("lint",),
    ),
    # The macOS release bundle runs on v* tags in release-macos.yml, not in ci.yml.
    (("scripts/bundle-macos.sh",), ()),
    # The release contract: lint runs test_release_workflow.py on the platform
    # table, the signing scripts and the version bump the Cut release workflow runs.
    (
        (
            ".github/release-platforms.json",
            "scripts/bump-version.sh",
            "scripts/sign-macos-release.sh",
            "scripts/sign-release-checksums.sh",
        ),
        ("lint",),
    ),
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


# A line Cut release's version bump changes in Cargo.toml or Cargo.lock.
VERSION_LINE = re.compile(r'([+-])version = "(1\.[0-9]{8}\.(?:0|[1-9][0-9]*))"')


def version_bump_only(paths, diff):
    """Whether a change touches only the workspace's release version: `paths` are
    Cargo.toml and Cargo.lock, and `diff`, their `git diff -U0`, changes only
    `version = "1.YYYYMMDD.N"` lines, every one from the same old version to the
    same new one."""
    if sorted(paths) != ["Cargo.lock", "Cargo.toml"]:
        return False
    old, new, removed, added = set(), set(), 0, 0
    header = False
    for line in diff.splitlines():
        # A file's header runs from `diff --git` to its first hunk, so a changed
        # line that happens to start with `---` is never taken for one.
        if line.startswith("diff --git "):
            header = True
            continue
        if line.startswith("@@"):
            header = False
            continue
        if header or not line.startswith(("+", "-")):
            continue
        match = VERSION_LINE.fullmatch(line)
        if match is None:
            return False
        if match[1] == "-":
            old.add(match[2])
            removed += 1
        else:
            new.add(match[2])
            added += 1
    return len(old) == 1 and len(new) == 1 and old != new and removed == added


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


def fetch_missing(commit):
    # The checkout is shallow, so a queue's base, which is not the head's
    # parent once several pull requests are queued, may need fetching.
    present = subprocess.run(
        ["git", "cat-file", "-e", f"{commit}^{{commit}}"], stderr=subprocess.DEVNULL
    )
    if present.returncode != 0:
        git("fetch", "--no-tags", "--depth=1", "origin", commit)


def changed_paths(base, head):
    for commit in (base, head):
        fetch_missing(commit)
    return git("diff", "--name-only", base, head, capture=True).splitlines()


def read_event():
    event_path = os.environ.get("GITHUB_EVENT_PATH")
    if not event_path:
        return {}
    with open(event_path, encoding="utf-8") as file:
        return json.load(file)


def jobs_for_event():
    event_name = os.environ.get("GITHUB_EVENT_NAME", "")
    commits = diff_range(event_name, read_event())
    if commits is None:
        print(f"{event_name or 'This event'} runs every job", file=sys.stderr)
        return set(JOBS)
    paths = changed_paths(*commits)
    print(f"Changed between {commits[0]} and {commits[1]}:", file=sys.stderr)
    for path in paths:
        print(f"  {path}", file=sys.stderr)
    if version_bump_only(paths, version_diff(*commits)):
        print("Only the release version changed; the release workflow tests it on its tag", file=sys.stderr)
        return set()
    return jobs_for_paths(paths)


def version_diff(base, head):
    return git("diff", "-U0", "--no-color", "--no-ext-diff", base, head, "--",
               "Cargo.toml", "Cargo.lock", capture=True)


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
