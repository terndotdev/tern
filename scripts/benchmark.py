#!/usr/bin/env python3
"""Runs the workspace's benchmarks and prints what they measured as a Markdown table.

A benchmark is a `[[bench]]` target that prints its result as one JSON document.
docs/performance.md has the format, what each number means and what it can be
compared with. Each target is built with `cargo bench` and then run on a scratch
HOME, with TERN_KEYCHAIN=off and without the variables that lead to a person's
own accounts. It holds a build slot (scripts/cargo-slot) meanwhile, but a build
in another slot still slows it down, so run it with nothing else building.

The table goes to standard output. The result behind it, with every sample and
what it ran on, is kept in benchmarks/<time>.json in the target folder, or where
--output says. A benchmark that fails, or prints anything but a valid result, is
named under the table, and the exit code is 1.

With --ab it runs the benchmarks of two checkouts of tern, the reference (A) and
the candidate (B), and prints no table. Both are built first, each in a target
folder of its own, and then run by turns, A B B A twice, so a machine that slows
down or speeds up meanwhile does so for both. Each turn's result is a file of its
own in the folder --output names, which scripts/benchmark_report.py compares.

usage: scripts/benchmark.py [--output <file>]                       every benchmark
       scripts/benchmark.py [--output <file>] <crate>/<target>...   only these
       scripts/benchmark.py --ab <reference> <candidate> [--output <folder>] [<crate>/<target>...]
"""

import argparse
import hashlib
import importlib.machinery
import importlib.util
import json
import math
import os
import platform
import signal
import statistics
import subprocess
import sys
import time

# The scripts it imports would leave a __pycache__ in the tree.
sys.dont_write_bytecode = True

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
SCRIPTS = os.path.join(ROOT, "scripts")
sys.path.insert(0, SCRIPTS)

import cargo_path  # noqa: E402
import cargo_slot  # noqa: E402
import workspace_crates  # noqa: E402

loader = importlib.machinery.SourceFileLoader(
    "measure_loop", os.path.join(SCRIPTS, "measure-loop.py")
)
measure_loop = importlib.util.module_from_spec(
    importlib.util.spec_from_loader("measure_loop", loader)
)
loader.exec_module(measure_loop)
seed_target, verify = measure_loop.seed_target, measure_loop.verify

Problem = seed_target.Problem

# The shape of what a target prints and of what this script keeps.
FORMAT = 1
# Times in nanoseconds, and memory, whose workloads say which measure of it.
UNITS = ("ns", "bytes")
# The counts the table divides the time by, with the heading of each.
RATES = {"frames": "Per frame", "bytes": "Per byte"}

# Whose turn it is with --ab. Both run as often and, on average, as early.
TURNS = ("reference", "candidate", "candidate", "reference") * 2

# Each is many times what the slowest one takes, so only a stall reaches it.
BUILD_SECONDS = 60 * 60
RUN_SECONDS = 10 * 60


class Invalid(Exception):
    """Why a benchmark has no result that counts."""


# --- The environment --------------------------------------------------------


def isolated(scratch):
    """This environment with every folder a program keeps a person's files in
    moved into `scratch`, and cargo and rustup still where they are."""
    person = os.path.expanduser("~")
    env = verify.test_environment(
        scratch,
        {
            "CARGO_HOME": os.path.join(person, ".cargo"),
            "RUSTUP_HOME": os.path.join(person, ".rustup"),
            **os.environ,
        },
    )
    env["USERPROFILE"] = scratch
    folders = {
        "APPDATA": ("AppData", "Roaming"),
        "LOCALAPPDATA": ("AppData", "Local"),
        "XDG_CACHE_HOME": ("xdg", "cache"),
        "XDG_CONFIG_HOME": ("xdg", "config"),
        "XDG_DATA_HOME": ("xdg", "data"),
        "XDG_RUNTIME_DIR": ("xdg", "runtime"),
        "XDG_STATE_HOME": ("xdg", "state"),
    }
    for name, parts in folders.items():
        env[name] = os.path.join(scratch, *parts)
        os.makedirs(env[name], mode=0o700)
    return env


def cpu():
    if sys.platform == "darwin":
        return measure_loop.answer(["/usr/sbin/sysctl", "-n", "machdep.cpu.brand_string"])
    try:
        with open("/proc/cpuinfo", encoding="utf-8") as file:
            for line in file:
                name, _, value = line.partition(":")
                if name.strip() == "model name":
                    return value.strip()
    except OSError:
        pass  # Not Linux.
    return platform.processor() or platform.machine()


def describe(root):
    """What the results of the checkout at `root` were measured from and on."""

    def answer(*command):
        return measure_loop.answer(command, root)

    runner = [os.environ.get(name) for name in ("ImageOS", "ImageVersion")]
    return {
        "commit": answer("git", "rev-parse", "HEAD"),
        "uncommitted_changes": bool(answer("git", "status", "--porcelain")),
        "rustc": answer(os.environ.get("RUSTC") or "rustc", "--version"),
        "cargo": answer(os.environ.get("CARGO") or "cargo", "--version"),
        "compiler_flags": seed_target.flags(),
        "python": platform.python_version(),
        "os": f"{platform.system()} {platform.release()}",
        "arch": platform.machine(),
        "cpu": cpu(),
        "cores": os.cpu_count(),
        # GitHub's hosted runners name their image. Elsewhere there is none.
        "runner_image": " ".join(filter(None, runner)) or None,
    }


# --- One benchmark ----------------------------------------------------------


def targets(metadata):
    """Every benchmark as `<crate>/<target>`, with its crate and target."""
    return {
        f"{package['name']}/{target['name']}": (package["name"], target["name"])
        for package in metadata["packages"]
        for target in package["targets"]
        if "bench" in target["kind"]
    }


def built(messages, target):
    """The program and profile of `target` in what cargo printed as JSON lines."""
    for line in messages.splitlines():
        try:
            message = json.loads(line)
        except ValueError:
            continue  # What a build script printed.
        if (
            isinstance(message, dict)
            and message.get("reason") == "compiler-artifact"
            and message["target"]["kind"] == ["bench"]
            and message["target"]["name"] == target
            and message.get("executable")
        ):
            return message["executable"], {"name": "bench", **message["profile"]}
    raise Invalid("cargo named no program for it")


def build(package, target, env, root):
    command = [os.environ.get("CARGO") or "cargo", "bench", "--locked", "-p", package]
    command += ["--bench", target, "--no-run", "--message-format", "json-render-diagnostics"]
    code, messages, _ = seed_target.finish(
        command, BUILD_SECONDS, cwd=root, env=env, stdout=subprocess.PIPE, encoding="utf-8"
    )
    if code != 0:
        raise Invalid("it did not build; cargo's errors are in the output of the run")
    return built(messages, target)


def execute(program, env, root):
    """What the benchmark printed, once it ended well."""
    code, output, errors = seed_target.finish(
        # As cargo starts it.
        [program, "--bench"],
        RUN_SECONDS,
        cwd=root,
        env=env,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        encoding="utf-8",
        errors="replace",
    )
    if code != 0:
        raise Invalid(f"it failed with exit code {code}: {errors.strip()[-2000:] or 'no message'}")
    return output


def digest(fixture, root):
    try:
        with open(os.path.join(root, fixture), "rb") as file:
            return hashlib.sha256(file.read()).hexdigest()
    except OSError as error:
        raise Invalid(f"could not read its fixture {fixture}: {error.strerror}") from None


class Checkout:
    """A checkout of tern whose benchmarks are built once and run as often as asked."""

    def __init__(self, root, side=None):
        self.root = root
        try:
            metadata = workspace_crates.metadata(root, os.environ.get("CARGO") or "cargo")
        except workspace_crates.Unreadable as problem:
            raise Problem(str(problem)) from None
        self.targets = targets(metadata)
        self.target_folder = metadata["target_directory"]
        self.variables = {}
        if side is not None:
            # Cargo names what it builds by the crate, not by the checkout, so two
            # that share a target folder would take each other's programs away.
            self.target_folder = os.path.join(self.target_folder, "benchmark-ab", side)
            self.variables["CARGO_TARGET_DIR"] = self.target_folder
        self.metadata = describe(root)
        self.programs = {}

    def build(self, names, variables):
        """Builds the benchmarks in `names` this checkout has."""
        for name in filter(self.targets.__contains__, names):
            print(f"Building {name} in {self.root}", file=sys.stderr, flush=True)
            start = time.monotonic()
            try:
                with measure_loop.scratch("tern-benchmark-") as scratch:
                    env = {**isolated(scratch), **variables, **self.variables}
                    program, profile = build(*self.targets[name], env, self.root)
            except (Invalid, Problem) as problem:
                self.programs[name] = problem
                continue
            facts = {"profile": profile, "build_seconds": seconds_since(start)}
            self.programs[name] = (program, facts)

    def run(self, variables):
        """What the benchmarks it built measure this time, as the result to keep."""
        report = {
            "format": FORMAT,
            "started": now(),
            "metadata": self.metadata,
            "benchmarks": [],
            "invalid": [],
        }
        for name, built_as in self.programs.items():
            try:
                report["benchmarks"].append(self.run_one(name, built_as, variables))
            except (Invalid, Problem) as problem:
                report["invalid"].append({"benchmark": name, "reason": str(problem)})
        return report

    def run_one(self, name, built_as, variables):
        if isinstance(built_as, Exception):
            raise built_as
        program, facts = built_as
        print(f"Running {name} in {self.root}", file=sys.stderr, flush=True)
        with measure_loop.scratch("tern-benchmark-") as scratch:
            start = time.monotonic()
            output = execute(program, {**isolated(scratch), **variables}, self.root)
            facts = {**facts, "run_seconds": seconds_since(start)}
        result = read(output, name)
        for workload in result["workloads"]:
            if "fixture" in workload:
                workload["fixture_sha256"] = digest(workload["fixture"], self.root)
        return {**result, **facts}


def seconds_since(start):
    return round(time.monotonic() - start, 1)


def now():
    return time.strftime("%Y-%m-%dT%H%M%SZ", time.gmtime())


# --- The result it printed --------------------------------------------------


def read(output, name):
    """The result in what the benchmark `name` printed, checked against the format."""

    def refuse(constant):
        raise ValueError(f"{constant} is not a number")

    try:
        result = json.loads(output, parse_constant=refuse)
    except ValueError as error:
        raise Invalid(f"it did not print its result as JSON: {error}") from None
    return validated(result, name)


def validated(result, name):
    """The result of the benchmark `name`, once every part of it is what the format says."""
    if not isinstance(result, dict) or result.get("format") != FORMAT:
        found = result.get("format") if isinstance(result, dict) else None
        raise Invalid(f"its format is {found!r}, and this script reads {FORMAT}")
    if result.get("benchmark") != name:
        raise Invalid(f"it calls itself {result.get('benchmark')!r}")
    check_whole(result, "version", 1)
    workloads = result.get("workloads")
    if not isinstance(workloads, list) or not workloads:
        raise Invalid("it has no workloads")
    seen = set()
    for workload in workloads:
        identity = workload.get("id") if isinstance(workload, dict) else None
        if not isinstance(identity, str) or not identity:
            raise Invalid("a workload has no id")
        if identity in seen:
            raise Invalid(f"two workloads are called {identity}")
        seen.add(identity)
        try:
            check(workload)
        except Invalid as problem:
            raise Invalid(f"{identity}: {problem}") from None
    return result


def check(workload):
    for field, least in (("version", 1), ("warm_up", 0), ("passes", 1)):
        check_whole(workload, field, least)
    if workload.get("unit") not in UNITS:
        raise Invalid(f"unit is {workload.get('unit')!r}, not one of {', '.join(UNITS)}")
    if "fixture" in workload and not isinstance(workload["fixture"], str):
        raise Invalid(f"fixture is {workload['fixture']!r}, not a path")
    measure = workload.get("measure")
    if workload["unit"] == "bytes" and not (isinstance(measure, str) and measure):
        raise Invalid(f"measure is {measure!r}, which does not name what the bytes count")
    counts = workload.get("counts")
    if not isinstance(counts, dict) or not any(counts.values()):
        raise Invalid("it counts no work")
    for name in counts:
        check_whole(counts, name, 0)
    samples = workload.get("samples")
    if not isinstance(samples, list) or not samples:
        raise Invalid("it has no samples")
    for sample in samples:
        if type(sample) not in (int, float) or not math.isfinite(sample) or sample <= 0:
            raise Invalid(f"a sample is {sample!r}, not a positive number")


def check_whole(holder, field, least):
    value = holder.get(field)
    # A bool is an int to Python.
    if type(value) is not int or value < least:
        raise Invalid(f"{field} is {value!r}, not a whole number from {least} up")


# --- The report -------------------------------------------------------------


def duration(nanoseconds):
    for unit, size in (("s", 1e9), ("ms", 1e6), ("us", 1e3)):
        if nanoseconds >= size:
            return f"{nanoseconds / size:.2f} {unit}"
    return f"{nanoseconds:.3f} ns"


def amount(value, unit):
    """A time or an amount of memory as a person reads it."""
    return duration(value) if unit == "ns" else f"{value / 1e6:.2f} MB"


def spread(samples):
    """How far apart the middle half of the samples is, against their median."""
    if len(samples) < 2:
        return "-"
    low, middle, high = statistics.quantiles(samples, n=4, method="inclusive")
    return f"{(high - low) / middle:.1%}"


def row(benchmark, workload):
    counts, unit = workload["counts"], workload["unit"]
    one_pass = statistics.median(workload["samples"]) / workload["passes"]
    cells = [
        f"{benchmark['benchmark']} v{benchmark['version']}",
        f"{workload['id']} v{workload['version']}",
        ", ".join(f"{count:,} {name}" for name, count in counts.items()),
        amount(one_pass, unit),
        *(amount(one_pass / counts[name], unit) if counts.get(name) else "-" for name in RATES),
        spread(workload["samples"]),
    ]
    return f"| {' | '.join(cells)} |"


def table(report):
    on = report["metadata"]
    changes = " with uncommitted changes" if on["uncommitted_changes"] else ""
    runner = f", runner image {on['runner_image']}" if on["runner_image"] else ""
    lines = [
        f"Commit {on['commit']}{changes}, {on['cpu']}, {on['os']} {on['arch']}{runner}, "
        f"{on['rustc']}."
    ]
    if report["benchmarks"]:
        rates = " | ".join(RATES.values())
        lines += [
            "",
            f"| Benchmark | Workload | One pass | Median | {rates} | Spread |",
            f"| --- | --- | --- | ---: |{' ---: |' * len(RATES)} ---: |",
        ]
        lines += [
            row(benchmark, workload)
            for benchmark in report["benchmarks"]
            for workload in benchmark["workloads"]
        ]
        lines += measured(
            workload for benchmark in report["benchmarks"] for workload in benchmark["workloads"]
        )
    if report["invalid"]:
        lines += ["", "Invalid, so these have no numbers:", ""]
        lines += [
            f"- {name_of(failed)}: {' '.join(failed['reason'].split())}"
            for failed in report["invalid"]
        ]
    return "\n".join(lines) + "\n"


def measured(workloads):
    """The line under a table that says what its memory is, or none without any."""
    measures = sorted({work["measure"] for work in workloads if work.get("measure")})
    return ["", f"Memory is the {' and the '.join(measures)} of each process."] if measures else []


def name_of(failed):
    """What an entry of `invalid` is about: a benchmark, or one workload of it."""
    return " ".join(filter(None, (failed["benchmark"], failed.get("workload"))))


def chosen(only, found):
    """The benchmarks to run: those in `only`, or everything in `found`."""
    if not found:
        raise Problem("No crate of this workspace has a benchmark.")
    unknown = sorted(set(only) - set(found))
    if unknown:
        raise Problem(
            f"No benchmark is named {', '.join(unknown)}. These are: {', '.join(sorted(found))}."
        )
    return sorted(set(only) or found)


def keep(report, output):
    with open(output, "w", encoding="utf-8") as file:
        json.dump(report, file, indent=2)
        file.write("\n")


def measure(only, output):
    checkout = Checkout(ROOT)
    names = chosen(only, checkout.targets)
    if output is None:
        output = os.path.join(checkout.target_folder, "benchmarks", f"{now()}.json")
    # Before the run, so a folder it cannot make does not lose what was measured.
    os.makedirs(os.path.dirname(os.path.abspath(output)), exist_ok=True)
    with cargo_slot.held(["cargo", "bench", *names], ROOT) as variables:
        checkout.build(names, variables)
        report = checkout.run(variables)
    keep(report, output)
    return report, output


def measure_both(reference, candidate, only, output):
    """Runs the benchmarks of both checkouts by turns and keeps each turn's result.

    A benchmark only one of them has runs there alone, and the comparison says
    that the other lacks it.
    """
    sides = {
        "reference": Checkout(os.path.abspath(reference), "reference"),
        "candidate": Checkout(os.path.abspath(candidate), "candidate"),
    }
    names = chosen(only, {name for side in sides.values() for name in side.targets})
    if output is None:
        output = os.path.join(sides["candidate"].target_folder, "results", now())
    claim(output)
    with cargo_slot.held(["cargo", "bench", *names], ROOT) as variables:
        for side in sides.values():
            side.build(names, variables)
        return take_turns(lambda name: sides[name].run(variables), output), output


def claim(folder):
    """Makes the folder for the results of one comparison, which holds nothing else."""
    os.makedirs(folder, exist_ok=True)
    if os.listdir(folder):
        raise Problem(f"{folder} already holds files. Name a folder that is new or empty.")


def take_turns(run, folder):
    """Has `run` measure the side it is told, by turns, and keeps each turn's result."""
    reports = []
    for turn, name in enumerate(TURNS, 1):
        print(f"Turn {turn} of {len(TURNS)}: the {name}", file=sys.stderr, flush=True)
        reports.append(run(name))
        keep(reports[-1], os.path.join(folder, f"{turn}-{name}.json"))
    return reports


def main():
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument(
        "benchmarks", nargs="*", metavar="crate/target", help="run only these benchmarks"
    )
    parser.add_argument(
        "--ab",
        nargs=2,
        metavar=("reference", "candidate"),
        help="run the benchmarks of these two checkouts by turns",
    )
    parser.add_argument(
        "--output", metavar="path", help="where to keep the result: a file, or a folder with --ab"
    )
    options = parser.parse_args()
    # Ends as Ctrl-C does, so the program it runs is stopped too.
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(143))
    try:
        cargo_path.ensure()
        if options.ab:
            reports, output = measure_both(*options.ab, options.benchmarks, options.output)
        else:
            report, output = measure(options.benchmarks, options.output)
            reports = [report]
    except Problem as problem:
        sys.exit(str(problem))
    except OSError as error:
        sys.exit(f"benchmark: {error}")
    except KeyboardInterrupt:
        return 130
    if not options.ab:
        print(table(report), end="")
    print(f"\nKept in {output}", file=sys.stderr)
    return 1 if any(report["invalid"] for report in reports) else 0


if __name__ == "__main__":
    sys.exit(main())
