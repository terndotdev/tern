#!/usr/bin/env python3
"""Compares what scripts/benchmark.py or scripts/benchmark-desktop.py measured on two
builds of tern, the reference (A) and the candidate (B), and prints the difference
as Markdown.

Each side is one or more results the script kept, all of one commit. They have to
come from one machine, and a workload is compared only with itself: the same
versions, unit, counts, fixture and build profile, and the same Node when a
script drove the program (docs/performance.md, "Comparing two results"). What
cannot be compared is named under the tables with the reason, and has no numbers.

Times, what the benchmarks count and the memory processes hold have a table each. A
number is the median of every sample of its side. The noise of a time or of a process's
memory is how far apart the middle half of a side's samples is, or its runs' medians,
whichever is most. A count differs only when the work does, so its noise is how far
apart any two of a side are, and most have none. A change is called slower or faster,
or more or less, only when it is larger than the noise and every run of one side is on
the same side of every run of the other.

Only a count that rose is a warning, and it is named at the top. A time or the memory of
a process also changes with whatever else the machine does, so those are for reference.

The exit code is 1 when anything could not be compared. A slower candidate is no
failure: the numbers are for a person to judge.

With --changes it also keeps the numbers of the tables, without any text of the results,
as JSON for scripts/ci-benchmarks-comment.py. When nothing was compared, it writes no file.

usage: scripts/benchmark_report.py --reference <result>... --candidate <result>...
                                   [--changes <file>]
"""

import argparse
import json
import os
import statistics
import sys

# The scripts it imports would leave a __pycache__ in the tree.
sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

import benchmark  # noqa: E402

# What names the machine a result was measured on.
MACHINE = ("os", "arch", "cpu", "cores", "runner_image")
# What a window was drawn on and by, which only the desktop benchmarks say.
GRAPHICS = ("display", "gpu")
# What has to be the same for the comparison to say something about the code.
BUILD = ("version", "profile")
WORK = ("version", "unit", "measure", "view", "counts", "passes", "fixture_sha256")
# What a change that counts is called, when it is less and when it is more.
CHANGES = {
    "ns": ("**faster**", "**slower**"),
    "allocations": ("**fewer**", "**more**"),
    "statements": ("**fewer**", "**more**"),
    "steps": ("**fewer**", "**more**"),
    "bytes": ("**less**", "**more**"),
    "share": ("**less**", "**more**"),
}
# The tables that hold counts, which are the ones that warn, and the others, with the unit of
# each.
COUNTS = {
    "Allocations": "allocations",
    "Allocated bytes": "bytes",
    "Statements": "statements",
    "Steps": "steps",
    "Answer bytes": "bytes",
}
OTHERS = {"Time": "ns", "Memory": "bytes", "Share": "share"}
SYSTEMS = {"Darwin": "macOS"}
# The shape of what --changes keeps.
CHANGES_FORMAT = 1


class Refused(Exception):
    """Why two results, or a part of them, cannot be compared."""


# --- Reading the results ----------------------------------------------------


def opened(path):
    """The result in a file scripts/benchmark.py kept."""
    try:
        with open(path, encoding="utf-8") as file:
            return json.load(file)
    except OSError as error:
        raise Refused(
            f"Could not read {path}: {error.strerror}. If a run was to write it, what that "
            "run printed says why it did not"
        ) from None
    except ValueError as error:
        raise Refused(f"{path} is not a result: {error}") from None


class Run:
    """One result scripts/benchmark.py kept, with the path it is or was at."""

    def __init__(self, side, path, kept):
        self.name = f"the {side}'s {os.path.basename(path)}"
        found = kept.get("format") if isinstance(kept, dict) else None
        if found != benchmark.FORMAT:
            raise Refused(
                f"{path} has the format {found!r}, and this script reads {benchmark.FORMAT}"
            )
        try:
            self.on = {field: kept["metadata"][field] for field in MACHINE}
            self.on.update((field, kept["metadata"].get(field)) for field in GRAPHICS)
            self.commit = kept["metadata"]["commit"]
            self.uncommitted = kept["metadata"]["uncommitted_changes"]
            self.flags = kept["metadata"]["compiler_flags"]
            self.rustc = kept["metadata"]["rustc"]
            self.node = kept["metadata"].get("node")
            self.measured = {found["benchmark"]: found for found in kept["benchmarks"]}
            reasons = {
                (failed["benchmark"], failed.get("workload")): failed["reason"]
                for failed in kept["invalid"]
            }
        except (KeyError, TypeError) as error:
            raise Refused(f"{path} is not a whole result: {error} is missing or wrong") from None
        # Of whole benchmarks, and of single workloads of the ones it did measure.
        self.invalid = {name: reasons[name, part] for name, part in reasons if part is None}
        self.without = {name: reasons[name] for name in reasons if name[1] is not None}

    def names(self):
        return {*self.measured, *self.invalid, *(name for name, _ in self.without)}

    def result(self, name):
        """What it measured of the benchmark `name`, checked again."""
        if name in self.invalid:
            raise Refused(f"{self.name} is invalid: {self.invalid[name]}")
        if name not in self.measured:
            raise Refused(f"{self.name} lacks it")
        try:
            return benchmark.validated(self.measured[name], name)
        except benchmark.Invalid as problem:
            raise Refused(f"{self.name} is invalid: {problem}") from None


def agree(runs, what, value):
    """Refuses the runs unless `value` says the same of each."""
    first = runs[0]
    for run in runs[1:]:
        if value(run) != value(first):
            raise Refused(
                f"{what} is {shown(value(first))} in {first.name} "
                f"and {shown(value(run))} in {run.name}"
            )


def shown(value):
    return json.dumps(value) if isinstance(value, (dict, list)) else str(value)


def read(side, paths):
    return one_build([Run(side, path, opened(path)) for path in paths])


def one_build(runs):
    # One commit and one compiler, or the runs are not of one build.
    agree(runs, "The commit", lambda run: run.commit)
    agree(runs, "The compiler", lambda run: run.rustc)
    return runs


# --- Comparing them ---------------------------------------------------------


def spread(samples):
    """How far apart the middle half of the samples is."""
    if len(samples) < 2:
        return 0
    low, _, high = statistics.quantiles(samples, n=4, method="inclusive")
    return high - low


class Side:
    """What every run of a build measured of one pass of a workload."""

    def __init__(self, workloads):
        runs = [[sample / work["passes"] for sample in work["samples"]] for work in workloads]
        self.samples = [sample for run in runs for sample in run]
        self.medians = [statistics.median(run) for run in runs]
        self.median = statistics.median(self.samples)
        if benchmark.counted(workloads[0]):
            self.noise = max(self.samples) - min(self.samples)
        else:
            self.noise = max(spread(self.samples), max(self.medians) - min(self.medians))


class Change:
    """What the candidate changed in one workload."""

    def __init__(self, name, workload, reference, candidate):
        self.benchmark, self.workload = name, workload["id"]
        self.work, self.unit = workload, workload["unit"]
        self.table = benchmark.title(workload)
        self.counted = benchmark.counted(workload)
        self.reference, self.candidate = reference, candidate
        self.change = candidate.median - reference.median
        self.noisier = max(reference, candidate, key=lambda side: side.noise)

    def assessment(self):
        before, after = self.reference.medians, self.candidate.medians
        if not self.work.get("assessed", True):
            return "not assessed"
        if min(len(before), len(after)) < 2:
            # One run does not show how far two runs of one build differ.
            return "needs a second run"
        if self.counted and not self.change and not self.noisier.noise:
            return "the same"
        apart = min(after) > max(before) or max(after) < min(before)
        if abs(self.change) <= self.noisier.noise or not apart:
            return "within noise"
        return CHANGES[self.unit][self.change > 0]

    def rose(self):
        """Whether it is a count that went up, which is the one change that warns."""
        return self.counted and self.assessment() == CHANGES[self.unit][True]

    def kept(self):
        """What --changes keeps of it."""
        return {
            "benchmark": self.benchmark,
            "workload": self.workload,
            "table": self.table,
            "reference": self.reference.median,
            "candidate": self.candidate.median,
            "noise": self.noisier.noise,
            "assessment": self.assessment().strip("*"),
        }

    def difference(self):
        sign = "-" if self.change < 0 else "+"
        return f"{sign}{benchmark.amount(abs(self.change), self.unit)}"

    def of_reference(self, value, form):
        """The value against the reference's, which may be nothing: a workload may have allocated
        none before, and no frame may have been late."""
        return format(value / self.reference.median, form) if self.reference.median else "-"

    def row(self):
        if self.counted:
            noise = benchmark.varies(self.noisier.samples)
        else:
            noise = self.of_reference(self.noisier.noise, ".1%")
        cells = [
            self.benchmark,
            self.workload,
            benchmark.amount(self.reference.median, self.unit),
            benchmark.amount(self.candidate.median, self.unit),
            self.difference(),
            self.of_reference(self.change, "+.1%"),
            noise,
            f"{len(self.reference.samples)} + {len(self.candidate.samples)}",
            self.assessment(),
        ]
        return f"| {' | '.join(cells)} |"


def compare(name, reference, candidate):
    """What changed in the benchmark's workloads, and why some have no answer."""
    for side, runs in (("reference", reference), ("candidate", candidate)):
        if not any(name in run.names() for run in runs):
            raise Refused(f"the {side} does not have it")
    runs = [*reference, *candidate]
    results = {run: run.result(name) for run in runs}
    for field in BUILD:
        agree(runs, f"its {field}", lambda run: results[run].get(field))
    if name in benchmark.DRIVEN:
        # Part of every time is the script's own, and so Node's.
        agree(runs, "the Node that ran it", lambda run: run.node)
    works = {
        run: {work["id"]: work for work in result["workloads"]} for run, result in results.items()
    }
    without = [part for run in runs for about, part in run.without if about == name]
    changes, refused = [], []
    for identity in dict.fromkeys([*(part for run in runs for part in works[run]), *without]):
        try:
            for run in runs:
                if (name, identity) in run.without:
                    raise Refused(f"{run.name} is invalid: {run.without[name, identity]}")
                if identity not in works[run]:
                    raise Refused(f"{run.name} lacks it")
            for field in WORK:
                agree(runs, f"its {field}", lambda run: works[run][identity].get(field))
        except Refused as problem:
            refused.append((f"{name} {identity}", str(problem)))
            continue
        sides = [Side([works[run][identity] for run in side]) for side in (reference, candidate)]
        changes.append(Change(name, works[reference[0]][identity], *sides))
    return changes, refused


def compare_all(reference, candidate):
    runs = [*reference, *candidate]
    for field in (*MACHINE, *GRAPHICS):
        agree(runs, f"These are from two machines: {field}", lambda run: run.on[field])
    agree(runs, "These are from two kinds of build: compiler_flags", lambda run: run.flags)
    names = sorted({name for run in runs for name in run.names()})
    if not names:
        raise Refused("Neither build measured a benchmark")
    changes, refused = [], []
    for name in names:
        try:
            found, without = compare(name, reference, candidate)
        except Refused as problem:
            refused.append((name, str(problem)))
        else:
            changes += found
            refused += without
    return changes, refused


# --- The report -------------------------------------------------------------


def seconds(runs, field, total):
    """The seconds of the runs' benchmarks, or None when no run says."""
    by_name = {}
    for run in runs:
        for name, result in run.measured.items():
            if isinstance(result.get(field), (int, float)):
                by_name.setdefault(name, []).append(result[field])
    return sum(total(found) for found in by_name.values()) if by_name else None


def took(runs):
    # Every run of a build says how long that one build took.
    parts = [("built in", "build_seconds", max), ("measured in", "run_seconds", sum)]
    found = [(text, seconds(runs, field, total)) for text, field, total in parts]
    return "".join(f", {text} {time:.0f} s" for text, time in found if time is not None)


def described(side, runs):
    changes = " with uncommitted changes" if any(run.uncommitted for run in runs) else ""
    count = f"{len(runs)} run" + ("s" if len(runs) > 1 else "")
    return f"- {side}: {runs[0].commit}{changes}, {runs[0].rustc}, {count}{took(runs)}"


def drawn(on):
    """The line that says what the window was drawn on and by, for results that do."""
    if not any(on[field] for field in GRAPHICS):
        return []
    display, gpu = (on[field] or "unknown" for field in GRAPHICS)
    return ["", f"Display: {display}. Drawn by: {gpu}."]


def warned(changes, refused):
    """The lines above the tables that name every count that rose, or say that none did."""
    counts = [change for change in changes if change.counted]
    rose = [change for change in counts if change.rose()]
    settled = ("the same", "**fewer**", "**less**")
    unsettled = sum(change.assessment() not in settled for change in counts) - len(rose)
    if not counts:
        said = "No count was compared, so all of this is for reference and none of it a warning."
    elif rose:
        said = f"**Warning: {len(rose)} of {len(counts)} counts rose.**"
    else:
        said = f"None of the {len(counts)} counts that were compared rose."
    if unsettled:
        said += f" For {unsettled} it cannot be told."
    if refused:
        said += " What could not be compared is named at the end."
    lines = ["", said, ""] if rose else ["", said]
    for change in rose:
        before, after = (
            benchmark.amount(side.median, change.unit)
            for side in (change.reference, change.candidate)
        )
        share = change.of_reference(change.change, "+.1%")
        lines.append(
            f"- {change.table} of {change.benchmark} {change.workload}: {before} to {after}, "
            f"{change.difference()}" + (f" ({share})" if share != "-" else "")
        )
    return lines


def tables(changes):
    """A table for each measure, so that no two units stand below each other."""
    rows, lines = {}, []
    for change in changes:
        rows.setdefault(change.table, []).append(change.row())
    for heading, found in rows.items():
        lines += [
            "",
            f"### {heading}",
            "",
            "| Benchmark | Workload | Reference | Candidate | Change | Change, % | Noise "
            "| Samples | Assessment |",
            "| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | --- |",
            *found,
        ]
    return lines


def report(reference, candidate, changes, refused):
    on = reference[0].on
    system, _, release = on["os"].partition(" ")
    runner = f", runner image {on['runner_image']}" if on["runner_image"] else ""
    lines = [
        f"## Benchmarks on {SYSTEMS.get(system, system)}",
        "",
        f"{on['cpu']}, {on['cores']} cores, {system} {release} {on['arch']}{runner}. "
        "These numbers compare with no other system's.",
        *drawn(on),
        "",
        described("Reference", reference),
        described("Candidate", candidate),
        *warned(changes, refused),
    ]
    counts = [change for change in changes if change.counted]
    others = [change for change in changes if not change.counted]
    lines += tables(counts)
    if counts and others:
        lines += [
            "",
            "The rest is for reference. It also changes with whatever else the machine does, so "
            "none of it is a warning by itself.",
        ]
    lines += tables(others)
    lines += benchmark.measured(change.work for change in changes)
    if refused:
        lines += ["", "Not compared, so these have no numbers:", ""]
        lines += [f"- {name}: {' '.join(reason.split())}" for name, reason in refused]
    return "\n".join(lines) + "\n"


def main():
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    for side, letter in (("reference", "A"), ("candidate", "B")):
        parser.add_argument(
            f"--{side}",
            nargs="+",
            required=True,
            metavar="result",
            help=f"the results of the {side} ({letter})",
        )
    parser.add_argument(
        "--changes", metavar="file", help="also keep the numbers of the tables here, as JSON"
    )
    options = parser.parse_args()
    try:
        reference = read("reference", options.reference)
        candidate = read("candidate", options.candidate)
        changes, refused = compare_all(reference, candidate)
    except Refused as problem:
        print(f"## Benchmarks\n\nNothing was compared. {problem}.")
        return 1
    print(report(reference, candidate, changes, refused), end="")
    if options.changes and changes:
        kept = {
            "format": CHANGES_FORMAT,
            "changes": [change.kept() for change in changes],
            "not_compared": [name for name, _ in refused],
        }
        with open(options.changes, "w", encoding="utf-8") as file:
            json.dump(kept, file)
    return 1 if refused else 0


if __name__ == "__main__":
    sys.exit(main())
