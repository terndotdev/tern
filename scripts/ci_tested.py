"""Finds the run of CI that already passed on exactly what a merge queue entry holds,
so that the entry's jobs need not run a second time (docs/ci.md, "Code CI already
passed on").

Exactly means the same tree on the same base tree. CI tests a pull request on GitHub's
merge commit of its head and `main`, and an entry on the pull request squashed onto its
base, so the commits always differ, and the trees are the same only when nothing else
came in between.

Which merge commit a run tested is in what GitHub's API says of the run: ci.yml calls
ci-macos.yml from its own commit (`uses: ./...`), and `referenced_workflows` names the
commit a called workflow was taken from, also when its job is skipped. GitHub writes
it, so no job has to record anything, and the pull request's code cannot. GitHub's docs
name the field without saying what it holds, so nothing here takes it for granted: once
it is gone or looks different, no run is found.

The answer to every doubt is that there is no such run, and then all of the entry's jobs
run. Nothing here fails, and nothing waits longer than `SECONDS`.
"""

import os
import queue
import re
import subprocess
import sys
import threading
import time
import urllib.error
from datetime import datetime, timedelta, timezone

import github_api

# How long all of it may take, for Git and every request together.
SECONDS = 8

# The runners' images and the tools they install change, so an older result says too little.
OLDEST = timedelta(days=1)

WORKFLOW = ".github/workflows/ci.yml"
CALLED = ".github/workflows/ci-macos.yml"

# What CI itself is made of. The queue is the first to run a change to it as a queue entry,
# so its pull request has not shown that this works. The lists in scripts/ are data the
# checks read, the same for every event.
CI_ITSELF = (":(top).github", ":(top)scripts", ":(top,exclude)scripts/*.txt")

SHA = re.compile(r"[0-9a-f]{40}")
QUEUE_BRANCH = re.compile(r"gh-readonly-queue/main/pr-([1-9][0-9]*)-([0-9a-f]{40})")


class Doubt(Exception):
    """Why no earlier run counts, in words for the log and the summary."""


class Entry:
    """What a queue entry holds: its pull request's number, and the trees of its commit
    and of the commit it is built on. `left` says how many seconds Git may still take."""

    def __init__(self, group, left):
        head = group["head_sha"]
        named = QUEUE_BRANCH.fullmatch(group["head_ref"].removeprefix("refs/heads/"))
        # The commit's own first parent, which a checkout that is too shallow does not have.
        self.base = read(left, "rev-parse", "--verify", f"{head}^1")
        if named is None or not self.base == named[2] == group["base_sha"]:
            raise Doubt("the entry is not one pull request on the commit its branch names")
        self.number = int(named[1])
        self.tree = read(left, "rev-parse", "--verify", f"{head}^{{tree}}")
        self.base_tree = read(left, "rev-parse", "--verify", f"{self.base}^{{tree}}")
        changed = git(left, "diff", "--quiet", self.base, head, "--", *CI_ITSELF)
        if changed.returncode == 1:
            raise Doubt("it changes CI itself (`.github/` or `scripts/`)")
        if changed.returncode != 0:
            raise Doubt("Git could not compare it with its base")


def git(left, *args):
    return subprocess.run(
        ["git", *args],
        text=True,
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
        timeout=left(),
    )


def read(left, *args):
    result = git(left, *args)
    if result.returncode != 0:
        raise Doubt("Git could not read the entry's commit and its base")
    return result.stdout.strip()


def called_from(run, repository, number):
    """The merge commit a pull request's run tested, when it ran for this pull request.

    A pull request can change ci.yml in one push and take that back in the next, and name
    any commit in between: `uses: <repository>/.github/workflows/ci-macos.yml@<ref>`. Three
    things tell what GitHub fills in for `./` from that, and each stops what the others let
    through:

    - The path ends in the commit. A call that names a branch, or this pull request's own
      merge ref, ends in that name instead. GitHub may look a name up again when the whole
      run is started again, so its commit can be newer than the one that was tested.
    - The ref is the pull request's merge ref. A call that names a commit has none.
    - The commit's second parent is the run's head, which `tested_same` checks. It ties the
      record to the push that ran, whatever the call names.
    """
    calls = run["referenced_workflows"]
    found = [call for call in calls if call["path"].split("@")[0].endswith(f"/{CALLED}")]
    if len(found) != 1:
        return None
    (call,) = found
    sha = call["sha"]
    if not SHA.fullmatch(sha) or any(other["sha"] != sha for other in calls):
        return None
    if call["path"] != f"{repository}/{CALLED}@{sha}":
        return None
    return sha if call.get("ref") == f"refs/pull/{number}/merge" else None


def tested_commit(run, env, number):
    """The commit `run` tested and the parents it has to have after its base, or None when
    the run is not this pull request's."""
    if run["event"] == "merge_group":
        named = QUEUE_BRANCH.fullmatch(run["head_branch"])
        return (run["head_sha"], []) if named and int(named[1]) == number else None
    # A fork's pull request runs everything in the queue. Its run could be told from a
    # made-up one all the same, but none was ever there to show it on.
    home = (run["head_repository"] or {}).get("id")
    if run["event"] != "pull_request" or home != int(env["GITHUB_REPOSITORY_ID"]):
        return None
    sha = called_from(run, env["GITHUB_REPOSITORY"], number)
    return (sha, [run["head_sha"]]) if sha else None


def tested_same(get, entry, sha, others):
    """Whether the commit `sha` holds the entry's tree on the entry's base tree, with
    `others` as its parents after the base."""
    commit = get(f"git/commits/{sha}")
    base, *rest = [parent["sha"] for parent in commit["parents"]]
    if commit["sha"] != sha or rest != others or commit["tree"]["sha"] != entry.tree:
        return False
    return base == entry.base or get(f"git/commits/{base}")["tree"]["sha"] == entry.base_tree


def ran(get, run_id, jobs):
    """Whether each of `jobs` ran and passed in the run's latest attempt. A run that relied
    on an earlier one skipped them, so a result never grows older by being passed on."""
    listed = get(f"actions/runs/{run_id}/jobs?filter=latest&per_page=100")
    if listed["total_count"] != len(listed["jobs"]):
        return False
    ended = {}
    for job in listed["jobs"]:
        ended.setdefault(job["name"], set()).add(job["conclusion"])
    return all(ended.get(job) == {"success"} for job in jobs)


def search(get, env, entry, jobs, now):
    """The id of the run that passed `jobs` on what `entry` holds. Raises `Doubt` when there
    is none."""
    since = (now - OLDEST).strftime("%Y-%m-%dT%H:%M:%SZ")
    skipped = False
    # An entry is tested twice in the queue as well, when it left the queue and came back.
    for event in ("pull_request", "merge_group"):
        # The newest hundred. On a day with more, an older one is not found.
        listed = get(
            f"actions/workflows/ci.yml/runs?event={event}&status=success"
            f"&created=%3E%3D{since}&exclude_pull_requests=true&per_page=100"
        )
        for run in listed["workflow_runs"]:
            if (
                run["path"] != WORKFLOW
                or run["status"] != "completed"
                or run["conclusion"] != "success"
                # Not the start of the latest attempt: that keeps the jobs that passed before.
                or datetime.fromisoformat(run["created_at"]) < now - OLDEST
            ):
                continue
            tested = tested_commit(run, env, entry.number)
            if tested is None or not tested_same(get, entry, *tested):
                continue
            if ran(get, run["id"], jobs):
                return int(run["id"])
            skipped = True
    if skipped:
        raise Doubt("the run that passed on this code did not run all of its jobs")
    raise Doubt("no run of CI passed on this code in the last day")


def within(seconds, work):
    """What `work` returns or raises, or a `TimeoutError` once `seconds` have passed. `work`
    gets a function that says how many of them are left.

    A request's own time limit is not enough: it starts again with every packet, and does not
    cover looking up GitHub's address. So `work` runs on a thread that is left behind, and
    that does not keep the program from ending.
    """
    ends = time.monotonic() + seconds
    answers = queue.SimpleQueue()

    def left():
        rest = ends - time.monotonic()
        if rest <= 0:
            raise TimeoutError
        return rest

    def run():
        try:
            answers.put((work(left), None))
        # Whatever it is, it is raised again below.
        except Exception as error:
            answers.put((None, error))

    threading.Thread(target=run, daemon=True).start()
    try:
        answer, error = answers.get(timeout=seconds)
    except queue.Empty:
        raise TimeoutError from None
    if error is not None:
        raise error
    return answer


def find(event, jobs, env, seconds=SECONDS):
    """The id of the run whose result stands for the entry's `jobs`. Raises `Doubt`."""
    if not env.get("GITHUB_TOKEN"):
        raise Doubt("there is no token to ask GitHub with")
    try:

        def work(left):
            entry = Entry(event["merge_group"], left)
            get = github_api.reader(env["GITHUB_REPOSITORY"], env["GITHUB_TOKEN"], left)
            return search(get, env, entry, jobs, datetime.now(timezone.utc))

        return within(seconds, work)
    except Doubt:
        raise
    except (TimeoutError, subprocess.TimeoutExpired):
        raise Doubt(f"looking for an earlier run took over {seconds} seconds") from None
    except urllib.error.HTTPError as error:
        raise Doubt(f"GitHub answered with HTTP {error.code}") from None
    # An answer can be wrong in any way, and none may fail the entry. Only the kind of the
    # error is told: its text can hold part of the answer.
    except Exception as error:
        raise Doubt(f"what Git and GitHub say could not be read ({type(error).__name__})") from None


def passed(event, jobs, env=os.environ):
    """Whether an earlier run stands for the entry's `jobs`, which it says in the log and on
    the run's summary, with a link to that run."""
    run = None
    try:
        run = find(event, jobs, env)
        link = f"https://github.com/{env['GITHUB_REPOSITORY']}/actions/runs/{run}"
        said = f"CI already passed on exactly this code in {link}, so its jobs are skipped."
    except Doubt as doubt:
        said = f"All of the jobs this entry needs run: {doubt}."
    print(said, file=sys.stderr)
    try:
        with open(env["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as summary:
            print(f"{said}\n", file=summary)
    except (KeyError, OSError):
        print("The run's summary could not be written.", file=sys.stderr)
    return run is not None
