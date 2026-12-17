"""Finds the commit a change is compared with, for the checks that look at what it changed."""

import importlib.util
import os
import subprocess
import sys

spec = importlib.util.spec_from_file_location(
    "ci_changes", os.path.join(os.path.dirname(os.path.abspath(__file__)), "ci-changes.py")
)
ci_changes = importlib.util.module_from_spec(spec)
spec.loader.exec_module(ci_changes)


def git(root, *args):
    return subprocess.run(
        ["git", *args], cwd=root, text=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE
    )


def find(root, unchecked):
    """The commit the change is compared with, or None when there is none.

    `unchecked` says what the caller then leaves to CI, as in "CI checks that ...".
    """
    event_name = os.environ.get("GITHUB_EVENT_NAME")
    if not event_name:
        result = git(root, "merge-base", "origin/main", "HEAD")
        if result.returncode != 0:
            print(
                f"Found no origin/main to compare with, so CI checks that {unchecked}. "
                "To check it here: git fetch origin main",
                file=sys.stderr,
            )
            return None
        return result.stdout.strip()
    commits = ci_changes.diff_range(event_name, ci_changes.read_event())
    if commits is None:
        return None  # A push to main, which the merge queue checked.
    ci_changes.fetch_missing(commits[0])
    return commits[0]
