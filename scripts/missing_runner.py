"""Whether GitHub gave a job up because it had no runner for it.

A job out of time and one a person cancelled end as `cancelled` too, so
scripts/ci-macos-retry.py, scripts/ci-benchmarks-retry.py and
scripts/release-retry.py read what GitHub keeps of the job, and the reason it wrote
on it, before they start one again. The scripts that say what the benchmarks showed
read why one has no result the same way.
"""

import http.client
import re

import github_api

NOT_ACQUIRED = "The job was not acquired by Runner of type hosted even after multiple attempts"


def gave_up(get, repository, job):
    """Whether GitHub gave up on `job`, as the API lists it, for want of a runner.

    False also when its answer leaves a doubt.
    """
    if (
        job["status"] != "completed"
        or job["conclusion"] != "cancelled"
        or job["runner_id"] != 0
        or job["runner_name"] != ""
        or job["steps"] != []
    ):
        return False
    job_id = job["id"]
    if type(job_id) is not int or job_id < 1:
        return False
    if job["check_run_url"] != f"https://api.github.com/repos/{repository}/check-runs/{job_id}":
        return False
    annotations = get(f"check-runs/{job_id}/annotations?per_page=100")
    if len(annotations) >= 100:
        return False
    problems = [item for item in annotations if item["annotation_level"] != "notice"]
    return (
        len(problems) == 1
        and problems[0]["annotation_level"] == "failure"
        and problems[0]["path"] == ".github"
        and problems[0]["message"] == NOT_ACQUIRED
    )


def had_no_runner(get, env, name):
    """Whether GitHub had no runner for the job of this name, in this attempt of the run.

    When a workflow was called, the name of the job that called it stands before this one.
    """
    attempt = f"actions/runs/{env['GITHUB_RUN_ID']}/attempts/{env['GITHUB_RUN_ATTEMPT']}"
    jobs = [
        job
        for job in get(f"{attempt}/jobs?per_page=100")["jobs"]
        if f" / {job['name']}".endswith(f" / {name}")
    ]
    if len(jobs) != 1:
        raise ValueError(f"the run has {len(jobs)} jobs named {name}")
    return gave_up(get, env["GITHUB_REPOSITORY"], jobs[0])


def doubt(env, name):
    """Why the job of this name is not known to have ended for want of a runner, or None when it
    did. An answer of GitHub's that fails or makes no sense is a doubt too."""
    try:
        get = github_api.reader(env["GITHUB_REPOSITORY"], env["GITHUB_TOKEN"])
        if had_no_runner(get, env, name):
            return None
        return "GitHub does not say that it had no runner for it"
    except (OSError, http.client.HTTPException, ValueError, TypeError, KeyError) as error:
        return f"why could not be read from GitHub ({error!r})"


def report(env, name, said, again):
    """Says on the run and in its summary what became of a try, and asks for the next one with
    `again=true` in the step's output. Returns the step's exit code."""
    if again:
        with open(env["GITHUB_OUTPUT"], "a", encoding="utf-8") as output:
            print("again=true", file=output)
    print(f"::{'warning' if again else 'error'} title={name}::{said}")
    # A blank line, or the summary would run two of them together.
    with open(env["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as summary:
        print(f"**{name}:** {said}\n", file=summary)
    return 0 if again else 1


def last_try(jobs, part, system):
    """The last try of a part of CI: Benchmarks on a system that was not skipped, out of a run's
    jobs as the API lists them, or None. `part` is the job of ci-benchmarks.yml it belongs to."""
    ran = {}
    for job in jobs:
        called = re.search(rf"(?:^| / ){part} \({system}\) / try (\d)$", job["name"])
        if called and job["conclusion"] != "skipped":
            ran[int(called[1])] = job
    return ran[max(ran)] if ran else None
