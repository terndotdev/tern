#!/usr/bin/env python3
"""Decides whether a try of a release's build or signing that has no result starts again.

It does when GitHub had no runner for it, up to three tries in all (docs/ci.md,
"Release workflow"). A build, test, signature or notarization that failed, a job
out of time, a run a person cancelled and an answer of GitHub's that leaves a doubt
start nothing.

It asks for the next try with `again=true` in the step's output, and otherwise
exits with 1. The run's summary says which, and why.

usage: STAGE=<build|sign> SYSTEM=<macOS|Linux|Windows> TRY=<1|2|3> scripts/release-retry.py
"""

import os
import sys
from pathlib import Path

# The scripts it imports would leave a __pycache__ in the tree, and CI runs it
# with -I, which leaves their folder out.
sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))

import missing_runner  # noqa: E402

# As many as the release workflows have jobs for.
TRIES = 3


def job_name(stage, system, number):
    """The name the workflows give a try. A build's says the system, since the builds of all
    three stand in one run and nothing in them knows the job that called them."""
    if stage == "build":
        return f"try {number} on {system}"
    if stage == "sign":
        return f"release-{system.lower()}" + ("" if number == 1 else f"-try-{number}")
    raise ValueError(f"STAGE is build or sign, not {stage!r}")


def main():
    env = os.environ
    stage, system, number, run = env["STAGE"], env["SYSTEM"], int(env["TRY"]), env["GITHUB_RUN_ID"]
    name = job_name(stage, system, number)
    doubt = missing_runner.doubt(env, name)
    again = doubt is None and number < TRIES
    if again:
        following = f"try {number + 1} of {TRIES}"
        said = f"GitHub had no {system} runner for it, so " + (
            f"{following} starts now. "
            if stage == "build"
            else f"{following} asks for an approval of its own now, as every job in the `release` "
            "environment does. Nothing was signed yet. "
        )
        said += (
            "GitHub marks the whole run as failed for that, even when a later try succeeds and "
            "the release goes out. If a later job fails, start that job alone, with "
            f"`gh run rerun {run} --job <its ID>`: `--failed` would start this one again as well."
        )
    elif doubt is None:
        undone = "built" if stage == "build" else "signed"
        said = (
            f"GitHub had no {system} runner for any of the {TRIES} tries, so nothing was {undone} "
            "for it. Once the run has ended, start over with "
            f"`gh run rerun {run} --failed`, which keeps what the other systems did."
        )
    else:
        said = (
            f"It has no result and is not started again, since {doubt}. Its job says what ended "
            "it, such as its time limit."
        )
    return missing_runner.report(env, name, said, again)


if __name__ == "__main__":
    sys.exit(main())
