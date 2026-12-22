#!/usr/bin/env python3
"""Decide whether a live merge group can try macOS once more."""

import json
import os
import re
import sys
import urllib.request
from pathlib import Path


SHA = re.compile(r"[0-9a-f]{40}")
QUEUE_REF = re.compile(r"refs/heads/gh-readonly-queue/main/pr-([1-9][0-9]*)-([0-9a-f]{40})")
NOT_ACQUIRED = "The job was not acquired by Runner of type hosted even after multiple attempts"


def merge_group(env, event):
    if env["GITHUB_EVENT_NAME"] != "merge_group" or env["GITHUB_RUN_ATTEMPT"] != "1":
        return None
    group = event["merge_group"]
    ref = group["head_ref"]
    head = group["head_sha"]
    base = group["base_sha"]
    match = QUEUE_REF.fullmatch(ref)
    if (
        event["action"] != "checks_requested"
        or str(event["repository"]["id"]) != env["GITHUB_REPOSITORY_ID"]
        or group["base_ref"] != "refs/heads/main"
        or ref != env["GITHUB_REF"]
        or head != env["GITHUB_SHA"]
        or not SHA.fullmatch(head)
        or not match
        or base != match[2]
    ):
        return None
    return ref, head, base, int(match[1])


def current_pull_head(get, env, group):
    ref, head, base, pull_number = group
    repo_id = int(env["GITHUB_REPOSITORY_ID"])
    pull = get(f"pulls/{pull_number}")
    if (
        pull["number"] != pull_number
        or pull["state"] != "open"
        or pull["draft"] is not False
        or (pull["head"]["repo"] or {}).get("id") != repo_id
        or (pull["base"]["repo"] or {}).get("id") != repo_id
        or pull["base"]["ref"] != "main"
    ):
        return None

    # A single squash on the group's base holds this pull request alone. The
    # pull request's own base.sha says nothing here: GitHub leaves it behind
    # when main moves.
    commit = get(f"git/commits/{head}")
    if commit["sha"] != head or [parent["sha"] for parent in commit["parents"]] != [base]:
        return None
    live = get(f"git/ref/{ref.removeprefix('refs/')}")
    if live["ref"] != ref or live["object"]["type"] != "commit" or live["object"]["sha"] != head:
        return None
    pull_head = pull["head"]["sha"]
    return pull_head if SHA.fullmatch(pull_head) else None


def unacquired_job(get, env, group):
    ref, head, _, _ = group
    run_id = int(env["GITHUB_RUN_ID"])
    jobs = get(f"actions/runs/{run_id}/attempts/1/jobs?per_page=100")
    if jobs["total_count"] != len(jobs["jobs"]):
        return None
    macos_jobs = [job for job in jobs["jobs"] if job["name"] == "macos / macos"]
    if len(macos_jobs) != 1:
        return None
    macos = macos_jobs[0]
    if (
        macos["status"] != "completed"
        or macos["conclusion"] != "cancelled"
        or macos["run_id"] != run_id
        or macos["run_attempt"] != 1
        or macos["head_sha"] != head
        or macos["head_branch"] != ref.removeprefix("refs/heads/")
        or macos["labels"] != ["macos-latest"]
        or macos["runner_id"] != 0
        or macos["runner_name"] != ""
        or macos["steps"] != []
        or any(
            job["conclusion"] not in (None, "success", "skipped")
            for job in jobs["jobs"] if job is not macos
        )
    ):
        return None
    job_id = macos["id"]
    if type(job_id) is not int or job_id < 1:
        return None
    if macos["check_run_url"] != (
        f"https://api.github.com/repos/{env['GITHUB_REPOSITORY']}/check-runs/{job_id}"
    ):
        return None
    annotations = get(f"check-runs/{job_id}/annotations?per_page=100")
    if len(annotations) >= 100:
        return None
    problems = [item for item in annotations if item["annotation_level"] != "notice"]
    if (
        len(problems) == 1
        and problems[0]["annotation_level"] == "failure"
        and problems[0]["path"] == ".github"
        and problems[0]["message"] == NOT_ACQUIRED
    ):
        return job_id
    return None


def retry_job(get, env, group):
    expected = env["ORIGINAL_PULL_HEAD"]
    if not SHA.fullmatch(expected):
        return None
    job_id = unacquired_job(get, env, group)
    if job_id is None:
        return None

    # The other required status must have passed for this CI run's commit.
    run_url = f"https://github.com/{env['GITHUB_REPOSITORY']}/actions/runs/{env['GITHUB_RUN_ID']}"
    statuses = get(f"commits/{group[1]}/statuses?per_page=100")
    review = next(
        (status for status in statuses if status["context"] == "codex-review"
         and (status["creator"] or {}).get("login") == "github-actions[bot]"),
        {},
    )
    if review.get("state") != "success" or review.get("target_url") != run_url:
        return None

    # An entry behind others starts on a base main does not have yet. Leave it
    # alone until they have merged, since the queue rebuilds it if they fail.
    main = get("git/ref/heads/main")
    if main["object"]["sha"] != group[2]:
        return None
    return job_id if current_pull_head(get, env, group) == expected else None


def main():
    (mode,) = sys.argv[1:]
    env = os.environ
    repo = env["GITHUB_REPOSITORY"]
    if not re.fullmatch(r"[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+", repo):
        return

    def get(path):
        request = urllib.request.Request(
            f"https://api.github.com/repos/{repo}/{path}",
            headers={
                "Accept": "application/vnd.github+json",
                "Authorization": f"Bearer {env['GITHUB_TOKEN']}",
                "X-GitHub-Api-Version": "2022-11-28",
            },
        )
        with urllib.request.urlopen(request, timeout=10) as response:
            return json.load(response)

    try:
        group = merge_group(env, json.loads(Path(env["GITHUB_EVENT_PATH"]).read_text()))
        if group is None:
            return
        if mode == "snapshot":
            head = current_pull_head(get, env, group)
            if head:
                print(f"pull-head={head}")
        elif mode == "retry":
            job_id = retry_job(get, env, group)
            if job_id is not None:
                print(f"job-id={job_id}")
    except (OSError, ValueError, TypeError, KeyError):
        print("Could not verify macOS retry eligibility from GitHub.", file=sys.stderr)


if __name__ == "__main__":
    main()
