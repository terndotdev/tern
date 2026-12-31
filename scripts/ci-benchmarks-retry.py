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

import http.client
import os
import sys
from pathlib import Path

# The scripts it imports would leave a __pycache__ in the tree, and CI runs it
# with -I, which leaves their folder out.
sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))

import github_api  # noqa: E402
import missing_runner  # noqa: E402

# As many as ci-benchmark-tries.yml has jobs for.
TRIES = 3


def had_no_runner(get, env, name):
    """Whether GitHub had no runner for the try of this name, in this attempt of the run.

    When another workflow called ci-benchmarks.yml, its job's name stands before this one.
    """
    attempt = f"actions/runs/{env['GITHUB_RUN_ID']}/attempts/{env['GITHUB_RUN_ATTEMPT']}"
    jobs = [
        job
        for job in get(f"{attempt}/jobs?per_page=100")["jobs"]
        if f" / {job['name']}".endswith(f" / {name}")
    ]
    if len(jobs) != 1:
        raise ValueError(f"the run has {len(jobs)} jobs named {name}")
    return missing_runner.gave_up(get, env["GITHUB_REPOSITORY"], jobs[0])


def main():
    env = os.environ
    system, number = env["SYSTEM"], int(env["TRY"])
    name = f"{env['CALL']} ({system}) / try {number}"
    try:
        get = github_api.reader(env["GITHUB_REPOSITORY"], env["GITHUB_TOKEN"])
        missed = had_no_runner(get, env, name)
        doubt = "GitHub does not say that it had no runner for it"
    except (OSError, http.client.HTTPException, ValueError, TypeError, KeyError) as error:
        missed = False
        doubt = f"why could not be read from GitHub ({error!r})"

    again = missed and number < TRIES
    if again:
        said = (
            f"GitHub had no {system} runner for it, so try {number + 1} of {TRIES} starts now. "
            "GitHub marks the whole run as failed for that, even when a later try succeeds: the "
            "mark of the last try is the one that counts."
        )
        with open(env["GITHUB_OUTPUT"], "a", encoding="utf-8") as output:
            print("again=true", file=output)
    elif missed:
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

    print(f"::{'warning' if again else 'error'} title={name}::{said}")
    # A blank line, or the summary would run two of them together.
    with open(env["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as summary:
        print(f"**{name}:** {said}\n", file=summary)
    return 0 if again else 1


if __name__ == "__main__":
    sys.exit(main())
