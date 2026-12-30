"""Whether GitHub gave a job up because it had no runner for it.

A job out of time and one a person cancelled end as `cancelled` too, so
scripts/ci-macos-retry.py and scripts/ci-benchmarks-retry.py read what GitHub
keeps of the job, and the reason it wrote on it, before they start one again. The
scripts that say what the benchmarks showed read why one has no result the same way.
"""

import re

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


def last_try(jobs, part, system):
    """The last try of a part of CI: Benchmarks on a system that was not skipped, out of a run's
    jobs as the API lists them, or None. `part` is the job of ci-benchmarks.yml it belongs to."""
    ran = {}
    for job in jobs:
        called = re.search(rf"(?:^| / ){part} \({system}\) / try (\d)$", job["name"])
        if called and job["conclusion"] != "skipped":
            ran[int(called[1])] = job
    return ran[max(ran)] if ran else None
