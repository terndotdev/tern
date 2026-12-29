"""Whether GitHub gave a job up because it had no runner for it.

A job out of time and one a person cancelled end as `cancelled` too, so
scripts/ci-macos-retry.py and scripts/ci-benchmarks-retry.py read what GitHub
keeps of the job, and the reason it wrote on it, before they start one again.
"""

import json
import urllib.request

NOT_ACQUIRED = "The job was not acquired by Runner of type hosted even after multiple attempts"


def reader(repository, token):
    """What gets an endpoint of the repository from GitHub's API."""

    def get(path):
        request = urllib.request.Request(
            f"https://api.github.com/repos/{repository}/{path}",
            headers={
                "Accept": "application/vnd.github+json",
                "Authorization": f"Bearer {token}",
                "X-GitHub-Api-Version": "2022-11-28",
            },
        )
        with urllib.request.urlopen(request, timeout=10) as response:
            return json.load(response)

    return get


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
