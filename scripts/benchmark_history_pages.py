"""What a person reads of the benchmark history of `main`: the page kept beside it, the
summary of a run and the issue of a rise. scripts/benchmark_history.py writes them, and
scripts/benchmark_history_state.py has the words used here."""

import benchmark
import benchmark_history_state as state

GUIDE = "docs/performance.md#the-history-of-main"
PARTS = {state.COMPARE: "The benchmarks", state.DESKTOP: "The app"}
# How many measured days a row shows, and how many days without a result are listed.
DAYS = 7
EMPTY_DAYS = 10
# How many workloads one line of the summary names.
NAMED = 12

# What a measure adds to the name of its workload. One rise often shows in several of them.
MEASURES = ("allocations", "allocated-bytes", "statements", "steps", "answer-bytes")
# Which layer owns a crate with benchmarks (docs/crates.md), as the label of an issue. The
# others are features.
LAYERS = {"protocol": "foundation", "core": "core", "command-output": "core", "server": "server"}
KIND = "refactor"  # Speed, with no change a user sees (CONTRIBUTING.md, "Issues").


class Links:
    def __init__(self, repository):
        self.root = f"https://github.com/{repository}"

    def commit(self, commit):
        return f"[{state.short(commit)}]({self.root}/commit/{commit})"

    def between(self, rise):
        span = f"{rise['from']}...{rise['to']}"
        shown = f"{state.short(rise['from'])}...{state.short(rise['to'])}"
        return f"[{shown}]({self.root}/compare/{span})"

    def run(self, run):
        return f"{self.root}/actions/runs/{run}"

    def guide(self):
        return f"{self.root}/blob/main/{GUIDE}"


def amount(value, table):
    return "-" if value is None else benchmark.amount(value, state.UNITS[table])


def share(value, reference):
    """How far a value is from the reference, against it."""
    return f"{value / reference - 1:+.1%}" if reference else "-"


def table(heads, rows, numbers=0):
    """A Markdown table whose last `numbers` columns are numbers, or nothing without rows."""
    if not rows:
        return []
    lines = ["---"] * (len(heads) - numbers) + ["---:"] * numbers
    return ["", *(f"| {' | '.join(row)} |" for row in (heads, lines, *rows))]


# --- The page ---------------------------------------------------------------


def page(history, repository):
    links = Links(repository)
    baseline = history.baseline
    lines = [
        "# The benchmarks of `main`",
        "",
        "Written by the workflow CI: Benchmark history. "
        f"[What it means and how to read it]({links.guide()}). "
        "No number of one system says anything about another.",
        "",
        f"Every day is compared with {baseline['release']} ({links.commit(baseline['commit'])}), "
        f"on the same runner, since {baseline['day']}: {baseline['reason']}.",
    ]
    for system in state.SYSTEMS:
        lines += ["", f"## {system}", *system_page(history, system, links)]
    if len(history.state["baselines"]) > 1:
        lines += ["", "## Releases it was compared with"]
        lines += table(
            ("Release", "Since", "Why"),
            [(old["release"], old["day"], old["reason"]) for old in history.state["baselines"]],
        )
    return "\n".join(lines) + "\n"


def system_page(history, system, links):
    kept = history.system(system)
    points = {part: history.recent(system, part) for part in state.PARTS}
    newest = {part: history.newest(system, part) for part in state.PARTS}
    lines = [""]
    for part, called in PARTS.items():
        lines.append(f"- {called}: {measured_last(history, newest[part], links)}")
    empty = [
        (point["day"], called, point["why"])
        for part, called in PARTS.items()
        for point in points[part]
        if point["outcome"] != state.MEASURED
    ]
    for day, called, why in sorted(empty, reverse=True)[:EMPTY_DAYS]:
        lines.append(f"- {day}: no result for {called[0].lower()}{called[1:]}, {why}")
    lines += rises(history, system, links)
    if kept["checks"]:
        lines += ["", "To be measured once more, so nothing is said of these yet:", ""]
        lines += [f"- {links.between(check)}: {named(check['names'])}" for check in kept["checks"]]
    now = {
        name: number
        for point in newest.values()
        if point
        for name, number in state.numbers(point).items()
    }
    lines += marks(kept["workloads"], now, links)
    lines += drifted(now)
    lines += everything(points, now)
    lines += series(kept["workloads"])
    return lines


def measured_last(history, point, links):
    if point is None:
        return "no result yet"
    on = point["on"]
    without = f", {len(point['missing'])} without a number" if point["missing"] else ""
    return (
        f"{point['day']}, {links.commit(point['commit'])}, {len(point['numbers'])} numbers"
        f"{without} ([run]({links.run(point['run'])})), {on['cpu']}, "
        f"{on.get('runner_image', 'no image')}, {point['toolchain']}, "
        f"beside {release_of(history, point)}"
    )


def release_of(history, point):
    known = {old["commit"]: old["release"] for old in history.state["baselines"]}
    return known.get(point["reference"], state.short(point["reference"]))


def rises(history, system, links):
    found = [rise for rise in history.state["rises"] if rise["system"] == system]
    rows = [
        (
            f"`{rise['name']}`",
            links.between(rise),
            f"#{rise['issue']}" if rise["issue"] else "-",
            still_there(rise),
            amount(rise["before"], rise["table"]),
            amount(rise["after"], rise["table"]),
        )
        for rise in reversed(found)
    ]
    heads = ("Count", "Commits", "Issue", "Still there", "Before", "After")
    said = ["", "### Counts that rose, confirmed by a second run"] if rows else []
    return said + table(heads, rows, numbers=2)


def still_there(rise):
    over = rise["over"]
    return f"no, since {over['day']}: {over['why']}" if over else "yes"


def marks(workloads, now, links):
    """The times a person should look at. They open no issue."""
    rows = [
        (
            f"`{name}`",
            f"{track['higher']['day']}, {links.commit(track['higher']['commit'])}",
            str(track["higher"]["days"]),
            *against(now[name]),
        )
        for name, track in sorted(workloads.items())
        if state.marked(track) and name in now
    ]
    if not rows:
        return []
    return [
        "",
        "### Times and memory to look at",
        "",
        f"Worse than in the release on {state.MARKED_AFTER} measured days in a row or more. "
        "That is no proof, and no issue is opened for it.",
        *table(("Workload", "Since", "Days", "Release", "Now", "Change"), rows, numbers=4),
    ]


def against(number):
    return (
        amount(number.reference, number.table),
        amount(number.value, number.table),
        share(number.value, number.reference),
    )


def drifted(now):
    """The counts that differ from the release, however slowly they came there."""
    rows = [
        (f"`{name}`", *against(number))
        for name, number in sorted(now.items())
        if number.table in state.COUNTS and number.reference not in (None, number.value)
    ]
    if not rows:
        return ["", "No count that could be compared differs from the release."]
    heads = ("Count", "Release", "Now", "Change")
    return ["", "### Counts that differ from the release", *table(heads, rows, numbers=3)]


def everything(points, now):
    """Every number with its last days beside the same release, folded."""
    if not now:
        return []
    days = {}
    for part, found in points.items():
        measured = [point for point in found if point["outcome"] == state.MEASURED]
        same = [p for p in measured if p["reference"] == measured[-1]["reference"]]
        days[part] = [state.numbers(point) for point in same[-DAYS:]]
    rows = []
    for name, number in sorted(now.items()):
        past = [day[name] for found in days.values() for day in found if name in day]
        noise = f"{number.noise / number.reference:.1%}" if number.reference else "-"
        rows.append(
            (
                f"`{name}`",
                number.assessment,
                " ".join(share(old.value, old.reference) for old in past),
                *against(number),
                noise,
            )
        )
    heads = ("Workload", "Assessment", f"Last {DAYS} measured days", *("Release", "Now"))
    return [
        "",
        "<details><summary>Every number against the release</summary>",
        *table((*heads, "Change", "Noise"), rows, numbers=4),
        "",
        "</details>",
    ]


def series(workloads):
    """When series started other than with the workload's first result, and why."""
    started = {}
    for name, track in sorted(workloads.items()):
        since = track["since"]
        if since["why"] != state.FIRST:
            started.setdefault((since["day"], since["why"]), []).append(name)
    if not started:
        return []
    lines = ["", "### Series that started anew", ""]
    for (day, why), names in sorted(started.items(), reverse=True):
        lines.append(f"- {day}, since {why}: {named(names)}")
    return lines


def named(names):
    shown = [f"`{name}`" for name in names[:NAMED]]
    more = len(names) - len(shown)
    return ", ".join(shown) + (f" and {more} more" if more else "")


# --- The summary of a run ---------------------------------------------------


def summary(notes, baseline, page_link):
    """What a run found, by leg, each kind of thing once with the workloads it is true of."""
    lines = ["## Benchmark history", ""]
    for leg, said in notes:
        lines += [f"**{leg}**", ""]
        grouped = {}
        for note in said:
            grouped.setdefault(note.what, []).append(note.name)
        for what, names in grouped.items():
            known = [name for name in names if name]
            lines.append(f"- {what}: {named(known)}" if known else f"- {what}")
        lines.append("")
    lines.append(f"Compared with {baseline['release']}. [The whole history]({page_link})")
    return "\n".join(lines) + "\n"


# --- The issue of a rise ----------------------------------------------------


def workload_of(name):
    """The workload a count is of, without what is counted."""
    rest, _, last = name.rpartition("/")
    return rest if last in MEASURES else name


def mark(issue):
    """The line of an issue's body that says which rise it is about."""
    return f"<!-- tern-benchmark-history {issue['workload']} {issue['from']}..{issue['to']} -->"


def crate(issue):
    return issue["workload"].split("/")[0].removeprefix("tern-")


def title(issue):
    scope, workload = crate(issue), issue["workload"]
    return f"perf({scope}): {workload} does more work since {state.short(issue['to'])}"


def labels(issue):
    return [LAYERS.get(crate(issue), "feature"), KIND]


def body(issue, found, repository):
    """The text of the issue about the rises in `found`, which are all of one workload."""
    links = Links(repository)
    rows = [
        (
            rise["system"],
            f"`{rise['name']}`",
            links.between(rise),
            f"[run]({links.run(rise['run'])})",
            still_there(rise),
            amount(rise["before"], rise["table"]),
            amount(rise["after"], rise["table"]),
            share(rise["after"], rise["before"]),
        )
        for rise in found
    ]
    heads = ("System", "Count", "Commits", "Measured in", "Still there")
    first = found[0]
    lines = [
        mark(issue),
        "## Summary",
        "",
        f"`{issue['workload']}` does more work on `main` than it did. The daily benchmarks found "
        "it, and a second run that measured both commits on one runner confirmed it. A count "
        "changes only with the code and its input, so this is no noise.",
        *table((*heads, "Before", "After", "Change"), rows, numbers=3),
        "",
        "## Details",
        "",
        f"- One of the commits in {links.between(first)} did it.",
        f"- [What the benchmark does and what is counted]({links.root}/blob/main/"
        "docs/performance.md#benchmarks).",
        "- If the rise is worth what it brings, say so here and close this. The history goes "
        "on from the new count by itself, and names only what rises above it.",
        "",
        "## Verification",
        "",
        "Compare the fix with the commit before the rise. The count is `the same` or `fewer` then:",
        "",
        "```sh",
        f"gh workflow run ci-benchmarks.yml -f system={first['system']} -f desktop=without "
        f"-f candidate=<branch> -f reference={first['from']}",
        "```",
        "",
        "CI: Benchmark history writes this text, and updates it when another system shows the "
        "same rise or when it is over. It closes nothing.",
    ]
    return "\n".join(lines) + "\n"
