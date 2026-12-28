#!/usr/bin/env python3
"""Measures how soon tern can be used once it is started, and how much memory it
holds, and prints both as a Markdown table (docs/performance.md, "Desktop benchmarks").

It opens tern's window again and again, which takes the keyboard's focus, so leave
the computer alone meanwhile. tern is built as it ships, with its server and the
packed Claude adapter, and runs on scratch profiles with made-up threads and
stand-ins for the agents. Nothing is clicked.

The result has the shape scripts/benchmark.py keeps, with every sample and what it
ran on. It goes to benchmarks/<time>-desktop.json in the target folder, or where
--output says. With --ab it builds two checkouts of tern, the reference (A) and the
candidate (B), and measures them by turns, A B B A twice. Each turn's result is a
file of its own in the folder --output names, which scripts/benchmark_report.py
compares. What could not be measured is named with the reason, and the exit code is 1.

On Linux without a display it runs in a virtual one (Xvfb).

usage: scripts/benchmark-desktop.py [--output <file>] [startup|memory]
       scripts/benchmark-desktop.py --ab <reference> <candidate> [--output <folder>]
                                    [startup|memory]
"""

import argparse
import collections
import json
import os
import re
import shutil
import signal
import subprocess
import sys
import time

# The scripts it imports would leave a __pycache__ in the tree.
sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))

import benchmark  # noqa: E402
import cargo_path  # noqa: E402
import cargo_slot  # noqa: E402
import desktop_app  # noqa: E402
import desktop_profile  # noqa: E402
import workspace_crates  # noqa: E402

Invalid, Problem = benchmark.Invalid, benchmark.Problem
measure_loop, seed_target = benchmark.measure_loop, benchmark.seed_target

# It goes up when the benchmarks measure another way, such as with another number of
# samples or another time to settle. A workload's goes up with its threads.
VERSION = 1
WORKLOAD = 1

# How often each turn starts tern on each profile, and how often before that uncounted.
STARTS = 5
WARM_UP = 1

# How often each turn reads the memory of a new tern: once nothing has been asked of it
# for a while, the median of the readings of the next five seconds.
MEMORY_STARTS = 2
SETTLE_SECONDS = 10
READINGS, BETWEEN_READINGS = 10, 500

BUILD_SECONDS = 2 * 60 * 60
PACK_SECONDS = 10 * 60

# What a Linux without a display gets, as the check of the installed packages does
# (scripts/check-linux-installation.sh): a virtual one, a bus and a window manager.
VIRTUAL = "1600x1000"
VIRTUAL_DISPLAY = [
    *("xvfb-run", "-a", "-s", f"-screen 0 {VIRTUAL}x24", "dbus-run-session", "--"),
    *("sh", "-c", 'openbox & exec "$0" "$@"'),
]


# --- The build --------------------------------------------------------------


def cargo_build(root, target, variables, *asked):
    """Builds as a release, and returns each program's path and profile by its name."""
    command = [os.environ.get("CARGO") or "cargo", "build", "--release", "--locked", *asked]
    command += ["--message-format", "json-render-diagnostics"]
    env = {**os.environ, **variables, "CARGO_TARGET_DIR": target}
    code, messages, _ = seed_target.finish(
        command, BUILD_SECONDS, cwd=root, env=env, stdout=subprocess.PIPE, encoding="utf-8"
    )
    if code != 0:
        raise Invalid("it did not build; cargo's errors are in the output of the run")
    programs = {}
    for line in messages.splitlines():
        try:
            message = json.loads(line)
        except ValueError:
            continue  # What a build script printed.
        if isinstance(message, dict) and message.get("executable"):
            profile = {"name": "release", **message["profile"]}
            programs[message["target"]["name"]] = (message["executable"], profile)
    return programs


def pack_adapter(root, out):
    """Packs the checkout's Claude adapter, as each platform's bundle does."""
    bash = shutil.which("bash")
    if bash is None:
        raise Invalid("its Claude adapter could not be packed without bash on PATH")
    # Git's bash finds no folder in a path with backslashes.
    command = [bash, "scripts/bundle-bridge.sh", out.replace(os.sep, "/")]
    code, _, _ = seed_target.finish(command, PACK_SECONDS, cwd=root, stdout=sys.stderr)
    if code != 0:
        raise Invalid("its Claude adapter was not packed; the output of the run says why")


class Side:
    """One checkout's tern, built once and measured as often as asked."""

    def __init__(self, root, folder, metadata):
        self.root = root
        self.folder = folder
        self.metadata = {**benchmark.describe(root), **metadata}
        self.facts = {}
        self.problem = None
        self.profile = self.processes = None

    def build(self, target, variables):
        """Builds in `target`, which the sides share, since the dependencies are most of the
        work, and takes the programs from there before the next build replaces them."""
        print(f"Building tern in {self.root}", file=sys.stderr, flush=True)
        start = time.monotonic()
        try:
            built = cargo_build(self.root, target, variables, "-p", "tern", "-p", "tern-server")
            shutil.rmtree(self.folder, ignore_errors=True)
            os.makedirs(self.folder)
            for name in ("tern", "tern-server"):
                if name not in built:
                    raise Invalid(f"cargo named no program for {name}")
                shutil.copy2(built[name][0], self.folder)
            pack_adapter(self.root, os.path.join(self.folder, "bridge"))
        except (Invalid, Problem, OSError) as problem:
            self.problem = problem
            return
        self.program = os.path.join(self.folder, os.path.basename(built["tern"][0]))
        self.facts = {
            "profile": built["tern"][1],
            "build_seconds": benchmark.seconds_since(start),
        }

    def prepare(self, scratch, node, display, processes):
        """Makes the profile of someone who has used tern: what this build leaves of the
        first start, the threads, and what it leaves of the next one."""
        if self.problem is not None:
            return
        self.processes = processes
        bridge = os.path.join(self.folder, "bridge")
        try:
            os.mkdir(scratch)
            self.profile = desktop_profile.Profile(scratch, node, bridge, display)
            self.profile.empty()
            self.start_once(0)
            self.profile.fill()
            self.start_once(desktop_profile.THREADS)
            self.profile.keep()
        except (Invalid, OSError) as problem:
            self.show_log()
            self.problem = problem

    def start(self):
        return desktop_app.App(self.program, self.profile, self.processes)

    def start_once(self, threads):
        with self.start() as app:
            app.thread_list(threads)
            app.stop()

    def show_log(self):
        """Prints the end of what tern-server said in the home as it is now."""
        for folder, _, files in os.walk(self.profile.home) if self.profile else ():
            if "tern-server.log" in files:
                path = os.path.join(folder, "tern-server.log")
                with open(path, encoding="utf-8", errors="replace") as file:
                    print(f"tern-server's log:\n{file.read()[-4000:]}", file=sys.stderr)

    def run(self, names):
        """What it measures this time, as the result to keep."""
        report = {
            "format": benchmark.FORMAT,
            "started": benchmark.now(),
            "metadata": self.metadata,
            "benchmarks": [],
            "invalid": [],
        }
        for name in names:
            print(f"Running {name} in {self.root}", file=sys.stderr, flush=True)
            start = time.monotonic()
            try:
                if self.problem is not None:
                    raise self.problem
                workloads, missing = BENCHMARKS[name](self)
                document = {"format": benchmark.FORMAT, "benchmark": name, "version": VERSION}
                document = benchmark.validated({**document, "workloads": workloads}, name)
            except (Invalid, Problem, OSError) as problem:
                if self.problem is None:
                    self.show_log()
                report["invalid"].append({"benchmark": name, "reason": str(problem)})
                continue
            taken = {"run_seconds": benchmark.seconds_since(start)}
            report["benchmarks"].append({**document, **self.facts, **taken})
            report["invalid"] += [
                {"benchmark": name, "workload": workload, "reason": reason}
                for workload, reason in missing.items()
            ]
        return report


# --- The benchmarks ---------------------------------------------------------


def workload(identity, counts, samples, **more):
    made = {"id": identity, "version": WORKLOAD, "counts": counts, "unit": "ns", "warm_up": 0}
    if counts.get("threads"):
        digest = benchmark.digest(desktop_profile.RECORDING, benchmark.ROOT)
        made.update(fixture=desktop_profile.RECORDING, fixture_sha256=digest)
    return {**made, "passes": 1, "samples": samples, **more}


class Shown:
    """The rows of the opened thread, which have to be the same each time."""

    def __init__(self):
        self.rows = None

    def check(self, rows):
        if self.rows not in (None, rows):
            raise Invalid(f"tern showed {rows} rows of a thread that had {self.rows} before")
        self.rows = rows


HOLDS = {"projects": desktop_profile.PROJECTS, "threads": desktop_profile.THREADS}


def startup(side):
    """Starts tern on an empty home, on one it has been used in, and there once more, and
    times how soon each shows a frame, the thread list and the thread asked for."""
    times, missing, shown = collections.defaultdict(list), {}, Shown()
    for number in range(WARM_UP + STARTS):
        for profile in ("fresh", "existing", "restart"):
            if profile == "fresh":
                side.profile.empty()
            elif profile == "existing":
                side.profile.restore()
            with side.start() as app:
                found = {"first-frame": app.first_frame()}
                used = profile != "fresh"
                found["thread-list"] = app.thread_list(HOLDS["threads"] if used else 0)
                if used:
                    try:
                        found["conversation"], rows = app.open(desktop_profile.LONG_THREAD)
                        shown.check(rows)
                    except desktop_app.Unsupported as problem:
                        missing[f"{profile}/conversation"] = str(problem)
                app.stop()
            if number >= WARM_UP:
                for milestone, taken in found.items():
                    times[f"{profile}/{milestone}"].append(taken)

    def counts(identity):
        if identity.startswith("fresh/"):
            return {"starts": 1}
        return {**HOLDS, "rows": shown.rows} if identity.endswith("/conversation") else HOLDS

    workloads = [
        workload(identity, counts(identity), samples, warm_up=WARM_UP)
        for identity, samples in times.items()
    ]
    return workloads, missing


def memory(side):
    """Reads what tern and its processes hold once it is idle, with a thread open, and back
    at the start screen."""
    sizes, missing, shown = collections.defaultdict(list), {}, Shown()

    def read(app, moment):
        time.sleep(SETTLE_SECONDS)
        for part, size in app.memory(READINGS, BETWEEN_READINGS).items():
            sizes[f"{moment}/{part}"].append(size)

    for _ in range(MEMORY_STARTS):
        side.profile.restore()
        with side.start() as app:
            app.thread_list(HOLDS["threads"])
            read(app, "idle")
            try:
                shown.check(app.open(desktop_profile.LONG_THREAD)[1])
                read(app, "loaded")
                app.close()
                read(app, "retained")
            except desktop_app.Unsupported as problem:
                for moment in ("loaded", "retained"):
                    for part in desktop_app.PARTS:
                        missing[f"{moment}/{part}"] = str(problem)
            app.stop()
    workloads = []
    for identity, samples in sizes.items():
        if len(samples) < MEMORY_STARTS:
            missing[identity] = f"it ran in {len(samples)} of {MEMORY_STARTS} starts"
            continue
        counts = HOLDS if identity.startswith("idle/") else {**HOLDS, "rows": shown.rows}
        measure = side.processes.measure
        workloads.append(workload(identity, counts, samples, unit="bytes", measure=measure))
    return workloads, missing


BENCHMARKS = {"tern/startup": startup, "tern/memory": memory}


# --- The display and the GPU ------------------------------------------------


def graphics():
    """What the window is drawn on and by, as the system names them, or None for what it
    does not say. Whether tern can draw there shows when it starts."""
    if sys.platform == "darwin":
        command, read = ["/usr/sbin/system_profiler", "-json", "SPDisplaysDataType"], macos_graphics
    elif os.name == "nt":
        ask = (
            "Get-CimInstance Win32_VideoController | Select-Object Name,"
            "CurrentHorizontalResolution,CurrentVerticalResolution | ConvertTo-Json"
        )
        command, read = ["powershell", "-NoProfile", "-Command", ask], windows_graphics
    else:
        command, read = ["vulkaninfo", "--summary"], linux_graphics
    try:
        display, gpu = read(measure_loop.answer(command))
    except (Problem, ValueError, KeyError, TypeError, AttributeError):
        display = gpu = None
    if sys.platform.startswith("linux"):
        wayland = "Wayland" if os.environ.get("WAYLAND_DISPLAY") else "X11"
        display = os.environ.get("TERN_BENCHMARK_DISPLAY") or wayland
    return {"display": display or None, "gpu": gpu or None}


def macos_graphics(printed):
    cards = json.loads(printed)["SPDisplaysDataType"]
    displays = [
        display.get("_spdisplays_resolution") or display["_name"]
        for card in cards
        for display in card.get("spdisplays_ndrvs", [])
    ]
    return ", ".join(displays), ", ".join(card.get("sppci_model", "") for card in cards)


def windows_graphics(printed):
    cards = json.loads(printed)
    cards = cards if isinstance(cards, list) else [cards]
    fields = ("CurrentHorizontalResolution", "CurrentVerticalResolution")
    sizes = [[card[field] for field in fields] for card in cards]
    displays = [f"{width}x{height}" for width, height in sizes if width and height]
    return ", ".join(displays), ", ".join(card["Name"] for card in cards)


def linux_graphics(printed):
    names = re.findall(r"deviceName\s*=\s*(.+)", printed)
    return None, ", ".join(dict.fromkeys(name.strip() for name in names))


def virtual_display():
    """Runs this again in a virtual display, on a Linux that has none."""
    if not sys.platform.startswith("linux"):
        return
    if os.environ.get("DISPLAY") or os.environ.get("WAYLAND_DISPLAY"):
        return
    for program in ("xvfb-run", "dbus-run-session"):
        if shutil.which(program) is None:
            raise Problem(
                f"There is no display, and no {program} to run a virtual one with. Install "
                "xvfb, openbox, dbus and mesa-vulkan-drivers, as Debian and Ubuntu name them."
            )
    os.environ["TERN_BENCHMARK_DISPLAY"] = f"Xvfb {VIRTUAL}"
    os.execvp(VIRTUAL_DISPLAY[0], [*VIRTUAL_DISPLAY, sys.executable, *sys.argv])


# --- The run ----------------------------------------------------------------


def target_folder(root):
    try:
        metadata = workspace_crates.metadata(root, os.environ.get("CARGO") or "cargo")
    except workspace_crates.Unreadable as problem:
        raise Problem(str(problem)) from None
    return metadata["target_directory"]


def measure(roots, names, output, window):
    """Builds and measures the checkouts in `roots`, by the name of their side: one, or both
    that --ab compares. Returns the results and where they are kept."""
    node = os.environ.get("TERN_NODE") or shutil.which("node")
    if node is None:
        raise Problem("tern's server needs Node 18.14 or later. Put it on PATH.")
    both = len(roots) > 1
    target = target_folder(list(roots.values())[-1])
    folder = os.path.join(target, "benchmark-desktop")
    if output is None:
        kept = f"{benchmark.now()}-desktop"
        output = os.path.join(target, "benchmarks", kept if both else f"{kept}.json")
    if both:
        benchmark.claim(output)
        # Not among this checkout's own builds, since each side replaces the other's.
        target = os.path.join(folder, "target")
    else:
        os.makedirs(os.path.dirname(os.path.abspath(output)), exist_ok=True)
    on = {"node": measure_loop.answer([node, "--version"]), **graphics()}
    print(f"Display: {on['display']}. Drawn by: {on['gpu']}.", file=sys.stderr, flush=True)
    sides = {name: Side(root, os.path.join(folder, name), on) for name, root in roots.items()}
    holding = ["cargo", "build", "--release", "-p", "tern"]
    with cargo_slot.held(holding, benchmark.ROOT) as variables:
        for side in sides.values():
            side.build(target, variables)
        asked = ("-p", "tern-process-memory", "--example", "process_tree")
        try:
            reader = cargo_build(benchmark.ROOT, target, variables, *asked)["process_tree"][0]
        except (Invalid, KeyError):
            raise Problem("The program that reads the memory of processes did not build.") from None
        with measure_loop.scratch("tern-desktop-") as scratch:
            for name, side in sides.items():
                processes = desktop_app.Processes([reader])
                side.prepare(os.path.join(scratch, name), node, window, processes)
            if both:
                return benchmark.take_turns(lambda name: sides[name].run(names), output), output
            [side] = sides.values()
            report = side.run(names)
    benchmark.keep(report, output)
    return [report], output


def main():
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument(
        "benchmarks",
        nargs="*",
        metavar="startup|memory",
        help="run only this one (default: both)",
    )
    parser.add_argument(
        "--ab",
        nargs=2,
        metavar=("reference", "candidate"),
        help="measure the tern of these two checkouts by turns",
    )
    parser.add_argument(
        "--output", metavar="path", help="where to keep the result: a file, or a folder with --ab"
    )
    parser.add_argument(
        "--display",
        metavar="id",
        help="open the windows on this display, named as `display` in the window.json tern "
        "writes in its folder once its window was on it (default: the main one)",
    )
    options = parser.parse_args()
    names = [f"tern/{name}" for name in options.benchmarks] or list(BENCHMARKS)
    unknown = sorted(set(names) - set(BENCHMARKS))
    if unknown:
        parser.error(f"there is no {', '.join(unknown)}, only {', '.join(BENCHMARKS)}")
    # Ends as Ctrl-C does, so what it runs is stopped too.
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(143))
    if options.ab:
        roots = dict(zip(("reference", "candidate"), map(os.path.abspath, options.ab)))
    else:
        roots = {"programs": benchmark.ROOT}
    try:
        virtual_display()
        cargo_path.ensure()
        reports, output = measure(roots, names, options.output, options.display)
    except Problem as problem:
        sys.exit(str(problem))
    except OSError as error:
        sys.exit(f"benchmark-desktop: {error}")
    except KeyboardInterrupt:
        return 130
    if not options.ab:
        print(benchmark.table(reports[0]), end="")
    print(f"\nKept in {output}", file=sys.stderr)
    return 1 if any(report["invalid"] for report in reports) else 0


if __name__ == "__main__":
    sys.exit(main())
