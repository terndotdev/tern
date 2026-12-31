#!/usr/bin/env python3
"""Keeps the history of what the benchmarks measured on `main`, a system by itself, and
opens an issue for a count that rose (docs/performance.md, "The history of main").

.github/workflows/ci-benchmark-history.yml runs it several times a day, from `main` alone:

  plan      reads the history and says what is to be measured now: `main`, once a day and only
            when it changed, against the accepted release; what GitHub had no runner for
            earlier that day; and the commits a count seems to have risen between, once more.
  record    takes in what the run measured, and opens or updates the issue of each rise that
            was confirmed.

The history is a commit under refs/benchmarks/history, which no branch list shows and no
clone fetches. It holds README.md to read, state.json, and the points of each month for each
system. To read it:

  git fetch origin refs/benchmarks/history && git show FETCH_HEAD:README.md

usage: GITHUB_REPOSITORY=<owner/name> GITHUB_TOKEN=<token> GITHUB_OUTPUT=<file> \\
       GITHUB_STEP_SUMMARY=<file> [BASELINE=<release> REASON=<text>] \\
       scripts/benchmark_history.py plan
       ... PLAN=<what plan wrote> GITHUB_RUN_ID=<id> scripts/benchmark_history.py record <folder>
"""

import argparse
import datetime
import glob
import hashlib
import http.client
import json
import os
import re
import subprocess
import sys
import tempfile
import time
import urllib.error

# The scripts it imports would leave a __pycache__ in the tree, and CI runs it with -I,
# which leaves their folder out.
sys.dont_write_bytecode = True
ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, os.path.join(ROOT, "scripts"))

import benchmark  # noqa: E402
import benchmark_history_pages as pages  # noqa: E402
import benchmark_history_state as state  # noqa: E402
import benchmark_report  # noqa: E402
import github_api  # noqa: E402
import missing_runner  # noqa: E402

REF = "refs/benchmarks/history"
PAGE = "README.md"
# What the artifact with the results of each part is called, before the system's name.
ARTIFACTS = {state.COMPARE: "benchmarks-", state.DESKTOP: "benchmarks-desktop-"}
# How many runs a day may ask for a runner for one leg, each of which tries three times.
RUNS_A_DAY = 3
RELEASE = re.compile(r"v1\.\d{8}\.\d+")
# How often a change is tried on the newest history, when others move it meanwhile.
PUSHES = 5
# How long one git command may take. The slowest, a push or a fetch, takes a few seconds.
GIT_SECONDS = 60
# Seconds before each further try when GitHub does not answer.
WAITS = (10, 60)
# GitHub asks for a second between two things that are written.
PAUSE = 1
AUTHOR = "github-actions[bot]"
EMAIL = "41898282+github-actions[bot]@users.noreply.github.com"

GITHUB_ERRORS = (OSError, http.client.HTTPException, ValueError, TypeError, KeyError)


class Problem(Exception):
    """Why this cannot go on, for the person who reads the log."""


class Other(benchmark_report.Refused):
    """The results are of other commits, so they are not what the leg left."""


# --- The ref ----------------------------------------------------------------


class Store:
    """The ref with the history, in the repository `remote` names."""

    def __init__(self, root=ROOT, remote="origin"):
        self.root, self.remote = root, remote

    def git(self, *args, env=None):
        try:
            # It also ends the programs git started, which a stalled connection hangs in.
            code, output, errors = benchmark.seed_target.finish(
                ["git", *args],
                GIT_SECONDS,
                cwd=self.root,
                # Nobody is there to answer when a server asks for a password.
                env={**os.environ, "GIT_TERMINAL_PROMPT": "0", **(env or {})},
                stdin=subprocess.DEVNULL,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                encoding="utf-8",
            )
        except benchmark.Problem as problem:
            raise Problem(str(problem)) from None
        if code != 0:
            raise Problem(f"git {args[0]} failed: {errors.strip()}")
        return output

    def tip(self):
        """The commit the ref is at, fetched, or None before the first."""
        found = self.git("ls-remote", self.remote, REF).split()
        if not found:
            return None
        self.git("fetch", "--quiet", "--no-tags", self.remote, REF)
        return self.git("rev-parse", "FETCH_HEAD").strip()

    def reader(self, tip):
        """What gives the text of a file of that commit, or None when it has none."""
        there = set(self.git("ls-tree", "-r", "--name-only", tip).splitlines()) if tip else ()

        def read(path):
            return self.git("cat-file", "blob", f"{tip}:{path}") if path in there else None

        return read

    def push(self, tip, files, message):
        """Commits the files on top of `tip` and moves the ref there. Returns the commit, or
        None when someone else moved the ref meanwhile."""
        with tempfile.TemporaryDirectory(prefix="tern-history-") as scratch:
            env = {
                "GIT_INDEX_FILE": os.path.join(scratch, "index"),
                **{f"GIT_{role}_NAME": AUTHOR for role in ("AUTHOR", "COMMITTER")},
                **{f"GIT_{role}_EMAIL": EMAIL for role in ("AUTHOR", "COMMITTER")},
            }
            self.git("read-tree", *([tip] if tip else ["--empty"]), env=env)
            for path, text in files.items():
                kept = os.path.join(scratch, "file")
                with open(kept, "w", encoding="utf-8", newline="") as file:
                    file.write(text)
                blob = self.git("hash-object", "-w", "--no-filters", kept).strip()
                self.git("update-index", "--add", "--cacheinfo", f"100644,{blob},{path}", env=env)
            tree = self.git("write-tree", env=env).strip()
            parent = ("-p", tip) if tip else ()
            commit = self.git("commit-tree", tree, *parent, "-m", message, env=env).strip()
        try:
            # The remote takes it only while the ref is still at `tip`.
            lease = f"--force-with-lease={REF}:{tip or ''}"
            self.git("push", "--quiet", lease, self.remote, f"{commit}:{REF}")
        except Problem:
            # Also when the push arrived and only its answer did not. What it added is then
            # found there, and nothing is added twice.
            if self.tip() == tip:
                raise
            return None
        return commit


def publish(store, repository, change, message):
    """Makes `change` on the newest history and pushes it, again when another one came in
    between. Returns the commit with the history, and what `change` returned."""
    for _ in range(PUSHES):
        tip = store.tip()
        history = state.History(store.reader(tip))
        result = change(history)
        files = history.changed()
        if not files:
            return tip, result
        files[PAGE] = pages.page(history, repository)
        commit = store.push(tip, files, message)
        if commit:
            return commit, result
    raise Problem(f"{REF} moved each of the {PUSHES} times this was to be added. Run it again")


# --- What to measure --------------------------------------------------------


def plan(history, day, head, baseline):
    """The legs to measure now, each a system, a part and two commits.

    `head` is the newest commit of `main` with its position, the number of commits up to it.
    A run has one leg at most for each system and part, since its artifacts and its jobs are
    named by them.
    """
    legs = []
    for system in state.SYSTEMS:
        kept = history.system(system)
        wanted = {}
        for part in state.PARTS:
            commit = due(kept["parts"].get(part), day, head, baseline["commit"])
            if commit:
                wanted[part] = comparison(state.DAY, commit, baseline["commit"])
        # The day's own result comes first. A check waits for a run that has none to get.
        if kept["checks"] and state.COMPARE not in wanted:
            check = kept["checks"][0]
            later = {"commit": check["to"], "position": check["to_position"]}
            wanted[state.COMPARE] = comparison(state.CHECK, later, check["from"])
        legs += [{**wanted[part], "system": system, "part": part} for part in sorted(wanted)]
    return legs


def comparison(purpose, commit, reference):
    return {"purpose": purpose, **commit, "reference": reference}


def due(last, day, head, reference):
    """The commit a leg is to measure beside the release now, or None."""
    if last is None:
        return head
    if last["day"] == day and last["reference"] == reference:
        # The day has its commit. It is measured again only for want of a runner.
        if last["outcome"] == state.MISSED and len(last["runs"]) < RUNS_A_DAY:
            return {field: last[field] for field in ("commit", "position")}
        return None
    ahead = head["position"] - last["position"]
    # Another release has to be measured beside it, also when `main` did not change.
    unknown = last["outcome"] == state.MISSED or last["reference"] != reference
    return head if ahead > 0 or (ahead == 0 and unknown) else None


def calls(legs):
    """The calls of ci-benchmarks.yml that measure the legs. They go one after another, and
    the systems of one side by side, so those that measure the same share one."""
    wanted = {}
    for leg in legs:
        system = wanted.setdefault((leg["commit"], leg["reference"]), {})
        system.setdefault(leg["system"], set()).add(leg["part"])
    found = []
    for (candidate, reference), systems in wanted.items():
        first = next(iter(systems.values()))
        if len(systems) == len(state.SYSTEMS) and all(parts == first for parts in systems.values()):
            systems = {"all": first}
        for system, parts in systems.items():
            desktop = "with" if len(parts) == 2 else "only" if state.DESKTOP in parts else "without"
            found.append(
                {
                    "system": system,
                    "candidate": candidate,
                    "reference": reference,
                    "desktop": desktop,
                }
            )
    return found


def accepted(store, get, history, day, env):
    """The release to compare with: the one asked for, the one accepted before, or for a new
    history the latest."""
    asked, reason = (env.get(name, "").strip() for name in ("BASELINE", "REASON"))
    if not asked and history.baseline:
        return None
    if asked:
        if not RELEASE.fullmatch(asked):
            raise Problem(f"{asked!r} is no release of tern, such as v1.20261231.0")
        if not reason:
            raise Problem("Say why the release is accepted. The history keeps the reason")
        release = again(lambda: get(f"releases/tags/{asked}")["tag_name"])
    else:
        release = again(lambda: get("releases/latest")["tag_name"])
        reason = "it was the latest release when the history began"
    commit = store.git("rev-parse", "--verify", f"refs/tags/{release}^{{commit}}").strip()
    try:
        store.git("merge-base", "--is-ancestor", commit, "HEAD")
    except Problem:
        raise Problem(f"{release} is not on main, so it cannot be compared with it") from None
    return {
        "release": release,
        "commit": commit,
        # One line, and nothing in it that Markdown takes for a table or a comment.
        "reason": re.sub(r"[|<>\s]+", " ", reason).strip().rstrip("."),
        "day": day,
        "run": env["GITHUB_RUN_ID"],
    }


def position(store, commit):
    """How many commits `main` has up to this one, which says which of two is later: a pull
    request is always squashed into one."""
    return int(store.git("rev-list", "--count", commit))


def make_plan(store, get, env):
    day = today()
    history = state.History(store.reader(store.tip()))
    head = {"commit": store.git("rev-parse", "HEAD").strip()}
    head["position"] = position(store, head["commit"])
    baseline = accepted(store, get, history, day, env)
    legs = plan(history, day, head, baseline or history.baseline)
    unsaid = next(unreported(history, env["GITHUB_REPOSITORY"]), None)
    made = {"day": day, "baseline": baseline, "legs": legs}
    with open(env["GITHUB_OUTPUT"], "a", encoding="utf-8") as output:
        print(f"plan={json.dumps(made)}", file=output)
        print(f"calls={json.dumps(calls(legs))}", file=output)
        print(f"due={json.dumps(bool(legs or baseline or unsaid))}", file=output)
    lines = [
        f"- {leg['system']}, {leg['part']}, for a {leg['purpose']}: "
        f"{state.short(leg['commit'])} against {state.short(leg['reference'])}"
        for leg in legs
    ]
    return "\n".join(["## To measure", "", *(lines or ["Nothing is due."])]) + "\n"


def today():
    """The day in UTC. All runs of one are on the same day in Korea too."""
    return datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%d")


# --- What was measured ------------------------------------------------------


def result(folder, leg):
    """What the turns kept in `folder` say of the leg's commit, beside its reference."""
    turns = {
        side: sorted(glob.glob(os.path.join(glob.escape(folder), f"*-{side}.json")))
        for side in ("candidate", "reference")
    }
    if len(turns["candidate"]) < 2:
        raise benchmark_report.Refused("it ended before the commit was measured twice")
    now = benchmark_report.read("candidate", turns["candidate"])
    if now[0].commit != leg["commit"] or any(run.uncommitted for run in now):
        raise Other(f"it measured {now[0].commit}, not the commit it was to")
    # Beside itself, a build shows every number it has, also one the release has no match for.
    alone, missing = benchmark_report.compare_all(now, now)
    beside = {}
    if turns["reference"]:
        before = benchmark_report.read("reference", turns["reference"])
        if before[0].commit != leg["reference"]:
            raise Other(f"it compared with {before[0].commit}, not the commit it was to")
        changes, _ = benchmark_report.compare_all(before, now)
        beside = {(change.benchmark, change.workload): change for change in changes}
    if not alone:
        raise benchmark_report.Refused("none of its benchmarks was valid: " + missing[0][1])
    first = now[0].on
    return {
        "on": {field: value for field, value in first.items() if value is not None},
        "toolchain": f"{now[0].rustc}, Node {now[0].node}",
        # The image moves to a new version each week, and the processor differs from day to
        # day. Every number is compared on one runner, so neither starts a series.
        "runner": f"{(first['runner_image'] or 'no image').split(' ')[0]} {first['arch']}",
        "numbers": {
            f"{change.benchmark} {change.workload}": list(
                number(change, beside.get((change.benchmark, change.workload)), now[0])
            )
            for change in alone
        },
        "missing": {name: " ".join(reason.split()) for name, reason in missing},
    }


def number(alone, beside, run):
    built = run.measured[alone.benchmark]
    same = {
        "build": [built.get(field) for field in benchmark_report.BUILD],
        "flags": run.flags,
        "work": [alone.work.get(field) for field in benchmark_report.WORK],
    }
    digest = hashlib.sha256(json.dumps(same, sort_keys=True).encode()).hexdigest()
    return state.Number(
        value=round(alone.candidate.median, 3),
        reference=round(beside.reference.median, 3) if beside else None,
        noise=round((beside or alone).noisier.noise, 3),
        assessment=beside.assessment().strip("*") if beside else state.NOT_COMPARED,
        table=alone.table,
        work=digest[:8],
        own=round(alone.candidate.noise, 3),
    )


def why_none(get, env, leg):
    """What came of a leg that left no results, and why, as far as GitHub says."""
    attempt = f"runs/{env['GITHUB_RUN_ID']}/attempts/{env['GITHUB_RUN_ATTEMPT']}"
    jobs = get(f"actions/{attempt}/jobs?per_page=100")["jobs"]
    tried = missing_runner.last_try(jobs, leg["part"], leg["system"])
    if tried is None:
        return state.MISSED, "it did not start"
    if missing_runner.gave_up(get, env["GITHUB_REPOSITORY"], tried):
        return state.MISSED, "GitHub had no runner for it"
    return state.FAILED, "its job ended without a result"


def gather(folder, legs, get, env):
    """The point of each leg."""
    points = []
    for leg in legs:
        point = {field: leg[field] for field in ("part", "purpose", "commit", "position")}
        point.update(reference=leg["reference"], run=env["GITHUB_RUN_ID"], why=None)
        kept = os.path.join(folder, ARTIFACTS[leg["part"]] + leg["system"], "results")
        try:
            if not os.path.isdir(kept):
                raise Other("it left none")
            point.update(outcome=state.MEASURED, **result(kept, leg))
        except Other:
            # A run that was started again also has what its first attempt left, which may have
            # had other commits to measure.
            try:
                outcome, why = again(lambda: why_none(get, env, leg))
            except Problem as problem:
                outcome, why = state.MISSED, f"it left no result, and {problem}"
            point.update(outcome=outcome, why=why)
        except benchmark_report.Refused as problem:
            point.update(outcome=state.FAILED, why=" ".join(str(problem).split()))
        points.append((leg["system"], point))
    return points


def again(ask):
    """What `ask` returns, asked again when GitHub does not answer."""
    for wait in WAITS:
        try:
            return ask()
        except GITHUB_ERRORS as error:
            print(f"{error!r}. Trying again in {wait} seconds.")
            time.sleep(wait)
    try:
        return ask()
    except GITHUB_ERRORS as error:
        raise Problem(f"GitHub does not answer: {error!r}") from None


# --- The issues -------------------------------------------------------------


def unreported(history, repository):
    """The issues that do not say what the history holds, each with its rises and its text.
    A rise joins the last issue of its workload whose commits overlap its own, since another
    system may have measured other days."""
    issues = history.state["issues"]
    about = {}
    for rise in history.state["rises"]:
        workload = pages.workload_of(rise["name"])
        found = next(
            (
                number
                for number, issue in reversed(list(enumerate(issues)))
                if issue["workload"] == workload
                and (rise["issue"] == issue["number"] if rise["issue"] else overlap(rise, issue))
            ),
            None,
        )
        if found is None:
            span = ("from", "from_position", "to", "to_position")
            issues.append({"workload": workload, "number": None, "said": None})
            issues[-1].update({field: rise[field] for field in span})
            found = len(issues) - 1
        about.setdefault(found, []).append(rise)
    for number, rises in about.items():
        body = pages.body(issues[number], rises, repository)
        said = hashlib.sha256(body.encode()).hexdigest()[:16]
        if issues[number]["number"] is None or issues[number]["said"] != said:
            yield issues[number], rises, body, said


def overlap(one, other):
    """Whether a commit of the first range may be the one that made the other rise."""
    return max(one["from_position"], other["from_position"]) < min(
        one["to_position"], other["to_position"]
    )


class Issues:
    """The issues of the repository this script writes."""

    def __init__(self, get, send):
        self.get, self.send = get, send
        self.known = None

    def written(self, issue):
        """The number of the issue about this rise, when a run that did not get to keep it
        already opened one."""
        if self.known is None:
            newest = "state=all&sort=created&direction=desc&per_page=100"
            listed = self.get(f"issues?creator=github-actions%5Bbot%5D&{newest}")
            self.known = {
                (found["body"] or "").split("\n")[0].strip(): found["number"] for found in listed
            }
        return self.known.get(pages.mark(issue))

    def write(self, issue, body):
        """Opens or updates the issue, and returns its number."""
        number = issue["number"] or self.written(issue)
        if number:
            try:
                self.send("PATCH", f"issues/{number}", {"body": body})
            except urllib.error.HTTPError as error:
                if error.code not in (404, 410):
                    raise
                print(f"#{number} is gone, so nothing is said there any more.")
        else:
            opened = {"title": pages.title(issue), "body": body, "labels": pages.labels(issue)}
            number = self.send("POST", "issues", opened)["number"]
            self.known[pages.mark(issue)] = number
        time.sleep(PAUSE)
        return number


def report(history, repository, issues):
    """Brings the issues in line with the history."""
    for issue, rises, body, said in unreported(history, repository):
        issue["number"], issue["said"] = issues.write(issue, body), said
        for rise in rises:
            rise["issue"] = issue["number"]


# --- A run ------------------------------------------------------------------


def make_record(store, get, send, folder, env):
    repository, asked = env["GITHUB_REPOSITORY"], json.loads(env["PLAN"])
    points = gather(folder, asked["legs"], get, env)

    def add(history):
        if asked["baseline"]:
            history.accept(asked["baseline"])
        return history.baseline, [
            (
                f"{system}, {pages.PARTS[point['part']].lower()}",
                history.add(system, point["part"], {**point, "day": asked["day"]}),
            )
            for system, point in points
        ]

    commit, (baseline, notes) = publish(store, repository, add, f"results of {asked['day']}")
    issues = Issues(get, send)
    # On its own, so a result is kept also when GitHub takes no issue. The next run sees that
    # one is missing.
    commit, _ = publish(
        store,
        repository,
        lambda history: report(history, repository, issues),
        "issues of the rises",
    )
    for leg, said in notes:
        for note in said:
            if note.what == state.ROSE:
                print(f"::warning title=A count of main rose::{leg}: {note.name}")
    link = f"https://github.com/{repository}/blob/{commit}/{PAGE}"
    return pages.summary(notes, baseline, link)


def main():
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    commands = parser.add_subparsers(dest="command", required=True)
    commands.add_parser("plan")
    commands.add_parser("record").add_argument("results", help="the folder with the artifacts")
    options = parser.parse_args()
    env = os.environ
    get = github_api.reader(env["GITHUB_REPOSITORY"], env["GITHUB_TOKEN"])
    send = github_api.sender(env["GITHUB_REPOSITORY"], env["GITHUB_TOKEN"])
    try:
        if options.command == "plan":
            said = make_plan(Store(), get, env)
        else:
            said = make_record(Store(), get, send, options.results, env)
    except (Problem, state.Unreadable, OSError, http.client.HTTPException) as error:
        said = " ".join(str(error).split())
        print(
            f"::error title=The benchmark history::{said}. The next run makes up for it, but a "
            "release that was to be accepted has to be named again"
        )
        return 1
    print(said)
    with open(env["GITHUB_STEP_SUMMARY"], "a", encoding="utf-8") as summary:
        summary.write(said)
    return 0


if __name__ == "__main__":
    sys.exit(main())
