#!/usr/bin/env python3
"""Decides whether a try of CI: Benchmarks that has no result starts again.

It does when GitHub had no runner for it, up to three tries in all (docs/ci.md,
"CI: Benchmarks"). A benchmark that failed, a job out of time, a run a person
cancelled and an answer of GitHub's that leaves a doubt start nothing.

It asks for the next try with `again=true` in the step's output, and otherwise
exits with 1. The run's summary says which, and why.

CALL is the job of ci-benchmarks.yml the try belongs to, which has one for each SYSTEM.

usage: CALL=<compare|desktop> SYSTEM=<macOS|Linux|Windows> TRY=<1|2|3>
       scripts/ci-benchmarks-retry.py
"""

import os
import sys
from pathlib import Path

# The scripts it imports would leave a __pycache__ in the tree, and CI runs it
# with -I, which leaves their folder out.
sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))

import missing_runner  # noqa: E402

# As many as ci-benchmark-tries.yml has jobs for.
TRIES = 3


def main():
    env = os.environ
    system, number = env["SYSTEM"], int(env["TRY"])
    name = f"{env['CALL']} ({system}) / try {number}"
    doubt = missing_runner.doubt(env, name)
    again = doubt is None and number < TRIES
    if again:
        said = (
            f"GitHub had no {system} runner for it, so try {number + 1} of {TRIES} starts now. "
            "GitHub marks the whole run as failed for that, even when a later try succeeds: the "
            "mark of the last try is the one that counts."
        )
    elif doubt is None:
        said = (
            f"GitHub had no {system} runner for any of the {TRIES} tries, so nothing was measured. "
            "Start over later, with the same two commits: "
            f"gh run rerun {env['GITHUB_RUN_ID']} --failed"
        )
    else:
        said = (
            f"It has no result and is not started again, since {doubt}. Its job says what ended "
            "it, such as its time limit."
        )

    return missing_runner.report(env, name, said, again)


if __name__ == "__main__":
    sys.exit(main())
