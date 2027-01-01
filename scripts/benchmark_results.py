#!/usr/bin/env python3
"""Draws the benchmark results tern publishes: the charts and the tables of
docs/performance/results.md (docs/performance.md, "Publishing a result").

docs/performance/results.json names what is published: each result with the runs of
ci-benchmarks.yml behind it and the workloads to show. `keep` copies the samples of
those workloads out of a run's artifacts, which GitHub deletes after 90 days, into
docs/performance/samples. `draw` computes every number it shows from these samples, the
way scripts/benchmark_report.py does for a run, so nobody types one in.

Each system has charts and tables of its own, with axes of their own, since the numbers
of two systems are not to be compared. A workload without a number is shown as one, with
the reason.

usage: scripts/benchmark_results.py keep <run> <folder>   keep what is published of a run,
                                                          from a folder with its artifacts
       scripts/benchmark_results.py draw [--check]        write the charts and the tables,
                                                          or only see whether they are right
"""

import argparse
import glob
import html
import json
import math
import os
import re
import sys

# The scripts it imports would leave a __pycache__ in the tree.
sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

import benchmark  # noqa: E402
import benchmark_report  # noqa: E402

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
FOLDER = os.path.join(ROOT, "docs", "performance")
REPOSITORY = "https://github.com/terndotdev/tern"
FORMAT = 1
SYSTEMS = ("macOS", "Linux", "Windows")
SIDES = ("reference", "candidate")
# The app's benchmarks, which a job and so an artifact of their own hold.
DESKTOP = "tern/"
# A table of the page, from the line that names it to the one that ends it.
BLOCK = re.compile(r"(<!-- result (\S+) (\S+) -->\n).*?(<!-- end of result -->)", re.DOTALL)


class Problem(Exception):
    """Why a result cannot be kept or drawn, and what to do about it."""


# --- What is published ------------------------------------------------------


def load(path):
    try:
        with open(path, encoding="utf-8") as file:
            return json.load(file)
    except OSError as error:
        raise Problem(f"Could not read {path}: {error.strerror}") from None
    except ValueError as error:
        raise Problem(f"{path} is not JSON: {error}") from None


def published(folder):
    path = os.path.join(folder, "results.json")
    found = load(path)
    if found.get("format") != FORMAT:
        raise Problem(f"{path} has the format {found.get('format')!r}, not {FORMAT}")
    return found["results"]


def shown(result):
    """What to call each workload of the result, those of the charts first."""
    names = {}
    for panel in result["panels"]:
        names.update(panel["workloads"])
    return {**names, **result["table_only"]}


def artifact(workload, system):
    """The artifact of ci-benchmarks.yml that holds the workload's samples."""
    part = "desktop-" if workload.startswith(DESKTOP) else ""
    return f"benchmarks-{part}{system}"


def artifacts(result, system):
    return sorted({artifact(workload, system) for workload in shown(result)})


def samples_of(run, name):
    return f"samples/{run}/{name}.json"


# --- Keeping the samples ----------------------------------------------------


def keep(folder, run, source):
    """Copies what is published of the run from its artifacts in `source`."""
    wanted = {}
    for result in published(folder):
        if run not in [comparison["run"] for comparison in result["comparisons"]]:
            continue
        for system in SYSTEMS:
            for workload in shown(result):
                wanted.setdefault(artifact(workload, system), set()).add(workload)
    if not wanted:
        raise Problem(f"results.json names no run {run}. Add what to publish of it there first")
    for name, workloads in sorted(wanted.items()):
        paths = sorted(glob.glob(os.path.join(glob.escape(source), name, "results", "*.json")))
        if not paths:
            raise Problem(
                f"{source} has no results in {name}. "
                f"`gh run download {run} -D {source}` gets every artifact of the run"
            )
        turns = [
            f"{json.dumps(os.path.basename(path))}: "
            f"{json.dumps(trimmed(load(path), workloads), separators=(',', ':'))}"
            for path in paths
        ]
        # A line for each turn.
        text = f'{{"format": {FORMAT}, "turns": {{\n' + ",\n".join(turns) + "\n}}\n"
        write(os.path.join(folder, samples_of(run, name)), text)


def trimmed(kept, workloads):
    """The turn with only these workloads, and without the time of every single frame."""
    benchmarks = []
    for measured in kept["benchmarks"]:
        works = [
            {field: value for field, value in work.items() if field != "frames"}
            for work in measured["workloads"]
            if f"{measured['benchmark']} {work['id']}" in workloads
        ]
        if works:
            benchmarks.append({**measured, "workloads": works})
    names = {name.split(" ")[0] for name in workloads}
    invalid = [
        failed
        for failed in kept["invalid"]
        # Without a workload, the whole benchmark has no result.
        if (failed["benchmark"] in names and failed.get("workload") is None)
        or f"{failed['benchmark']} {failed.get('workload')}" in workloads
    ]
    return {**kept, "benchmarks": benchmarks, "invalid": invalid}


# --- Comparing them ---------------------------------------------------------


class Compared:
    """What the samples of one artifact say: a change for each workload, or why it has none."""

    def __init__(self, folder, run, name):
        self.run, self.samples = run, samples_of(run, name)
        path = os.path.join(folder, self.samples)
        kept = load(path)
        if kept.get("format") != FORMAT:
            raise Problem(f"{path} has the format {kept.get('format')!r}, not {FORMAT}")
        try:
            self.sides = [
                benchmark_report.one_build(
                    [
                        benchmark_report.Run(side, turn, result)
                        for turn, result in kept["turns"].items()
                        if turn.endswith(f"-{side}.json")
                    ]
                )
                for side in SIDES
            ]
            changes, refused = benchmark_report.compare_all(*self.sides)
        except (benchmark_report.Refused, IndexError) as problem:
            raise Problem(f"{path} holds no two builds to compare: {problem}") from None
        runs = [run for side in self.sides for run in side]
        if any(run.uncommitted for run in runs):
            raise Problem(f"{path} is of a build with uncommitted changes, which nobody can repeat")
        self.changes = {f"{change.benchmark} {change.workload}": change for change in changes}
        # The reason of a workload says more than that its benchmark has nothing else.
        self.reasons = dict(refused)
        for run in runs:
            for (about, part), reason in run.without.items():
                self.reasons.setdefault(f"{about} {part}", f"{run.name} is invalid: {reason}")

    def reason(self, workload):
        about = workload.split(" ")[0]
        found = self.reasons.get(workload) or self.reasons.get(about) or "it was not measured"
        return " ".join(found.split())


def compared(folder, result, system):
    """The comparisons of a result on a system: the label of each, and its artifacts' by name."""
    return [
        (
            comparison["label"],
            {
                name: Compared(folder, comparison["run"], name)
                for name in artifacts(result, system)
            },
        )
        for comparison in result["comparisons"]
    ]


def changes_of(comparisons, system, workload):
    """The workload's change in each comparison, or None where it has no number."""
    name = artifact(workload, system)
    return [(label, parts[name].changes.get(workload)) for label, parts in comparisons]


# --- The charts -------------------------------------------------------------

WIDTH = 860
# Where the axis starts and ends. What is measured stands before it, the numbers after it.
LEFT, RIGHT = 262, 618
TOP = 84
HEADING, ROW, GAP = 20, 36, 10
# How many of a sample's unit one on the axis is, and what the axis calls it.
AXES = {"ns": (1e6, "ms"), "share": (0.01, "%"), "bytes": (1e6, "MB")}
RELATIVE = (0.01, "%")
THEMES = {
    "light": {
        "surface": "#ffffff",
        "text": "#1f2328",
        "muted": "#59636e",
        "grid": "#e4e7eb",
        "noise": "#e9ecef",
        "reference": "#f47230",
        "candidate": "#257de0",
    },
    "dark": {
        "surface": "#0d1117",
        "text": "#f0f6fc",
        "muted": "#9198a1",
        "grid": "#262c36",
        "noise": "#232a33",
        "reference": "#e76624",
        "candidate": "#338ced",
    },
}


class Axis:
    """A linear axis over `low` to `high`, which are in the unit it shows."""

    def __init__(self, low, high):
        rough = (high - low) / 5 or 1
        size = 10 ** math.floor(math.log10(rough))
        self.step = next(size * part for part in (1, 2, 5, 10) if size * part >= rough * 0.999)
        self.first = math.floor(low / self.step + 1e-9)
        self.last = max(math.ceil(high / self.step - 1e-9), self.first + 1)

    def ticks(self):
        return [number * self.step for number in range(self.first, self.last + 1)]

    def at(self, value):
        """Where the value is, or the end of the axis it is beyond."""
        low, high = self.first * self.step, self.last * self.step
        part = min(max((value - low) / (high - low), 0), 1)
        return LEFT + part * (RIGHT - LEFT)


class Panel:
    """Some workloads on one axis."""

    def __init__(self, wanted, comparisons, system):
        self.title, self.relative = wanted["title"], wanted.get("relative", False)
        self.rows = [
            (called, changes_of(comparisons, system, workload))
            for workload, called in wanted["workloads"].items()
        ]
        changes = [change for _, found in self.rows for _, change in found if change]
        units = {change.unit for change in changes}
        if not self.relative and len(units) > 1:
            raise Problem(f"'{self.title}' has {' and '.join(sorted(units))} on one axis")
        self.empty = not changes
        if self.empty:
            return
        self.size, self.unit = RELATIVE if self.relative else AXES[units.pop()]
        ends = [0]
        for change in changes:
            for side in (change.reference, change.candidate):
                ends += [self.value(change, median) for median in (*side.medians, side.median)]
            ends += self.noise(change)
        # No time, share or size is less than nothing, whatever the noise says.
        self.axis = Axis(min(ends) if self.relative else 0, max(ends))

    def value(self, change, value):
        """Where a number of the change is on the axis."""
        if self.relative:
            if not change.reference.median:
                raise Problem(f"{change.workload} was 0 before, so nothing is a share of it")
            value = value / change.reference.median - 1
        return value / self.size

    def noise(self, change):
        middle, noise = change.reference.median, change.noisier.noise
        return [self.value(change, middle - noise), self.value(change, middle + noise)]

    def height(self):
        rows = sum(HEADING + ROW * len(found) + GAP for _, found in self.rows)
        return 34 + rows + 30


def text(x, y, said, style="", anchor="start"):
    at = f' text-anchor="{anchor}"' if anchor != "start" else ""
    kind = f' class="{style}"' if style else ""
    return f'<text x="{x:.1f}" y="{y:.1f}"{kind}{at}>{html.escape(said, quote=False)}</text>'


def line(x1, y1, x2, y2, style):
    return f'<line x1="{x1:.1f}" y1="{y1:.1f}" x2="{x2:.1f}" y2="{y2:.1f}" class="{style}"/>'


def tick_label(number, step):
    places = max(0, -math.floor(math.log10(step) + 1e-9))
    return f"{number + 0.0:.{places}f}"


def numbers(change):
    """The two lines beside a row: both medians, and what to think of them."""
    before, after = (
        benchmark.amount(side.median, change.unit) for side in (change.reference, change.candidate)
    )
    verdict = change.assessment().strip("*")
    share = change.of_reference(change.change, "+.1%")
    return f"{before} → {after}", verdict if share == "-" else f"{share}, {verdict}"


def draw_row(panel, label, change, y):
    """One comparison of a workload: the noise around A, then the turns of A above those of B."""
    parts = [text(28, y + 21, label, "muted")]
    if change is None:
        return [*parts, text(RIGHT + 18, y + 21, "no number, see the reason", "muted")]
    low, high = (panel.axis.at(end) for end in panel.noise(change))
    parts.append(
        f'<rect x="{low:.1f}" y="{y + 1:.1f}" width="{high - low:.1f}" height="{ROW - 4}" '
        'class="noise"/>'
    )
    for name, letter, side, middle in (
        ("reference", "A", change.reference, y + 9),
        ("candidate", "B", change.candidate, y + 25),
    ):
        parts.append(text(LEFT - 10, middle + 4, letter, "muted", "end"))
        parts += [
            f'<circle cx="{panel.axis.at(panel.value(change, median)):.1f}" cy="{middle}" r="4" '
            f'class="{name}"/>'
            for median in side.medians
        ]
        x = panel.axis.at(panel.value(change, side.median))
        parts.append(line(x, middle - 7, x, middle + 7, name))
    both, verdict = numbers(change)
    parts.append(text(RIGHT + 18, y + 14, both))
    # A change that counts is in bold in the tables, and so it is here.
    bold = change.assessment().startswith("**")
    parts.append(text(RIGHT + 18, y + 30, verdict, "strong" if bold else "muted"))
    return parts


def draw_panel(panel, y):
    unit = "change, %" if panel.relative else panel.unit
    parts = [text(16, y + 14, panel.title, "strong"), text(RIGHT, y + 14, unit, "muted", "end")]
    top, bottom = y + 26, y + panel.height() - 30
    for tick in panel.axis.ticks():
        x = panel.axis.at(tick)
        zero = panel.relative and abs(tick) < panel.axis.step / 2
        parts.append(line(x, top, x, bottom, "zero" if zero else "grid"))
        parts.append(text(x, bottom + 16, tick_label(tick, panel.axis.step), "muted", "middle"))
    y = top + 8
    for called, found in panel.rows:
        parts.append(text(16, y + 13, called))
        y += HEADING
        for label, change in found:
            parts += draw_row(panel, label, change, y)
            y += ROW
        y += GAP
    return parts


def chart(result, system, panels, theme):
    """The chart of a result on one system, as SVG."""
    colors = THEMES[theme]
    height = TOP + sum(panel.height() for panel in panels)
    title = f"{result['title']}, on {system}"
    about = (
        "Less is better. A dot is the median of one turn, a bar of all turns. "
        "These numbers compare with no other system's."
    )
    parts = [text(16, 26, title, "title"), text(16, 46, about, "muted")]
    x = 16
    for name, called in zip(SIDES, ("A", "B")):
        said = f"{called}, {result[name]}"
        parts.append(f'<circle cx="{x + 4}" cy="64" r="4" class="{name}"/>')
        parts.append(text(x + 14, 68, said, "muted"))
        x += 34 + 7 * len(said)
    parts.append(f'<rect x="{x}" y="58" width="18" height="12" class="noise"/>')
    parts.append(text(x + 24, 68, "noise, around A's median", "muted"))
    y = TOP
    for panel in panels:
        parts += draw_panel(panel, y)
        y += panel.height()
    style = (
        "text{font:12px system-ui,-apple-system,'Segoe UI',Helvetica,Arial,sans-serif;"
        f"fill:{colors['text']}}}"
        f".title{{font-size:16px;font-weight:600}}.strong{{font-weight:600}}"
        f".muted{{fill:{colors['muted']}}}.noise{{fill:{colors['noise']}}}"
        f".grid{{stroke:{colors['grid']}}}.zero{{stroke:{colors['muted']}}}"
        + "".join(
            f"circle.{side}{{fill:{colors[side]};stroke:{colors['surface']};stroke-width:1.5}}"
            f"line.{side}{{stroke:{colors[side]};stroke-width:3}}"
            for side in SIDES
        )
    )
    return "\n".join(
        [
            f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {WIDTH} {height}" '
            f'width="{WIDTH}" height="{height}" role="img">',
            f"<title>{html.escape(title, quote=False)}</title>",
            f"<style>{style}</style>",
            f'<rect width="{WIDTH}" height="{height}" fill="{colors["surface"]}"/>',
            *parts,
            "</svg>\n",
        ]
    )


# --- The tables -------------------------------------------------------------


def table(result, system, comparisons):
    """Every workload of the result with its numbers, and why some have none."""
    heads = [
        f"| Measured | In | A, {result['reference']} | B, {result['candidate']} | Change | Noise "
        "| Samples | Assessment |",
        "| --- | --- | ---: | ---: | ---: | ---: | ---: | --- |",
    ]
    rows, without, works = [], {}, []
    for workload, called in shown(result).items():
        for label, change in changes_of(comparisons, system, workload):
            if change is None:
                parts = dict(comparisons)[label]
                reason = parts[artifact(workload, system)].reason(workload)
                without.setdefault((label, reason), []).append(f"`{workload}`")
                continue
            works.append(change.work)
            sides = (change.reference, change.candidate)
            cells = [
                f"{called} (`{workload}`)",
                label,
                *(benchmark.amount(side.median, change.unit) for side in sides),
                change.of_reference(change.change, "+.1%"),
                change.of_reference(change.noisier.noise, ".1%"),
                " + ".join(str(len(side.samples)) for side in sides),
                change.assessment(),
            ]
            rows.append(f"| {' | '.join(cells)} |")
    lines = [*heads, *rows, *benchmark.measured(works), ""] if rows else []
    if without:
        lines += ["No number:", ""]
        lines += [
            f"- {label}, {', '.join(names)}: {html.escape(reason, quote=False)}"
            for (label, reason), names in without.items()
        ]
        lines.append("")
    return lines


def machines(comparisons):
    """What each comparison was measured from and on, with links to its run and its samples."""
    lines = ["Measured on:", ""]
    for label, parts in comparisons:
        for name, part in parts.items():
            reference, candidate = (side[0] for side in part.sides)
            on = reference.on
            graphics = [f"{field} {on[field]}" for field in benchmark_report.GRAPHICS if on[field]]
            about = [
                f"{commit(reference)} (A) and {commit(candidate)} (B)",
                f"{on['cpu']}, {on['cores']} cores",
                *([on["runner_image"]] if on["runner_image"] else []),
                f"{on['os']} {on['arch']}",
                *graphics,
                reference.rustc,
                f"Node {reference.node}",
                f"{len(part.sides[0])} + {len(part.sides[1])} turns",
            ]
            lines.append(
                f"- {label}, {'the app' if 'desktop' in name else 'the rest'}: "
                f"{', '.join(about)} ([run]({REPOSITORY}/actions/runs/{part.run}), "
                f"[samples]({part.samples}))"
            )
    return lines


def commit(run):
    return f"[{run.commit[:9]}]({REPOSITORY}/commit/{run.commit})"


# --- Writing it all ---------------------------------------------------------


def drawn(folder):
    """Every file of the folder that is drawn, by its path in there, as it should be."""
    files, blocks = {}, {}
    for result in published(folder):
        for system in SYSTEMS:
            comparisons = compared(folder, result, system)
            panels = [Panel(wanted, comparisons, system) for wanted in result["panels"]]
            panels = [panel for panel in panels if not panel.empty]
            lines = []
            if panels:
                name = f"charts/{result['name']}-{system}"
                for theme in THEMES:
                    files[f"{name}-{theme}.svg"] = chart(result, system, panels, theme)
                alt = f"{result['title']}, on {system}. The table below has the numbers."
                lines += [
                    "<picture>",
                    f'  <source media="(prefers-color-scheme: dark)" srcset="{name}-dark.svg">',
                    f'  <img src="{name}-light.svg" alt="{html.escape(alt)}">',
                    "</picture>",
                    "",
                ]
            lines += [*table(result, system, comparisons), *machines(comparisons)]
            blocks[result["name"], system] = "\n".join(lines) + "\n"
    files["results.md"] = page(os.path.join(folder, "results.md"), blocks)
    return files


def page(path, blocks):
    """The page with every block between its two lines, and everything else as it is."""
    try:
        with open(path, encoding="utf-8") as file:
            old = file.read()
    except OSError as error:
        raise Problem(f"Could not read {path}: {error.strerror}") from None
    found = [match.group(2, 3) for match in BLOCK.finditer(old)]
    if sorted(found) != sorted(blocks):
        odd = sorted(set(found) ^ set(blocks)) or sorted(found)
        names = ", ".join(f"'{name} {system}'" for name, system in odd)
        raise Problem(
            f"{path} and results.json do not name the same results, each once: {names}. A result "
            "has '<!-- result <name> <system> -->' and '<!-- end of result -->' for each system"
        )
    return BLOCK.sub(lambda match: match[1] + blocks[match.group(2, 3)] + match[4], old)


def write(path, content):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w", encoding="utf-8", newline="\n") as file:
        file.write(content)


def stale(folder, files):
    """The files that are not as they should be, and the ones nothing draws or reads."""
    found = []
    for name, content in files.items():
        try:
            with open(os.path.join(folder, name), encoding="utf-8") as file:
                same = file.read() == content
        except OSError:
            same = False
        if not same:
            found.append(name)
    return sorted([*found, *unused(folder, files)])


def unused(folder, files):
    used = set(files)
    for result in published(folder):
        for comparison in result["comparisons"]:
            for system in SYSTEMS:
                used |= {samples_of(comparison["run"], name) for name in artifacts(result, system)}
    paths = glob.glob(os.path.join(glob.escape(folder), "charts", "*"))
    paths += glob.glob(os.path.join(glob.escape(folder), "samples", "*", "*"))
    names = (os.path.relpath(path, folder).replace(os.sep, "/") for path in paths)
    return [name for name in names if name not in used]


def draw(folder, check):
    files = drawn(folder)
    if not check:
        for name, content in files.items():
            write(os.path.join(folder, name), content)
        for name in unused(folder, files):
            print(f"Nothing uses {name} any more. Delete it if that is meant.")
        return 0
    wrong = stale(folder, files)
    for name in wrong:
        print(f"{name} is not what the samples and results.json say, or nothing uses it.")
    if wrong:
        print("Run scripts/benchmark_results.py draw, and delete what it names as unused.")
    return 1 if wrong else 0


def main():
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    commands = parser.add_subparsers(dest="command", required=True)
    keeping = commands.add_parser("keep", help="keep the samples of a run that are published")
    keeping.add_argument("run", type=int, help="the run's number, as in its address")
    keeping.add_argument("folder", help="where `gh run download` put its artifacts")
    drawing = commands.add_parser("draw", help="write the charts and the tables")
    drawing.add_argument("--check", action="store_true", help="only see whether they are right")
    options = parser.parse_args()
    try:
        if options.command == "keep":
            keep(FOLDER, options.run, options.folder)
            return 0
        return draw(FOLDER, options.check)
    except Problem as problem:
        print(f"{problem}.", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
