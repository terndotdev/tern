#!/usr/bin/env python3
"""Comments on a pull request with the `benchmark` label what its benchmarks showed
(docs/ci.md, "The benchmark label"), or that they have no result.

.github/workflows/repo-benchmark-comment.yml runs it from `main`, with a token that can
write, once CI: Benchmark label has ended. That run built and ran the pull request, so
nothing it left is trusted. Each of its jobs hands over one small JSON file, what
scripts/benchmark_report.py --changes keeps. A file that is too large or holds anything
but the names and numbers it should is refused whole, and its job then counts as one
without a result. Which pull request it was, and why a job has no result, come from
GitHub.

A pull request has one comment, which the newest run writes. Nothing is written for a run
that a newer one replaced, or once the label is off.

usage: GITHUB_REPOSITORY=<owner/name> GITHUB_TOKEN=<token> GITHUB_EVENT_PATH=<file>
       scripts/ci-benchmarks-comment.py
"""

import collections
import http.client
import io
import json
import os
import re
import sys
import time
import urllib.request
import zipfile
from pathlib import Path
from urllib.parse import quote

# The scripts it imports would leave a __pycache__ in the tree, and CI runs it
# with -I, which leaves their folder out.
sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))

import benchmark  # noqa: E402
import benchmark_report  # noqa: E402
import missing_runner  # noqa: E402

LABEL = "benchmark"
WORKFLOW = "ci-benchmark-label.yml"
SYSTEMS = ("macOS", "Linux", "Windows")
# The jobs of ci-benchmarks.yml, with what the artifacts of each are called.
PARTS = {"compare": "benchmark-changes-", "desktop": "benchmark-changes-desktop-"}

# The tables of a report that hold counts, which are the ones that warn, and the others,
# with the unit of each.
COUNTS = {
    "Allocations": "allocations",
    "Allocated bytes": "bytes",
    "Statements": "statements",
    "Steps": "steps",
    "Answer bytes": "bytes",
}
OTHERS = {"Time": "ns", "Memory": "bytes", "Share": "share"}
ROSE = "**rose**"
UNSETTLED = ("within noise", "needs a second run", "not assessed")

# A result has about 130 rows and 25 kB today, and a tenth of that packed.
MOST_PACKED = 256 * 1024
MOST_BYTES = 1024 * 1024
MOST_ROWS = 1_000
# Nothing in here means anything in Markdown between backticks, or reaches a person or a
# link.
NAME = re.compile(r"[A-Za-z0-9][A-Za-z0-9 ._/+-]{0,159}")
# Far above anything measured, and a float holds it exactly.
MOST = 2**53

# How many counts that rose, and names without a result, are listed for each system.
LISTED = 10
# GitHub refuses a comment above 65,536 characters.
MOST_CHARACTERS = 60_000

# Seconds before each further try when GitHub does not answer, since nobody watches this run
# and the pull request would hear nothing.
WAITS = (10, 60)

COMMENTER = "github-actions[bot]"
MARK = "<!-- tern-benchmarks run={} -->"
MARKED = re.compile(r"<!-- tern-benchmarks run=(\d{1,20}) -->")
GUIDE = "docs/ci.md#the-benchmark-label"


class Unusable(Exception):
    """Why what a job handed over is not used."""


# --- GitHub -----------------------------------------------------------------


class GitHub:
    def __init__(self, repository, token):
        self.repository, self.token = repository, token
        self.get = missing_runner.reader(repository, token)

    def send(self, method, path, body):
        request = urllib.request.Request(
            f"https://api.github.com/repos/{self.repository}/{path}",
            data=json.dumps(body).encode(),
            method=method,
            headers={
                "Accept": "application/vnd.github+json",
                "Authorization": f"Bearer {self.token}",
                "Content-Type": "application/json",
                "X-GitHub-Api-Version": "2022-11-28",
            },
        )
        with urllib.request.urlopen(request, timeout=30) as response:
            response.read()

    def download(self, artifact):
        """The packed bytes of an artifact, as the API lists it."""
        size = artifact["size_in_bytes"]
        if type(size) is not int or size > MOST_PACKED:
            raise Unusable("what it handed over is too large")
        request = urllib.request.Request(
            f"https://api.github.com/repos/{self.repository}/actions/artifacts/"
            f"{int(artifact['id'])}/zip",
            headers={"X-GitHub-Api-Version": "2022-11-28"},
        )
        # GitHub sends the reader on to a store of another host, which must not get the
        # token.
        request.add_unredirected_header("Authorization", f"Bearer {self.token}")
        with urllib.request.urlopen(request, timeout=30) as response:
            packed = response.read(MOST_PACKED + 1)
        if len(packed) > MOST_PACKED:
            raise Unusable("what it handed over is too large")
        return packed


def pull_of(github, run):
    """The pull request the run was for, or None. A fork's run does not name it, so it is
    found by its branch, first the one that still has the commit."""
    if not run["head_repository"]:
        return None  # The fork is gone.
    head = quote(f"{run['head_repository']['owner']['login']}:{run['head_branch']}", safe="")
    pulls = github.get(f"pulls?state=all&base=main&head={head}&per_page=100")
    same = [pull for pull in pulls if pull["head"]["sha"] == run["head_sha"]]
    return next(iter(same + [pull for pull in pulls if pull["state"] == "open"]), None)


def replaced(github, run, pull):
    """Whether a cancelled run was ended by a newer one, which will say how it went."""
    if pull["head"]["sha"] != run["head_sha"]:
        return True
    runs = github.get(f"actions/workflows/{WORKFLOW}/runs?head_sha={run['head_sha']}&per_page=100")
    # Another branch at the same commit is another pull request.
    branch = (run["head_branch"], run["head_repository"]["id"])
    return any(
        other["id"] > run["id"]
        and other["conclusion"] != "skipped"
        and other["head_repository"]
        and (other["head_branch"], other["head_repository"]["id"]) == branch
        for other in runs["workflow_runs"]
    )


def write(github, number, run_id, body):
    """Writes the comment, or updates the one there is unless a newer run wrote it."""
    page, found = 1, None
    while True:
        comments = github.get(f"issues/{number}/comments?per_page=100&page={page}")
        for comment in comments:
            mark = MARKED.match(comment["body"] or "")
            if mark and comment["user"] and comment["user"]["login"] == COMMENTER:
                found = (int(mark[1]), int(comment["id"]))
        if len(comments) < 100:
            break
        page += 1
    if found is None:
        github.send("POST", f"issues/{number}/comments", {"body": body})
    elif found[0] <= run_id:
        github.send("PATCH", f"issues/comments/{found[1]}", {"body": body})
    else:
        return f"A newer run, {found[0]}, already wrote the comment."
    return f"Wrote the comment on #{number}."


# --- What a job handed over -------------------------------------------------


Row = collections.namedtuple("Row", "benchmark workload table reference candidate noise assessment")


def unpacked(packed):
    """The text of the one file in the archive."""
    try:
        with zipfile.ZipFile(io.BytesIO(packed)) as archive:
            files = archive.namelist()
            # Read up to the limit, whatever size the archive says it has.
            text = archive.open(files[0]).read(MOST_BYTES + 1) if len(files) == 1 else b""
    except Exception:  # Each packing fails in ways of its own, and this one may be made to.
        raise Unusable("what it handed over cannot be unpacked") from None
    if files != ["changes.json"]:
        raise Unusable("what it handed over is not the one file it should be")
    if len(text) > MOST_BYTES:
        raise Unusable("what it handed over is too large")
    return text


def number(value):
    # Not a number (NaN) is in no range.
    if type(value) not in (int, float) or not 0 <= value <= MOST:
        raise Unusable("a number it handed over is none")


def name(value):
    if not isinstance(value, str) or not NAME.fullmatch(value):
        raise Unusable("a name it handed over is none")
    return value


def row(kept):
    if not isinstance(kept, dict) or set(kept) != set(Row._fields):
        raise Unusable("a row it handed over is none")
    unit = {**COUNTS, **OTHERS}.get(name(kept["table"]))
    if unit is None:
        raise Unusable("it handed over a table that does not exist")
    down, up = (called.strip("*") for called in benchmark_report.CHANGES[unit])
    if kept["assessment"] not in (down, up, "the same", *UNSETTLED):
        raise Unusable("it handed over an assessment that does not exist")
    for field in ("reference", "candidate", "noise"):
        number(kept[field])
    # No row may call its change what its own numbers do not show.
    change = kept["candidate"] - kept["reference"]
    shown = {down: change < 0, up: change > 0, "the same": change == 0}
    if not shown.get(kept["assessment"], True):
        raise Unusable("a row it handed over contradicts itself")
    return Row(**{**kept, "benchmark": name(kept["benchmark"]), "workload": name(kept["workload"])})


def read(text):
    """The rows a job compared and the names of what it could not."""
    try:
        kept = json.loads(text.decode("utf-8"))
    except (ValueError, RecursionError):
        raise Unusable("what it handed over is not JSON") from None
    if not isinstance(kept, dict) or kept.get("format") != benchmark_report.CHANGES_FORMAT:
        raise Unusable("what it handed over has another format")
    rows, missing = kept.get("changes"), kept.get("not_compared")
    if not isinstance(rows, list) or not isinstance(missing, list) or not rows:
        raise Unusable("what it handed over has no numbers")
    if len(rows) + len(missing) > MOST_ROWS:
        raise Unusable("what it handed over is too large")
    return [row(kept) for kept in rows], [name(kept) for kept in missing]


class Leg:
    """What one system has to say about one part: its rows, or why there are none."""

    def __init__(self, system, rows=(), missing=(), why=None):
        self.system, self.rows, self.missing, self.why = system, rows, missing, why
        self.counts = [row for row in rows if row.table in COUNTS]
        self.others = [row for row in rows if row.table in OTHERS]
        self.rose = [row for row in self.counts if row.assessment == "more"]
        self.unsettled = [row for row in self.counts if row.assessment in UNSETTLED]


def why_none(github, run, jobs, part, system):
    """Why the part has no result on the system, as far as GitHub says."""
    ran = {}
    for job in jobs:
        called = re.search(rf"(?:^| / ){part} \({system}\) / try (\d)$", job["name"])
        if called and job["conclusion"] != "skipped":
            ran[int(called[1])] = job
    if ran:
        try:
            if missing_runner.gave_up(github.get, github.repository, ran[max(ran)]):
                return "GitHub had no runner for it"
        except (OSError, http.client.HTTPException, ValueError, TypeError, KeyError) as error:
            print(f"Could not read why {part} on {system} ended: {error!r}")
    if run["conclusion"] == "cancelled":
        return "the run was cancelled before it ended"
    return "nothing could be compared" if ran else "it did not start"


def legs(github, run):
    """Each part's result on each system, by part."""
    listed = github.get(f"actions/runs/{run['id']}/artifacts?per_page=100")["artifacts"]
    jobs = github.get(f"actions/runs/{run['id']}/jobs?per_page=100")["jobs"]
    # A run that was started again keeps what its first attempt handed over. The two are of
    # the same commits, and the newest counts.
    artifacts = {
        artifact["name"]: artifact
        for artifact in sorted(listed, key=lambda artifact: artifact["id"])
        if not artifact["expired"]
    }
    found = {}
    for part, prefix in PARTS.items():
        found[part] = []
        for system in SYSTEMS:
            artifact = artifacts.get(prefix + system)
            try:
                if artifact is None:
                    raise Unusable(why_none(github, run, jobs, part, system))
                rows, missing = read(unpacked(github.download(artifact)))
                found[part].append(Leg(system, rows, missing))
            except Unusable as problem:
                found[part].append(Leg(system, why=str(problem)))
    return found


# --- The comment ------------------------------------------------------------


def joined(words):
    return " and ".join(filter(None, [", ".join(words[:-1]), *words[-1:]]))


def changed(row):
    """The numbers of a row: before, after, and the change with its share."""
    unit = {**COUNTS, **OTHERS}[row.table]
    change = row.candidate - row.reference
    share = f" ({change / row.reference:+.1%})" if row.reference else ""
    sign = "-" if change < 0 else "+"
    return (
        benchmark.amount(row.reference, unit),
        benchmark.amount(row.candidate, unit),
        f"{sign}{benchmark.amount(abs(change), unit)}{share}",
    )


def warning(compared):
    """The counts that rose, or on which systems none did."""
    rose = [leg for leg in compared if leg.rose]
    if not rose:
        known = [leg.system for leg in compared if leg.counts]
        if not known:
            return ["No count was compared, so whether one rose is not known."]
        said = f"No count that was compared rose on {joined(known)}."
        if unsettled := sum(len(leg.unsettled) for leg in compared):
            said += f" For {unsettled} it cannot be told."
        return [said]
    total = sum(len(leg.rose) for leg in rose)
    said = "1 count" if total == 1 else f"{total} counts"
    lines = [
        "> [!WARNING]",
        f"> **{said} rose**, on {joined([leg.system for leg in rose])}. A count changes only with "
        "the code and its input, so this is real, however small.",
        "",
        "| System | Benchmark | Workload | Count | Before | After | Change |",
        "| --- | --- | --- | --- | ---: | ---: | ---: |",
    ]
    for leg in rose:
        for row in leg.rose[:LISTED]:
            cells = (leg.system, f"`{row.benchmark}`", f"`{row.workload}`", row.table)
            lines.append(f"| {' | '.join((*cells, *changed(row)))} |")
        if len(leg.rose) > LISTED:
            lines.append(f"| {leg.system} | and {len(leg.rose) - LISTED} more |  |  |  |  |  |")
    return lines


def tally(rows, words=lambda row: row.assessment):
    found = collections.Counter(map(words, rows)).items()
    # What warns comes first, and then the most of a kind.
    ordered = sorted(found, key=lambda pair: (pair[0] != ROSE, -pair[1]))
    return ", ".join(f"{count} {word}" for word, count in ordered)


def overview(compared, desktop):
    """What each system found, or that it has no result."""

    def cell(leg, rows, text):
        if leg.why is not None:
            return f"**no result**: {leg.why}"
        return text if rows else "none compared"

    lines = [
        "| System | Counts | Times, for reference | The app, for reference |",
        "| --- | --- | --- | --- |",
    ]
    called = {"more": ROSE, "fewer": "fell", "less": "fell"}
    for parts, app in zip(compared, desktop):
        counts = tally(parts.counts, lambda row: called.get(row.assessment, row.assessment))
        cells = (
            parts.system,
            cell(parts, parts.counts, counts),
            cell(parts, parts.others, tally(parts.others)),
            cell(app, app.others, tally(app.others)),
        )
        lines.append(f"| {' | '.join(cells)} |")
    if any(leg.why is not None for leg in (*compared, *desktop)):
        lines += ["", "**No result** does not say that nothing changed."]
    for leg in (*compared, *desktop):
        if leg.missing:
            named = [f"`{missing}`" for missing in leg.missing[:LISTED]]
            if len(leg.missing) > LISTED:
                named.append(f"{len(leg.missing) - LISTED} more")
            lines += ["", f"Not compared on {leg.system}: {joined(named)}. The run says why."]
    return lines


def references(compared, desktop):
    """The times and the memory with their noise, folded, a table for each system."""
    lines = []
    for parts, app in zip(compared, desktop):
        rows = [*parts.others, *app.others]
        if not rows:
            continue
        lines += [
            "",
            f"<details><summary>Times and memory on {parts.system}, for reference</summary>",
            "",
            "| Benchmark | Workload | Before | After | Change | Noise | Assessment |",
            "| --- | --- | ---: | ---: | ---: | ---: | --- |",
        ]
        for row in rows:
            noise = f"{row.noise / row.reference:.1%}" if row.reference else "-"
            cells = (f"`{row.benchmark}`", f"`{row.workload}`", *changed(row), noise)
            lines.append(f"| {' | '.join((*cells, row.assessment))} |")
        lines += ["", "</details>"]
    return lines


def comment(run, repository, found):
    compared, desktop = found["compare"], found["desktop"]
    without = [leg.why is not None for leg in (*compared, *desktop)]
    commit = run["head_sha"]
    how = f"https://github.com/{repository}/blob/main/{GUIDE}"
    lines = [
        MARK.format(run["id"]),
        "## Benchmarks",
        "",
        f"{commit} merged into `main`, against `main` without it ([the run]({run['html_url']}), "
        f"[how to read it]({how})). This is for reference and blocks nothing.",
        "",
    ]
    if all(without):
        lines += ["**Nothing was measured, or nothing could be compared.**", ""]
    else:
        lines += [*warning(compared), ""]
    lines += overview(compared, desktop)
    if any(without):
        # With no result at all there may be no job to pick, as when the run ended in line.
        again = f"gh run rerun {run['id']}" + ("" if all(without) else " --failed")
        # Started again after a push, it would end the run of the newer commit.
        lines += ["", f"To measure again, as long as nothing newer was pushed: `{again}`"]
    whole = "\n".join([*lines, *references(compared, desktop)])
    if len(whole) > MOST_CHARACTERS:
        lines += ["", "The times and the memory are too many for a comment. The run has them."]
        whole = "\n".join(lines)
    return whole + "\n"


def report(github, run):
    """Writes the comment when there is something to say, and returns what was done. Doing it
    again after a failure changes nothing: a comment that was written is found and updated."""
    pull = pull_of(github, run)
    if pull is None:
        return "No pull request into main has this run's branch as its head."
    if LABEL not in [label["name"] for label in pull["labels"]]:
        return f"#{pull['number']} no longer has the label, so nothing is said of this run."
    if run["conclusion"] == "cancelled" and replaced(github, run, pull):
        return "A newer run of the same pull request replaced this one."
    body = comment(run, github.repository, legs(github, run))
    return write(github, int(pull["number"]), run["id"], body)


def main():
    env = os.environ
    with open(env["GITHUB_EVENT_PATH"], encoding="utf-8") as file:
        run = json.load(file)["workflow_run"]
    github = GitHub(env["GITHUB_REPOSITORY"], env["GITHUB_TOKEN"])
    for wait in (*WAITS, None):
        try:
            print(report(github, run))
            return 0
        except (OSError, http.client.HTTPException, ValueError, TypeError, KeyError) as error:
            problem = repr(error)
        if wait is not None:
            print(f"{problem}. Trying again in {wait} seconds.")
            time.sleep(wait)
    print(
        f"::error title=The benchmarks have no comment::{problem}. Start this job again. "
        f"What they showed is in {run['html_url']}"
    )
    return 1


if __name__ == "__main__":
    sys.exit(main())
