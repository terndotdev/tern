#!/usr/bin/env python3
"""Measures how soon tern can be used once it is started, how much memory it holds, and
how long conversations open and scroll, and prints it as a Markdown table
(docs/performance.md, "Desktop benchmarks").

It opens tern's window again and again, which takes the keyboard's focus, so leave
the computer alone meanwhile. tern is built as it ships, with its server and the
packed Claude adapter, and runs on scratch profiles with made-up threads and
stand-ins for the agents. Nothing is clicked, and the pointer stays where it is.

The result has the shape scripts/benchmark.py keeps, with every sample and what it
ran on. It goes to benchmarks/<time>-desktop.json in the target folder, or where
--output says. With --ab it builds two checkouts of tern, the reference (A) and the
candidate (B), and measures them by turns, A B B A twice. Each turn's result is a
file of its own in the folder --output names, which scripts/benchmark_report.py
compares. What could not be measured is named with the reason, and the exit code is 1.

On Linux without a display it runs in a virtual one (Xvfb).

usage: scripts/benchmark-desktop.py [--output <file>] [startup|memory|scrolling]...
       scripts/benchmark-desktop.py --ab <reference> <candidate> [--output <folder>]
                                    [startup|memory|scrolling]...
"""

import argparse
import collections
import contextlib
import json
import os
import pathlib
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
import desktop_display  # noqa: E402
import desktop_profile  # noqa: E402
import desktop_scroll  # noqa: E402
import desktop_threads  # noqa: E402
import workspace_crates  # noqa: E402

Invalid, Problem = benchmark.Invalid, benchmark.Problem
measure_loop, seed_target = benchmark.measure_loop, benchmark.seed_target

# The version of each benchmark. It goes up when that one measures another way, such as with
# another number of samples or another time to settle, and its history then starts anew. A
# workload's goes up with its threads.
VERSIONS = {"tern/startup": 1, "tern/memory": 2, "tern/scrolling": 2}
WORKLOAD = 1

# How often each turn starts tern on each profile, and how often before that uncounted.
STARTS = 5
WARM_UP = 1

# How often each turn reads the memory of a new tern: once nothing has been asked of it
# for a while, the median of the readings of the next five seconds.
MEMORY_STARTS = 2
SETTLE_SECONDS = 10
READINGS, BETWEEN_READINGS = 10, 500

# How long the pages in view may take to be pictured, once the conversation rests.
PICTURED_SECONDS = 30

# How often each turn opens each long conversation, in a new tern, and scrolls it.
PASSES = 2
# How long a new tern rests between its thread list and the conversation it opens. Its server
# lists the agents it found a moment after it started. The threads' agent is none of them, and a
# notice above the composer then says so and leaves the conversation less height. On the Windows
# runner the height fell by 66 points while it was measured, which made it invalid. That this
# was the notice, coming late, follows from its height and the code. Nobody saw it. Nothing tern
# prints says when the list is there, so the rest is no guarantee: a conversation whose height
# still changes stays invalid (`check` in scripts/desktop_scroll.py).
REST_SECONDS = 3

BUILD_SECONDS = 2 * 60 * 60
PACK_SECONDS = 10 * 60
SEARCH_SECONDS = 2 * 60


# --- The build --------------------------------------------------------------


def cargo_build(root, target, variables, *asked, anew=False):
    """Builds as a release, and returns each program's path and profile by its name. With
    `anew`, nothing that was built of tern's own crates before is used (`benchmark.forget`)."""
    command = [os.environ.get("CARGO") or "cargo", "build", "--release", "--locked", *asked]
    command += ["--message-format", "json-render-diagnostics"]
    env = {**os.environ, **variables, "CARGO_TARGET_DIR": target}
    if anew:
        benchmark.forget(root, env)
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
    bash = find_bash()
    if bash is None:
        needs = "Git for Windows" if os.name == "nt" else "bash on PATH"
        raise Invalid(f"its Claude adapter could not be packed without {needs}")
    # Git's bash finds no folder in a path with backslashes.
    command = [bash, "scripts/bundle-bridge.sh", out.replace(os.sep, "/")]
    code, _, _ = seed_target.finish(command, PACK_SECONDS, cwd=root, stdout=sys.stderr)
    if code != 0:
        raise Invalid("its Claude adapter was not packed; the output of the run says why")


def find_bash():
    """The bash that runs the scripts. On Windows it is Git's, which a PATH from outside Git
    does not hold: the one there is in System32, and runs in WSL."""
    if os.name != "nt":
        return shutil.which("bash")
    # Asked, since the git on PATH may be a stand-in elsewhere.
    git = pathlib.Path(measure_loop.answer(["git", "--exec-path"]))
    for folder in git.parents:
        if (folder / "bin" / "bash.exe").is_file():
            return str(folder / "bin" / "bash.exe")
    return None


def writes_start_menu(root):
    """Whether this checkout's tern puts a shortcut in the person's Start menu on Windows,
    whatever home it is given: every one from before #1213 does, which knows no
    TERN_NOTIFICATIONS=off."""
    asked = ["git", "grep", "-q", "TERN_NOTIFICATIONS", "--", "crates"]
    code, _, errors = seed_target.finish(
        asked, SEARCH_SECONDS, cwd=root, stderr=subprocess.PIPE, text=True
    )
    if code not in (0, 1):
        raise Invalid(f"git could not search its source: {errors.strip()}")
    return code == 1


class Side:
    """One checkout's tern, built once and measured as often as asked.

    `folder` gets its programs, and cargo builds them in `target`. With `anew` it compiles
    tern's own crates there whatever it built before, since another checkout may have been
    built there (`benchmark.forget`).
    """

    def __init__(self, root, folder, target, metadata, anew=False):
        self.root = root
        self.folder = folder
        self.target = target
        self.anew = anew
        self.metadata = {**benchmark.describe(root), **metadata}
        self.facts = {}
        self.problem = None
        self.profile = self.processes = None
        self.conversations = {}

    def build(self, variables):
        """Builds the programs, and puts them beside its packed adapter."""
        print(f"Building tern in {self.root}", file=sys.stderr, flush=True)
        start = time.monotonic()
        try:
            if os.name == "nt" and writes_start_menu(self.root):
                raise Invalid(
                    "on Windows a build from before #1213 is not started, since it would put a "
                    "shortcut in your Start menu"
                )
            asked = ("-p", "tern", "-p", "tern-server")
            built = cargo_build(self.root, self.target, variables, *asked, anew=self.anew)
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

    def converse(self, name="conversations", makes=desktop_threads.CONVERSATIONS):
        """Adds the long conversations to the profile once, and keeps it as `name`."""
        if name not in self.conversations:
            made = [make() for make in makes]
            self.profile.restore()
            self.profile.converse(made)
            self.start_once(desktop_profile.THREADS + len(made))
            self.profile.keep(name)
            self.conversations[name] = made
        return self.conversations[name]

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
                document = {"format": benchmark.FORMAT, "benchmark": name}
                document["version"] = VERSIONS[name]
                document = benchmark.validated({**document, "workloads": workloads}, name)
            except (Invalid, Problem, OSError) as problem:
                if self.problem is None:
                    self.show_log()
                report["invalid"].append({"benchmark": name, "reason": str(problem)})
                continue
            taken = {"run_seconds": benchmark.seconds_since(start)}
            if report["benchmarks"]:
                taken["build_seconds"] = 0  # One build serves all, and counts once.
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
    """Reads what tern and its processes hold once it is idle, with a thread open, back at
    the start screen, and after a scroll past many tall pages."""
    sizes, missing, shown = collections.defaultdict(list), {}, Shown()
    counts = {"idle": HOLDS}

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
    counts["loaded"] = counts["retained"] = {**HOLDS, "rows": shown.rows}
    try:
        [gallery] = side.converse("gallery", [desktop_threads.gallery])
        counts["scrolled"] = {**HOLDS, "threads": HOLDS["threads"] + 1, **gallery.counts()}
        show_first_page(side, gallery)
        for _ in range(MEMORY_STARTS):
            side.profile.restore("gallery")
            with side.start() as app:
                app.thread_list(HOLDS["threads"] + 1)
                browse(app, gallery)
                read(app, "scrolled")
                app.stop()
    # The other moments count all the same.
    except (Invalid, desktop_app.Unsupported) as problem:
        if not isinstance(problem, desktop_app.Unsupported):
            side.show_log()
        for part in desktop_app.PARTS:
            sizes.pop(f"scrolled/{part}", None)
            missing[f"scrolled/{part}"] = str(problem)
    workloads = []
    for identity, samples in sizes.items():
        if len(samples) < MEMORY_STARTS:
            missing[identity] = f"it ran in {len(samples)} of {MEMORY_STARTS} starts"
            continue
        made_of = counts[identity.partition("/")[0]]
        measure = side.processes.measure
        workloads.append(workload(identity, made_of, samples, unit="bytes", measure=measure))
    return workloads, missing


def show_first_page(side, conversation):
    """Opens the conversation in a tern that does not count. On a new Windows runner the first
    page took too long in every run: tern gives up on a picture after a few seconds, and shows
    the page in a web view of its own from then on, so it never has the picture that is waited
    for. Most likely the system's web view is slow the first time it starts there. So whether
    the page shows here does not matter. A tern that counts has to show it."""
    side.profile.restore("gallery")
    with side.start() as app:
        app.thread_list(HOLDS["threads"] + 1)
        open_pages(app, conversation)
        with contextlib.suppress(Invalid):
            wait_whole(app)
        app.stop()


def open_pages(app, conversation):
    asked = app.ask(
        f"open {conversation.thread}", desktop_app.TAKES_SCROLLS, "scrolls no thread", "#1214"
    )
    app.wait("the thread", desktop_app.SNAPSHOT, asked)


def browse(app, conversation):
    """Opens the conversation and scrolls it as a reader does, who stops until the pages in
    view are there. What each frame shows is left to `scrolling`."""
    open_pages(app, conversation)
    wait_whole(app)
    for pixels, frames in conversation.trace:
        app.scroll(pixels, frames)
        wait_whole(app)


def wait_whole(app):
    """Waits until every row in view shows all it holds, such as the picture of a page."""
    deadline = time.monotonic() + PICTURED_SECONDS
    while True:
        rows = app.shown()["rows"]
        lacking = [desktop_app.lacking(row) for row in rows if not row["whole"]]
        if rows and not lacking:
            return
        if time.monotonic() >= deadline:
            raise Invalid(
                f"tern still did not show all of what was in view after {PICTURED_SECONDS} "
                f"seconds: {'; '.join(lacking) or 'it showed nothing'}"
            )
        time.sleep(0.1)


def scrolling(side):
    """Opens each long conversation and scrolls it, and times how soon it is there and how
    long its frames take."""
    conversations = side.converse()
    threads = HOLDS["threads"] + len(conversations)
    workloads, missing = [], {}
    for conversation in conversations:
        passes = []
        try:
            for _ in range(PASSES):
                side.profile.restore("conversations")
                with side.start() as app:
                    app.thread_list(threads)
                    time.sleep(REST_SECONDS)
                    passes.append(desktop_scroll.Pass(app, conversation))
                    app.stop()
            same = [taken.same for taken in passes]
            if same.count(same[0]) != PASSES:
                raise Invalid(
                    "tern's window, its rows or the pages of older messages were not the same "
                    f"each time: {same}"
                )
        except desktop_app.Unsupported as problem:
            raise Invalid(str(problem)) from None  # So are the others.
        except Invalid as problem:
            side.show_log()
            missing.update(dict.fromkeys(desktop_scroll.workloads(conversation), str(problem)))
            continue
        view, rows, older_pages = same[0]
        for identity, taken in desktop_scroll.measured(conversation, passes).items():
            counts = {"threads": threads, **conversation.counts(), "rows": rows}
            if identity.endswith("/older-page"):
                counts["older_pages"] = older_pages
            workloads.append(workload(identity, counts, view=view, **taken))
    if not workloads:
        raise Invalid(next(iter(missing.values())))
    return workloads, missing


BENCHMARKS = {"tern/startup": startup, "tern/memory": memory, "tern/scrolling": scrolling}


# --- The run ----------------------------------------------------------------


def target_folder(root):
    try:
        metadata = workspace_crates.metadata(root, os.environ.get("CARGO") or "cargo")
    except workspace_crates.Unreadable as problem:
        raise Problem(str(problem)) from None
    return metadata["target_directory"]


def find_node():
    """The program of the Node on PATH, which may be a version manager's stand-in for it."""
    node = os.environ.get("TERN_NODE") or shutil.which("node")
    if node is None:
        raise Problem("tern's server needs Node 18.14 or later. Put it on PATH.")
    return measure_loop.answer([node, "-p", "process.execPath"])


def measure(roots, names, output, window):
    """Builds and measures the checkouts in `roots`, by the name of their side: one, or both
    that --ab compares. Returns the results and where they are kept."""
    node = find_node()
    both = len(roots) > 1
    target = target_folder(list(roots.values())[-1])
    folder = os.path.join(target, "benchmark-desktop")
    if output is None:
        kept = f"{benchmark.now()}-desktop"
        output = os.path.join(target, "benchmarks", kept if both else f"{kept}.json")
    if both:
        benchmark.claim(output)
    else:
        os.makedirs(os.path.dirname(os.path.abspath(output)), exist_ok=True)
    on = {"node": measure_loop.answer([node, "--version"]), **desktop_display.graphics()}
    print(f"Display: {on['display']}. Drawn by: {on['gpu']}.", file=sys.stderr, flush=True)
    sides = {
        name: Side(
            root,
            os.path.join(folder, name, "programs"),
            # One checkout builds where it always does.
            os.path.join(folder, name, "target") if both else target,
            on,
            anew=both,
        )
        for name, root in roots.items()
    }
    holding = ["cargo", "build", "--release", "-p", "tern"]
    with cargo_slot.held(holding, benchmark.ROOT) as variables:
        for side in sides.values():
            side.build(variables)
        # Of this checkout, which may be neither side, so it has a folder of its own too.
        tools = os.path.join(folder, "tools")
        asked = ("-p", "tern-process-memory", "--example", "process_tree")
        try:
            built = cargo_build(benchmark.ROOT, tools, variables, *asked, anew=True)
            reader = built["process_tree"][0]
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
        metavar="startup|memory|scrolling",
        help="run only these (default: all)",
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
        help="open the windows on this display (default: one beside the main one, if there is "
        "any); an id that is none names those there are",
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
        roots = {"this": benchmark.ROOT}
    try:
        desktop_display.virtual_display()
        window = desktop_display.choose(options.display, desktop_display.displays())
        cargo_path.ensure()
        reports, output = measure(roots, names, options.output, window)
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
