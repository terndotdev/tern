"""Tests for scripts/benchmark-desktop.py: which launches of tern count, what a build
that opens no thread when asked leaves, that no process outlives a run, and what the
scratch profile holds. tern, its server and the reader of their memory are stand-ins
that Python runs, so nothing is built and no window opens.

usage: python3 scripts/test_benchmark_desktop.py
"""

import base64
import contextlib
import importlib.util
import io
import json
import os
import signal
import sqlite3
import struct
import subprocess
import sys
import tempfile
import time
import unittest
import zlib
from pathlib import Path
from unittest import mock

SCRIPT = Path(__file__).with_name("benchmark-desktop.py")
spec = importlib.util.spec_from_file_location("benchmark_desktop", SCRIPT)
desktop = importlib.util.module_from_spec(spec)
spec.loader.exec_module(desktop)
benchmark, app, profile = desktop.benchmark, desktop.desktop_app, desktop.desktop_profile
display, scroll = desktop.desktop_display, desktop.desktop_scroll
threads = desktop.desktop_threads

SCHEMA = SCRIPT.parents[1] / "crates/server-store/src/baseline/statev2-baseline.sql"
THREADS = profile.THREADS

# What tern prints, does and starts. `said` changes it: a line to print in place of
# another, or None to leave it out, and how it fails or how late it is.
TERN = """
import json, os, signal, subprocess, sys, time
home, said = os.environ["HOME"], json.loads({said!r})
def say(line):
    line = said.get(line, line)
    if line: print(line, flush=True)
ignores = "import signal, time; signal.signal(signal.SIGTERM, signal.SIG_IGN); time.sleep(60)"
listens = "import sys; sys.stdin.read()"
server = subprocess.Popen([sys.executable, "-c", ignores if said.get("deaf") else listens],
    stdin=subprocess.PIPE, start_new_session=True)
open({children!r}, "w").write(str(server.pid))
if "crash" in said: sys.exit(3)
used = os.path.join(home, "used")
used = int(open(used).read() or {threads}) if os.path.exists(used) else 0
time.sleep(said.get("late", 0))
say("tern-mark 1.0 takes requests")
say("tern-mark 1.0 takes scrolls")
say("tern-frame 1.9 0.1")
say("tern-mark 2.0 first frame")
say("tern-frame 2.1 0.1")
say(f"tern-mark 3.0 sidebar filled, {{used}} threads")
say("tern-frame 3.1 0.1")
for line in sys.stdin:
    say(f"tern-mark 4.0 asked to {{line.strip()}}")
    if line.startswith("open"):
        say("tern-frame 4.1 0.1")
        say("tern-mark 5.0 thread snapshot, 24 rows")
    say("tern-frame 5.1 0.1")
    if line.startswith("open"):
        say("tern-mark 9.5 view filled")
        say("tern-mark 12.0 conversation filled")
    if line.startswith("scroll"):
        for at in (20, 36.7):
            say(f"tern-frame {{at}} 3.0")
            say(f"tern-step {{at}} 3.500 -120.00 0")
        say("tern-mark 40.0 older page asked for")
        say("tern-frame 41.0 3.0")
        say("tern-mark 60.0 older page, 40 rows")
        say("tern-frame 65.5 3.0")
        say("tern-mark 70.0 scrolled")
    if line.startswith("look"):
        say('tern-view {{"rows": [{{"whole": false, "items": ["a~page"], "page": {{"lacks": "it is late"}}}}]}}')
"""

# What it says of a page that does not show.
LOOK = (
    'tern-view {"rows": [{"whole": false, "items": ["a~page"], "page": {"lacks": "it is late"}}]}'
)

# The reader of the memory of tern and the server it started. `sizes` has the bytes of
# both, reading by reading.
READER = """
import os, sys, time
root, readings = int(sys.argv[1]), int(sys.argv[2])
def runs(pid):
    try: os.kill(pid, 0)
    except ProcessLookupError: return False
    return True
if not runs(root): sys.exit(f"no process {{root}} runs")
server = int(open({children!r}).read() or 0)
print("measure\\tthe stand-in's bytes")
for reading in range(readings):
    sizes = {sizes!r}[reading % {count}]
    print(f"{{root}}\\t{{sizes[0]}}\\t{{'tern-server' if root == server else 'tern'}}")
    if root != server and {named!r}: print(f"{{server}}\\t{{sizes[1]}}\\t" + {named!r})
    print()
"""


def script(folder, name, text):
    path = Path(tempfile.mkdtemp(dir=folder), name)
    path.write_text(f"#!{sys.executable}\n{text}", encoding="utf-8")
    path.chmod(0o755)
    return str(path)


@unittest.skipIf(os.name == "nt", "the stand-ins are scripts")
class StandIns(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name).resolve()
        self.children = str(self.folder / "children")
        Path(self.children).write_text("")
        for name, value in (("SETTLE_SECONDS", 0), ("REST_SECONDS", 0), ("STARTS", 2), ("READINGS", 4)):
            patch = mock.patch.object(desktop, name, value)
            patch.start()
            self.addCleanup(patch.stop)
        self.side = self.made()

    def made(self, said=None, sizes=((5_000_000, 3_000_000),), named="tern-server"):
        """A side whose tern says `said` in place of what it would."""
        facts = {"children": self.children, "threads": THREADS}
        tern = TERN.format(said=json.dumps(said or {}), **facts)
        reader = READER.format(children=self.children, sizes=sizes, count=len(sizes), named=named)
        with mock.patch.object(benchmark, "describe", lambda root: {"commit": root}):
            side = desktop.Side("a", str(self.folder / "programs"), "target", {"gpu": "A GPU"})
        side.program = script(self.folder, "tern", tern)
        side.processes = app.Processes([script(self.folder, "reader", reader)])
        scratch = Path(tempfile.mkdtemp(dir=self.folder))
        side.profile = profile.Profile(str(scratch), sys.executable, "the adapter")
        side.profile.empty()
        Path(side.profile.home, "used").touch()
        side.profile.keep()
        return side

    def run_one(self, side, name):
        with contextlib.redirect_stderr(io.StringIO()):
            return side.run([f"tern/{name}"])

    def server_runs(self):
        try:
            os.kill(int(Path(self.children).read_text()), 0)
        except ProcessLookupError:
            return False
        return True

    def assert_server_ends(self):
        """One that was killed answers until the system has ended it, which takes a moment on a
        busy computer. The limit only stops a hang: a server left running outlives it."""
        end = time.monotonic() + 30
        while self.server_runs():
            self.assertLess(time.monotonic(), end, "the server goes on")
            time.sleep(0.02)

    def refused(self, side, reason, name="startup"):
        report = self.run_one(side, name)
        self.assertEqual(report["benchmarks"], [])
        [failed] = report["invalid"]
        self.assertEqual(failed["benchmark"], f"tern/{name}")
        self.assertIn(reason, failed["reason"])
        self.assert_server_ends()


class Startup(StandIns):
    def test_each_profile_reaches_its_milestones_in_order(self):
        report = self.run_one(self.side, "startup")
        self.assertEqual(report["invalid"], [])
        [measured] = report["benchmarks"]
        works = {work["id"]: work for work in measured["workloads"]}
        self.assertEqual(
            sorted(works),
            sorted(
                f"{start}/{milestone}"
                for start in ("fresh", "existing", "restart")
                for milestone in ("first-frame", "thread-list", "conversation")
                if (start, milestone) != ("fresh", "conversation")
            ),
        )
        for work in works.values():
            # The warm-up is not among them.
            self.assertEqual((len(work["samples"]), work["warm_up"], work["unit"]), (2, 1, "ns"))
        for start in ("existing", "restart"):
            milestones = ("first-frame", "thread-list", "conversation")
            for taken in zip(*(works[f"{start}/{name}"]["samples"] for name in milestones)):
                self.assertEqual(list(taken), sorted(taken))
            self.assertEqual(works[f"{start}/thread-list"]["counts"]["threads"], THREADS)
            self.assertEqual(works[f"{start}/conversation"]["counts"]["rows"], 24)
        self.assert_server_ends()

    def test_the_build_both_benchmarks_share_counts_once(self):
        self.side.facts = {"build_seconds": 60.4}
        with contextlib.redirect_stderr(io.StringIO()):
            report = self.side.run(["tern/startup", "tern/memory"])
        self.assertEqual([kept["build_seconds"] for kept in report["benchmarks"]], [60.4, 0])

    def test_a_frame_from_before_a_milestone_does_not_show_it(self):
        with self.side.start() as tern:
            shown = tern.thread_list(THREADS)
            frames = [at for at, text in tern.lines if text.startswith("tern-frame")]
            self.assertEqual(shown, frames[2])
            opened, _ = tern.open("t-long")
            frames = [at for at, text in tern.lines if text.startswith("tern-frame")]
            self.assertEqual(opened, frames[4])
            tern.stop()

    def test_a_build_that_takes_no_requests_is_measured_without_the_thread(self):
        listed = f"tern-mark 3.0 sidebar filled, {THREADS} threads"
        former = {
            "tern-mark 1.0 takes requests": None,
            listed: "tern-mark 3.0 sidebar filled",
            "tern-mark 3.0 sidebar filled, 0 threads": "tern-mark 3.0 sidebar filled",
        }
        report = self.run_one(self.made(former), "startup")
        [measured] = report["benchmarks"]
        self.assertNotIn("conversation", " ".join(work["id"] for work in measured["workloads"]))
        self.assertEqual(len(measured["workloads"]), 6)
        self.assertEqual(
            [failed["workload"] for failed in report["invalid"]],
            ["existing/conversation", "restart/conversation"],
        )
        self.assertIn("opens no thread when asked", report["invalid"][0]["reason"])

    def test_a_fast_wrong_answer_does_not_count(self):
        listed = f"tern-mark 3.0 sidebar filled, {THREADS} threads"
        self.refused(self.made({listed: "tern-mark 3.0 sidebar filled, 7 threads"}), "listed 7")
        rows = "tern-mark 5.0 thread snapshot, 24 rows"
        self.refused(self.made({rows: "tern-mark 5.0 thread snapshot, 3 rows"}), "3 rows")
        with mock.patch.object(app.App, "open", side_effect=[(9, 24), (9, 25)]):
            self.refused(self.side, "25 rows of a thread that had 24 before")

    def test_a_tern_that_ends_or_stalls_is_refused_with_what_it_said(self):
        self.refused(self.made({"crash": True}), "it ended (3) before it showed a frame")
        with mock.patch.object(app, "MILESTONE_SECONDS", 1):
            stalled = self.made({"tern-mark 2.0 first frame": "no screen to draw on"})
            self.refused(stalled, "takes requests / tern-mark 1.0 takes scrolls / no screen")

    def test_a_tern_without_its_server_is_refused(self):
        self.refused(self.made(named="node"), "no tern-server runs under it")

    def test_a_server_that_goes_on_is_refused_and_ended(self):
        with mock.patch.object(app, "STOP_SECONDS", 1):
            self.refused(self.made({"deaf": True}), "its tern-server still ran 1 seconds")

    def test_a_process_with_the_id_of_one_that_ended_is_left_alone(self):
        deaf = self.made({"deaf": True})
        with mock.patch.object(app, "STOP_SECONDS", 1), deaf.start() as tern:
            tern.thread_list(THREADS)
            tern.look()
            tern.look = lambda: None
            tern.started_too = {pid: "another program" for pid in tern.started_too}
        self.assertTrue(self.server_runs())
        os.kill(int(Path(self.children).read_text()), signal.SIGKILL)


class Killed(unittest.TestCase):
    """The end of a launch by itself, with no process, so it runs on Windows too."""

    def kill(self, goes_after):
        """Kills a launch whose server is gone after so many looks, and says what it printed
        and how many were left."""
        left = iter([[{2: (5, "tern-server")}]] * goes_after)
        processes = mock.Mock(read=lambda pid: next(left, []))
        with mock.patch.object(app.subprocess, "Popen") as started:
            started.return_value.poll.return_value = 0
            tern = app.App("tern", mock.Mock(), processes)
        tern.started_too = {2: "tern-server"}
        with mock.patch.object(app.os, "kill") as killed, mock.patch.object(app.time, "sleep"):
            with contextlib.redirect_stderr(io.StringIO()) as printed:
                tern.kill()
        killed.assert_called_once()
        return printed.getvalue(), len(list(left))

    def test_a_launch_is_over_only_once_the_server_it_killed_is_gone(self):
        # The next one empties the home, which the server still had open.
        self.assertEqual(self.kill(5), ("", 0))

    def test_a_server_that_outlives_the_kill_is_told(self):
        with mock.patch.object(app, "STOP_SECONDS", 0):
            printed, _ = self.kill(5)
        self.assertEqual(printed, "tern-server (2) still runs though it was killed\n")


class Memory(StandIns):
    WHOLE = 'tern-view {"rows": [{"whole": true, "items": ["a~page"]}]}'

    def made(self, said=None, **more):
        """A side that has the thread of many pages, each of which shows at once."""
        side = super().made({LOOK: self.WHOLE, **(said or {})}, **more)
        used = Path(side.profile.home, "used")
        used.write_text(str(THREADS + 1))
        side.profile.keep("gallery")
        used.write_text("")
        side.converse = lambda name, makes: [make() for make in makes]
        return side

    def test_the_processes_are_told_apart_and_added_up(self):
        report = self.run_one(self.made(sizes=[(5, 3), (7, 3), (6, 4), (6, 3)]), "memory")
        self.assertEqual(report["invalid"], [])
        [measured] = report["benchmarks"]
        works = {work["id"]: work for work in measured["workloads"]}
        self.assertEqual(
            list(works),
            [
                f"{moment}/{part}"
                for moment in ("idle", "loaded", "retained", "scrolled")
                for part in ("app", "server", "all")
            ],
        )
        self.assertEqual(works["idle/app"]["samples"], [6, 6])
        self.assertEqual(works["idle/server"]["samples"], [3, 3])
        self.assertEqual(works["idle/all"]["samples"], [9.5, 9.5])
        self.assertEqual(works["idle/all"]["unit"], "bytes")
        self.assertEqual(works["idle/all"]["measure"], "the stand-in's bytes")
        self.assertNotIn("rows", works["idle/all"]["counts"])
        self.assertEqual(works["loaded/all"]["counts"]["rows"], 24)
        self.assertEqual(works["scrolled/app"]["counts"]["threads"], THREADS + 1)
        self.assertEqual(works["scrolled/app"]["counts"]["pages"], 12)

    def test_a_reading_that_misses_a_process_does_not_count(self):
        report = self.run_one(self.made(sizes=[(5, 3), (5, 0), (5, 3), (5, 3)]), "memory")
        [measured] = report["benchmarks"]
        self.assertEqual(measured["workloads"][2]["samples"], [8, 8])
        self.refused(
            self.made(sizes=[(5, 3), (5, 0)]), "could be read 2 of 4 times", name="memory"
        )

    def test_a_build_that_takes_no_requests_has_only_idle_memory(self):
        report = self.run_one(self.made({"tern-mark 1.0 takes requests": None}), "memory")
        [measured] = report["benchmarks"]
        self.assertEqual(
            [work["id"] for work in measured["workloads"]], ["idle/app", "idle/server", "idle/all"]
        )
        missing = {failed["workload"] for failed in report["invalid"]}
        self.assertIn("loaded/all", missing)
        self.assertIn("retained/app", missing)
        self.assertIn("scrolled/app", missing)

    def test_pages_that_never_show_leave_the_other_moments(self):
        with mock.patch.object(desktop, "PICTURED_SECONDS", 0.2):
            report = self.run_one(self.made({LOOK: LOOK}), "memory")
        [measured] = report["benchmarks"]
        moments = {work["id"].partition("/")[0] for work in measured["workloads"]}
        self.assertEqual(moments, {"idle", "loaded", "retained"})
        self.assertEqual(
            {lost["workload"].partition("/")[0] for lost in report["invalid"]}, {"scrolled"}
        )
        self.assertIn("in view after 0.2 seconds: page (it is late)", report["invalid"][0]["reason"])
        self.assert_server_ends()


class Scrolling(StandIns):
    def with_conversations(self, said=()):
        """A side whose tern has the conversations among its threads."""
        listed = "tern-mark 3.0 sidebar filled, {} threads"
        side = self.made({**dict(said), listed.format(THREADS): listed.format(THREADS + 3)})
        side.converse = conversations
        side.profile.keep("conversations")
        return side

    def converse(self, *problems):
        """What the benchmark gives when tern draws the conversations with these problems."""

        class Pass(FakePass):
            left = list(problems)

        with mock.patch.object(scroll, "Pass", Pass):
            return self.run_one(self.with_conversations(), "scrolling")

    def test_what_tern_says_of_a_scroll_is_read(self):
        with self.side.start() as tern:
            tern.thread_list(THREADS)
            self.assertEqual(tern.open_filled("t-work"), 5.5)
            steps = tern.scroll(-120, 2)
            self.assertEqual(steps[1], app.Step(36.7, 3.5, -120.0, 0))
            self.assertEqual(len(steps), 2)
            # From the request to the frame after the page landed.
            took, steps = tern.scroll_to_top(-120)
            self.assertEqual(took, [25.5])
            # A build from before #1736.
            self.assertIsNone(steps)
            tern.stop()

    def test_a_frame_that_ended_at_the_first_row_is_told_apart(self):
        end = "tern-mark 70.0 scrolled"
        last = f"tern-step 69.0 3.500 -7.00 0\ntern-mark 69.0 at the first loaded row\n{end}"
        with self.made({end: last}).start() as tern:
            tern.thread_list(THREADS)
            took, steps = tern.scroll_to_top(-120)
            self.assertEqual(took, [25.5])
            moved = [(step.moved, at_first_row) for step, at_first_row in steps]
            self.assertEqual(moved, [(-120.0, False), (-120.0, False), (-7.0, True)])

    def test_a_page_asked_for_in_the_frame_of_the_last_one_does_not_shorten_it(self):
        frame = "tern-frame 65.5 3.0"
        with self.made({frame: f"tern-mark 65.0 older page asked for\n{frame}"}).start() as tern:
            tern.thread_list(THREADS)
            self.assertEqual(tern.scroll_to_top(-120)[0], [25.5])

    def test_older_messages_that_do_not_load_end_the_wait_at_once(self):
        failed = "tern-mark 70.0 could not read the older messages: the server is gone"
        with self.made({"tern-mark 70.0 scrolled": failed}).start() as tern:
            tern.thread_list(THREADS)
            start = time.monotonic()
            with self.assertRaisesRegex(benchmark.Invalid, "older messages: the server is gone"):
                tern.scroll_to_top(-120)
            self.assertLess(time.monotonic() - start, app.MILESTONE_SECONDS / 2)

    def test_a_launch_has_a_limit_however_much_it_is_asked_for(self):
        with mock.patch.object(app, "LAUNCH_SECONDS", 1), self.side.start() as tern:
            for _ in range(2):
                with self.assertRaisesRegex(benchmark.Invalid, "did not show the end in [01] sec"):
                    tern.wait("the end", app.SCROLLED, 0, 60)

    def test_an_answer_cut_short_is_refused(self):
        with self.side.start() as tern:
            tern.thread_list(THREADS)
            tern.wait = lambda *_: (0, 0, app.VIEW.match('tern-view {"rows": [{'))
            with self.assertRaisesRegex(benchmark.Invalid, "is not JSON"):
                tern.shown()

    def test_a_conversation_that_does_not_fill_is_refused_with_what_is_missing(self):
        stalled = self.made({"tern-mark 12.0 conversation filled": None})
        with mock.patch.object(app, "MILESTONE_SECONDS", 1), stalled.start() as tern:
            tern.thread_list(THREADS)
            with self.assertRaisesRegex(benchmark.Invalid, "Not whole in view: page .it is late."):
                tern.open_filled("t-pages")

    def test_each_conversation_has_its_workloads(self):
        report = self.converse()
        self.assertEqual(report["invalid"], [])
        [measured] = report["benchmarks"]
        works = {work["id"]: work for work in measured["workloads"]}
        self.assertEqual(len(works), 3 * 6 + 1)
        self.assertEqual(works["messages/older-page"]["samples"], [30e6, 30e6])
        self.assertEqual(works["work/frame-median"]["samples"], [5e6, 5e6])
        self.assertEqual(works["work/frame-p99"]["samples"], [20e6, 20e6])
        self.assertEqual(works["work/frames-over-refresh"]["samples"], [0.02, 0.02])
        self.assertEqual(works["work/frames-late"]["samples"], [0.25, 0.25])
        self.assertEqual(len(works["work/frame-median"]["frames"][1]), 100)
        self.assertEqual(works["pages/first-view"]["counts"]["pages"], 2)
        # A build that loads other rows, or reads them in other steps, is not compared.
        self.assertEqual(works["work/frame-median"]["counts"]["rows"], 40)
        self.assertEqual(works["messages/older-page"]["counts"]["older_pages"], 25)
        self.assertNotIn("older_pages", works["messages/frame-median"]["counts"])
        # Ten frames are too few for a verdict.
        unassessed = {name for name, work in works.items() if not work.get("assessed", True)}
        tails = {f"{name}/frame-p99" for name in ("messages", "work", "pages")}
        self.assertEqual(unassessed, tails)
        self.assertEqual(works["pages/first-view"]["view"], FakePass.view)

    def test_a_conversation_drawn_wrong_has_no_numbers_and_the_others_do(self):
        report = self.converse(None, None, None, None, benchmark.Invalid("a page is cut off"))
        [measured] = report["benchmarks"]
        names = {work["id"].partition("/")[0] for work in measured["workloads"]}
        self.assertEqual(names, {"messages", "work"})
        self.assertEqual(
            {(lost["workload"].partition("/")[0], lost["reason"]) for lost in report["invalid"]},
            {("pages", "a page is cut off")},
        )
        self.assertEqual(len(report["invalid"]), 6)

    def test_a_conversation_that_loads_other_rows_the_second_time_has_no_numbers(self):
        class Pass(FakePass):
            made = 0

            def __init__(self, tern, conversation):
                super().__init__(tern, conversation)
                Pass.made += 1
                self.same = (self.view, 40 + (Pass.made == 2), 25)

        with mock.patch.object(scroll, "Pass", Pass):
            report = self.run_one(self.with_conversations(), "scrolling")
        lost = {failed["workload"].partition("/")[0] for failed in report["invalid"]}
        self.assertEqual(lost, {"messages"})
        self.assertIn("not the same each time", report["invalid"][0]["reason"])

    def test_a_build_from_before_the_scrolls_has_one_reason_for_all(self):
        former = self.with_conversations({"tern-mark 1.0 takes scrolls": None}.items())
        before = "scrolls no thread when asked, as every one from before #1214"
        self.refused(former, before, name="scrolling")


def conversations():
    return [make() for make in threads.CONVERSATIONS]


class Rests(unittest.TestCase):
    def test_tern_rests_between_its_thread_list_and_the_conversation(self):
        done = []

        class Pass(FakePass):
            def __init__(self, tern, conversation):
                done.append("opened")
                super().__init__(tern, conversation)

        side = mock.MagicMock()
        side.converse.return_value = conversations()
        tern = side.start.return_value.__enter__.return_value
        tern.thread_list.side_effect = lambda threads: done.append("listed")
        side.start.return_value.__exit__.return_value = False
        with mock.patch.object(desktop.time, "sleep", done.append):
            with mock.patch.object(scroll, "Pass", Pass):
                _, missing = desktop.scrolling(side)
        self.assertEqual(missing, {})
        opened = 3 * desktop.PASSES
        self.assertEqual(done, ["listed", desktop.REST_SECONDS, "opened"] * opened)


class FirstPage(unittest.TestCase):
    def measured(self, whole):
        """The memory of a side on which the pages of each tern that opens the thread of many
        pages show, or not, as `whole` has it, and what these terns did."""
        side, done = mock.MagicMock(), []
        side.converse.return_value = [threads.gallery()]
        side.processes.measure = "the stand-in's bytes"
        tern = side.start.return_value.__enter__.return_value
        side.start.return_value.__exit__.return_value = False
        tern.open.return_value = (1.0, 24)
        tern.memory.side_effect = lambda *_: done.append("read") or {"app": 5}
        whole = iter(whole)

        def shown():
            return {"rows": [{"whole": next(whole), "items": ["page"], "page": {"lacks": "late"}}]}

        tern.shown.side_effect = shown
        side.profile.restore.side_effect = lambda *name: done.append(name)
        quick = {"PICTURED_SECONDS": -1, "SETTLE_SECONDS": 0}
        with mock.patch.multiple(desktop, **quick):
            works, missing = desktop.memory(side)
        scrolled = done[done.index(("gallery",)) :]
        return {work["id"]: work for work in works}, missing, scrolled

    def test_the_first_tern_with_pages_does_not_count_whatever_it_shows(self):
        looks = 1 + len(threads.gallery().trace)
        for first in (True, False):
            with self.subTest(first):
                works, missing, done = self.measured([first] + [True] * 2 * looks)
                self.assertEqual(missing, {})
                self.assertEqual(works["scrolled/app"]["samples"], [5, 5])
                restored = ("gallery",)
                self.assertEqual(done, [restored, restored, "read", restored, "read"])

    def test_a_tern_that_counts_has_to_show_its_pages(self):
        works, missing, _ = self.measured([True, False])
        self.assertNotIn("scrolled/app", works)
        self.assertIn("in view after -1 seconds: page (late)", missing["scrolled/app"])
        self.assertIn("idle/app", works)


class FakePass:
    """A pass of 100 frames, of which the last two are slow and each fourth late."""

    view = {"width": 900.0, "height": 500.0, "scale": 1.0, "refresh": 16.0, "refresh_assumed": True}
    left = []

    def __init__(self, tern, conversation):
        problem = self.left.pop(0) if self.left else None
        if problem:
            raise problem
        self.first_view, self.older_pages = 100.0, [20.0, 30.0, 90.0]
        self.frames, self.gaps = [5.0] * 98 + [20.0] * 2, [16.1, 15.9, 16.0, 32.0]
        self.same = (self.view, 40, 25)


class Drawn:
    """A tern that draws a conversation as it is, each item in a row of its own, until `spoil`
    changes what it says it shows."""

    TOP, HEIGHT = 50, 600
    at_first_row = False

    def __init__(
        self,
        conversation,
        spoil=lambda shown: None,
        step=lambda step: step,
        tall=lambda item: 16 + max(item.least, 20),
    ):
        self.spoil, self.step = spoil, step
        self.rows, top = [], 0
        for name, item in conversation.items.items():
            height = tall(item)
            self.rows.append((name, item, top, height))
            top += height
        self.at = top - self.HEIGHT

    def open_filled(self, thread):
        return 90.0

    def unfold(self):
        pass

    def scroll_to_top(self, pixels):
        self.at = 0
        steps = [self.step(app.Step(16.7 * at, 5.0, pixels, 1)) for at in range(4)]
        return [20.0], [(step, self.at_first_row) for step in steps]

    def scroll(self, pixels, frames):
        self.at += pixels * frames
        return [self.step(app.Step(16.7 * at, 5.0, pixels, 0)) for at in range(frames)]

    def shown(self):
        rows, items = [], []
        for name, item, top, height in self.rows:
            items.append({"id": f"turn-item~{name}", "end": item.end and f"…{item.end}"})
            if top + height > self.at and top < self.at + self.HEIGHT:
                row = {"top": self.TOP + top - self.at, "height": height}
                row.update(items=[items[-1]["id"]], whole=True, page=self.page(item.page))
                rows.append(row)
        view = {"width": 900.0, "height": self.HEIGHT, "scale": 1.0, "refresh": None}
        shown = {**view, "top": self.TOP, "count": len(self.rows), "older": False}
        shown.update(items=items, rows=rows)
        self.spoil(shown)
        return shown

    @staticmethod
    def page(page):
        if page is None:
            return None
        sides = [threads.page_colors(page, side, 20) for side in range(2)]
        colors = [[bytes(color or (0, 0, 0)).hex() + "ff" for color in side] for side in sides]
        return {"height": float(threads.PAGE_HEIGHT), "every": 20.0, "colors": colors}


class WhatTernShows(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.messages, cls.work, cls.pages = conversations()

    def refused(self, conversation, reason, **spoiled):
        with self.assertRaisesRegex(benchmark.Invalid, reason):
            scroll.Pass(Drawn(conversation, **spoiled), conversation)

    def test_a_conversation_drawn_as_it_is_counts(self):
        for conversation in (self.messages, self.work, self.pages):
            taken = scroll.Pass(Drawn(conversation), conversation)
            self.assertGreaterEqual(len(taken.frames), 1000)
            self.assertEqual(taken.first_view, 90.0)
            # An X11 display does not say how long it shows a frame.
            self.assertAlmostEqual(taken.view["refresh"], 1000 / 60)
            self.assertTrue(taken.view["refresh_assumed"])

    def test_a_conversation_that_loses_room_is_refused_with_both_heights(self):
        looks = []

        def notice(shown):
            looks.append(shown)
            if len(looks) > 1:  # It comes above the composer once the conversation is there.
                shown["height"] -= 66

        reason = "changed by the time it was unfolded: height from 600 to 534$"
        self.refused(self.work, reason, spoil=notice)

    def test_a_page_cut_off_or_missing_is_refused(self):
        def page(change):
            def spoil(shown):
                for row in shown["rows"]:
                    if row["page"]:
                        change(row)

            return spoil

        def blank(row):
            for side in row["page"]["colors"]:
                side[len(side) // 2 :] = ["00000000"] * (len(side) - len(side) // 2)

        def swap(row):
            row["page"]["colors"].reverse()

        def shorter(row):
            row["page"]["height"] *= 0.6

        # Its picture ends early, #1136.
        self.refused(self.pages, "has 00000000 at .* part of it is missing", spoil=page(blank))
        self.refused(self.pages, "part of it is missing", spoil=page(swap))
        self.refused(self.pages, "1502 pixels tall in a row", spoil=page(shorter))
        gone = page(lambda row: row.update(page={"lacks": "it did not load"}))
        self.refused(self.pages, "no picture of the page t-pages.4.3: it did not load", spoil=gone)
        # It shows as any other step does, on one line.
        line = page(lambda row: row.update(page=None))
        self.refused(self.pages, "something else in the place of the page", spoil=line)

    def test_the_scroll_shows_both_pages_from_top_to_bottom(self):
        tern, seen = Drawn(self.pages), set()

        def look(shown):
            below = shown["top"] + shown["height"]
            for row in shown["rows"]:
                [name] = row["items"]
                if row["top"] >= shown["top"]:
                    seen.add((name[-1], "top"))
                if row["top"] + row["height"] <= below:
                    seen.add((name[-1], "end"))

        tern.spoil = look
        scroll.Pass(tern, self.pages)
        self.assertLessEqual({("2", "top"), ("3", "end")}, seen)

    def test_what_is_loaded_out_of_view_is_checked_too(self):
        def lost(first, last):
            """Without the items of these turns, which are far from every place it stops at."""

            def spoil(shown):
                shown["items"] = [
                    item
                    for item in shown["items"]
                    if not first <= int(item["id"].split(".")[1]) <= last
                ]

            return spoil

        self.refused(self.messages, "has t-messages.61.1 where t-messages.41.1", spoil=lost(41, 60))
        self.refused(self.messages, "has nothing where t-messages.500.1", spoil=lost(500, 500))

        def step(name, end):
            def spoil(shown):
                [found] = [item for item in shown["items"] if item["id"].endswith(f"~{name}")]
                found["end"] = end

            return spoil

        # Not opened, or without its output.
        closed, cut = step("t-work.8.3", None), step("t-work.8.5", "half")
        self.refused(self.work, "step t-work.8.3 without what it holds", spoil=closed)
        self.refused(self.work, "t-work.8.5 up to 'half'", spoil=cut)

    def test_steps_are_folded_and_older_messages_missing_until_asked_for(self):
        tern = Drawn(self.work)
        looks = []

        def fold(shown):
            looks.append(shown)
            if len(looks) == 1:  # Only the messages of the last turn show, and not the steps.
                shown["items"] = shown["items"][-1:]

        tern.spoil = fold
        scroll.Pass(tern, self.work)
        tern, looks = Drawn(self.messages), []

        def newest(shown):
            looks.append(shown)
            if len(looks) == 1:
                shown.update(older=True, items=shown["items"][-20:])

        tern.spoil = newest
        scroll.Pass(tern, self.messages)

    def test_a_row_that_lacks_something_is_refused(self):
        turn = [threads.question("What now?"), threads.answer("This.", "End of it.")]
        few = threads.Conversation("few", [turn] * 30, [(-120, 5), (120, 5)])

        def last(change):
            return lambda shown: change(shown["rows"][-1])

        def text(end):
            return lambda shown: shown["items"][-1].update(end=end)

        def taller(shown):
            shown["rows"][0]["height"] += 9

        for reason, spoil in {
            "without its text": text(None),
            "up to 'half of it', not 'End of it.'": text("half of it"),
            "without all it holds": last(lambda row: row.update(whole=False)),
            "blank at the bottom": lambda shown: shown["rows"].pop(),
            "blank at the top": lambda shown: shown["rows"].pop(0),
            "9 pixels apart": taller,
            "no message": lambda shown: shown["rows"].clear(),
            "showed .*, not what follows": last(
                lambda row: row.update(items=["turn-item~t-few.3.1"])
            ),
        }.items():
            with self.subTest(reason):
                self.refused(few, reason, spoil=spoil)
        # Two lines of text in a row as tall as one: the answer grew only later.
        self.refused(few, "drew t-few.*2 20 pixels tall, not 28 at least", tall=lambda item: 20)

    def test_a_frame_that_leaves_something_out_is_refused(self):
        def third(**change):
            return lambda step: step._replace(**change) if step.at > 33 else step

        self.refused(self.work, "with 2 rows that did not show", step=third(missing=2))
        slower = "moved the conversation -60 pixels in frame 3 of 500, not -120"
        self.refused(self.work, slower, step=third(moved=-60.0))

    def test_a_frame_on_the_way_to_the_first_message_goes_as_far_as_the_wheel(self):
        def third(moved):
            # Only the frames on the way there may lack a row's text.
            on_the_way = lambda step: step.missing and step.at > 33
            return lambda step: step._replace(moved=moved) if on_the_way(step) else step

        # Where a long answer came into view, #1736.
        shorter = "moved the conversation -356 pixels in frame 3 on the way to the first message"
        self.refused(self.messages, shorter, step=third(-356.0))
        # No rows are left above the first, but it is no further away than the wheel turned.
        with mock.patch.object(Drawn, "at_first_row", True):
            scroll.Pass(Drawn(self.messages, step=third(-356.0)), self.messages)
            self.refused(self.messages, "conversation -500 pixels", step=third(-500.0))

    def test_a_scroll_that_ends_elsewhere_is_refused(self):
        class Drifts(Drawn):
            def scroll(self, pixels, frames):
                self.at += 5 if pixels > 0 else -5
                return super().scroll(pixels, frames)

        drifts = Drifts(self.pages)
        drifts.at -= 200
        self.pages.trace, trace = [(-120, 5), (120, 4)], self.pages.trace
        self.addCleanup(setattr, self.pages, "trace", trace)
        with self.assertRaisesRegex(benchmark.Invalid, "another place"):
            scroll.Pass(drifts, self.pages)


class Conversations(unittest.TestCase):
    def test_a_long_answer_is_one_tern_parses_beside_the_window(self):
        lengths = [len(turn[1].payload["text"].encode()) for turn in threads.messages().turns]
        self.assertEqual(sum(length > 4096 for length in lengths), 20)
        self.assertGreater(lengths[-1], 4096)

    def test_a_picture_has_the_colors_that_are_looked_for(self):
        png = base64.b64decode(threads.picture(1, 2, 0))
        self.assertEqual(png, base64.b64decode(threads.picture(1, 2, 0)))
        width, height = struct.unpack(">II", png[16:24])
        self.assertEqual((width, height), (threads.WIDTH, threads.PICTURE * 2))
        start = png.index(b"IDAT") + 4
        lines = zlib.decompress(png[start : png.index(b"IEND") - 8])
        self.assertEqual(len(lines), height * (1 + width * 3))
        # Two pixels to a point, in the middle of each picture, where tern reads it.
        middle = 1 + width // 2 * 3
        for band in range(threads.PICTURE // threads.BAND):
            for y in (band * 200 + 12, band * 200 + 188):
                at = y * (1 + width * 3) + middle
                self.assertEqual(tuple(lines[at : at + 3]), threads.color(1, 2, 0, band))

    def test_a_page_is_as_tall_as_its_colors_say(self):
        colors = threads.page_colors(0, 1, 20)
        self.assertEqual(len(colors), 125)
        # The heading, then each picture from its first color to its last.
        self.assertEqual(colors[:4], [None] * 4)
        self.assertEqual(colors[4], threads.color(0, 0, 1, 0))
        self.assertEqual(colors[-1], threads.color(0, 3, 1, 5))


class TwoCheckouts(StandIns):
    """--ab from its arguments to the table, with what cargo would build in place."""

    def test_a_build_that_starts_late_is_slower_than_the_one_before(self):
        programs = {"a": self.side.program, "b": self.made({"late": 0.4}).program}
        built_in, anew = [], []

        def build(side, variables):
            built_in.append(side.target)
            anew.append(side.anew)
            side.program = programs[os.path.basename(side.root)]
            side.facts = {"profile": {"name": "release"}}
            os.makedirs(os.path.join(side.folder, "bridge"))

        def build_reader(root, target, *_, anew=False):
            built_in.append(target)
            self.assertTrue(anew)
            return {"process_tree": (self.side.processes.program[0], {})}

        def describe(root):
            on = dict.fromkeys(("os", "arch", "cpu", "rustc", "compiler_flags"), "the same")
            return {**on, "commit": root, "uncommitted_changes": False, "cores": 4,
                    "runner_image": None}

        output = self.folder / "results"
        with contextlib.ExitStack() as patched:
            for holder, name, stand_in in (
                (desktop, "WARM_UP", 0),
                (desktop, "STARTS", 1),
                (desktop.Side, "build", build),
                (desktop, "cargo_build", build_reader),
                (desktop, "find_node", lambda: sys.executable),
                (desktop, "target_folder", lambda root: str(self.folder / "target")),
                (display, "graphics", lambda: {"display": "A display", "gpu": "A GPU"}),
                (display, "virtual_display", lambda: None),
                (display, "displays", list),
                (desktop.cargo_path, "ensure", lambda: None),
                (benchmark, "describe", describe),
                (profile.Profile, "fill", lambda self: Path(self.home, "used").touch()),
                (sys, "argv", ["it", "startup", "--ab", "a", "b", "--output", str(output)]),
            ):
                patched.enter_context(mock.patch.object(holder, name, stand_in))
            patched.enter_context(mock.patch.dict(os.environ, TERN_CARGO_SLOTS="0"))
            patched.enter_context(contextlib.redirect_stderr(io.StringIO()))
            self.assertEqual(desktop.main(), 0)
        # Cargo would take what it built of one checkout for the other's, now or next time.
        self.assertEqual((len(set(built_in)), anew), (3, [True, True]))
        sides = ("reference", "candidate", "candidate", "reference") * 2
        names = [f"{turn}-{side}.json" for turn, side in enumerate(sides, 1)]
        self.assertEqual(sorted(path.name for path in output.iterdir()), names)
        report = [sys.executable, "-B", str(SCRIPT.with_name("benchmark_report.py"))]
        for side in ("reference", "candidate"):
            report += [f"--{side}", *map(str, sorted(output.glob(f"*-{side}.json")))]
        compared = subprocess.run(report, capture_output=True, text=True)
        self.assertEqual(compared.returncode, 0, compared.stdout + compared.stderr)
        self.assertIn("Display: A display. Drawn by: A GPU.", compared.stdout)
        rows = [line for line in compared.stdout.splitlines() if "| tern/startup |" in line]
        self.assertEqual(len(rows), 8)
        for row in rows:
            self.assertTrue(row.endswith("| **slower** |"), row)
        self.assert_server_ends()


class Profiles(StandIns):
    def test_nothing_leads_to_the_person(self):
        person = {
            "CLAUDE_CONFIG_DIR": "/somewhere/claude",
            "CODEX_HOME": "/somewhere/codex",
            "TERN_SERVER": "ws://127.0.0.1:3773",
            "TERN_KEYCHAIN": "on",
            "ZDOTDIR": "/somewhere/zsh",
            "NODE_OPTIONS": "--require /somewhere/hook.js",
            "LANG": "ko_KR.UTF-8",
            "PATH": f"/opt/homebrew/bin{os.pathsep}/usr/local/bin",
        }
        with mock.patch.dict(os.environ, person):
            self.side.profile.empty()
        env, home = self.side.profile.env, Path(self.side.profile.home)
        self.assertEqual(env["PATH"], f"{home.parent / 'bin'}:/usr/bin:/bin")
        self.assertEqual((env["HOME"], env["TERN_KEYCHAIN"]), (str(home), "off"))
        self.assertEqual(env["TERN_NOTIFICATIONS"], "off")
        self.assertEqual(env["LANG"], "ko_KR.UTF-8")
        self.assertNotIn("/somewhere", " ".join(env.values()))
        self.assertNotIn("TERN_SERVER", env)
        for name in ("TMPDIR", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_RUNTIME_DIR"):
            self.assertTrue(env[name].startswith(f"{home.parent}/"), name)
        self.assertIn(env["PATH"], (home / ".zprofile").read_text())
        self.assertIn("fake-claude.mjs", (home.parent / "bin" / "claude").read_text())

    def test_the_home_is_put_back_as_it_was_kept(self):
        home = Path(self.side.profile.home)
        (home / "used").unlink()
        (home / "left behind").touch()
        self.side.profile.restore()
        self.assertTrue((home / "used").exists())
        self.assertFalse((home / "left behind").exists())

    def test_the_window_opens_on_the_display_asked_for(self):
        self.side.profile.display = display.Display("a-display", False, 1920, 0)
        self.side.profile.empty()
        [left] = Path(self.side.profile.home).rglob("window.json")
        window = json.loads(left.read_text())
        self.assertEqual((window["display"], window["x"], window["y"]), ("a-display", 1960, 60))

    def test_the_window_opens_the_same_whatever_the_last_start_made_of_it(self):
        self.side.profile.empty()
        [left] = Path(self.side.profile.home).rglob("window.json")
        window = left.read_text()
        self.assertIsNone(json.loads(window)["display"])
        left.write_text(window.replace("1200", "1024"))
        self.side.profile.keep("moved")
        self.side.profile.restore("moved")
        self.assertEqual(left.read_text(), window)

    def database(self):
        folder = Path(self.side.profile.home, "data", "server", "userdata")
        folder.mkdir(parents=True)
        (folder / "settings.json").write_text('{"kept": 1}')
        with contextlib.closing(sqlite3.connect(folder / "statev2.sqlite")) as database:
            database.executescript(SCHEMA.read_text())
        return folder

    def test_the_threads_go_into_the_database_the_build_made(self):
        folder = self.database()
        self.side.profile.fill()
        with contextlib.closing(sqlite3.connect(folder / "statev2.sqlite")) as database:
            def count(table, where="1"):
                return database.execute(f"SELECT COUNT(*) FROM {table} WHERE {where}").fetchone()[0]

            self.assertEqual(count("projection_projects"), profile.PROJECTS)
            self.assertEqual(count("orchestration_v2_projection_threads"), THREADS)
            long = f"thread_id = '{profile.LONG_THREAD}'"
            answers = database.execute(
                "SELECT json_extract(payload_json, '$.text') FROM"
                f" orchestration_v2_projection_messages WHERE {long} AND role = 'assistant'"
            ).fetchall()
            self.assertEqual(len(set(answers)), 12)
            for (answer,) in answers:
                # What tern draws with the frame that shows its row.
                self.assertLess(len(answer.encode()), 4096)
            items = database.execute(
                "SELECT json_extract(payload_json, '$.text') FROM"
                f" orchestration_v2_projection_turn_items WHERE {long}"
                " AND type = 'assistant_message'"
            ).fetchall()
            self.assertEqual(sorted(items), sorted(answers))
        settings = json.loads((folder / "settings.json").read_text())
        self.assertEqual((settings["kept"], settings["sidebarAutoSettleAfterDays"]), (1, None))

    def test_the_conversations_go_beside_the_threads(self):
        folder = self.database()
        self.side.profile.fill()
        made = conversations()
        self.side.profile.converse(made)
        with contextlib.closing(sqlite3.connect(folder / "statev2.sqlite")) as database:
            for conversation in made:
                rows = database.execute(
                    "SELECT turn_item_id, payload_json, run_id FROM"
                    " orchestration_v2_projection_turn_items WHERE thread_id = ? ORDER BY ordinal",
                    [conversation.thread],
                ).fetchall()
                names = [identity.rpartition("~")[2] for identity, _, _ in rows]
                self.assertEqual(names, list(conversation.items))
                for name, (_, text, run) in zip(names, rows):
                    # Its paths are in the folder of the thread's project.
                    made_of = json.dumps(conversation.items[name].payload)
                    payload = json.loads(text)
                    expected = json.loads(made_of.replace("/W/main", "/W/main-0"))
                    self.assertEqual({**payload, **expected}, payload)
                    # The server reads no row it would write in another way.
                    compact = json.dumps(payload, ensure_ascii=False, separators=(",", ":"))
                    self.assertEqual(text, compact)
                    self.assertEqual((payload["runId"], run), (run, payload["runId"]))
                runs = "SELECT COUNT(*) FROM orchestration_v2_projection_runs WHERE thread_id = ?"
                [turns] = database.execute(runs, [conversation.thread]).fetchone()
                self.assertEqual(turns, len(conversation.turns))
            [threads_there] = database.execute(
                "SELECT COUNT(*) FROM orchestration_v2_projection_threads"
            ).fetchone()
        self.assertEqual(threads_there, THREADS + len(made))
        shown = made[-1].turns[-1][1].payload["output"]["htmlRender"]["attachmentId"]
        self.assertTrue((folder / "attachments" / f"{shown}.html").is_file())

    def test_a_database_of_another_shape_is_refused(self):
        with self.assertRaisesRegex(benchmark.Invalid, "left 0 databases"):
            self.side.profile.fill()
        folder = self.database()
        with contextlib.closing(sqlite3.connect(folder / "statev2.sqlite")) as database:
            database.execute("DROP TABLE orchestration_v2_projection_plans")
        with self.assertRaisesRegex(benchmark.Invalid, "does not take the recorded threads"):
            self.side.profile.fill()


class Builds(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name)

    def build(self, printed, code=0, **options):
        """A side after its build, whose cargo ends with `code`. `ran` has what cargo did."""
        self.ran = []
        target = self.folder / f"{printed}-target"
        target.mkdir()
        for name in ("tern", "tern-server"):
            (target / name).write_text(printed)

        def finish(command, seconds, **options):
            if command[1] in ("clean", "build"):
                self.ran.append(command[1])
                self.assertEqual(options["env"]["CARGO_TARGET_DIR"], str(target))
            if command[1] == "clean":
                return code, None, None
            if command[1] == "build":
                built = [
                    {
                        "reason": "compiler-artifact",
                        "target": {"name": name, "kind": ["bin"]},
                        "profile": {"opt_level": "3"},
                        "executable": str(target / name),
                    }
                    for name in ("tern", "tern-server")
                ]
                return code, "\n".join(["a build script's words", *map(json.dumps, built)]), None
            Path(command[-1]).mkdir()
            return 0, None, None

        with mock.patch.object(benchmark, "describe", lambda root: {}):
            side = desktop.Side(".", str(self.folder / printed), str(target), {}, **options)
        with mock.patch.object(desktop.seed_target, "finish", finish):
            with contextlib.redirect_stderr(io.StringIO()):
                side.build({})
        return side

    def test_a_side_has_its_programs_and_adapter_in_one_folder(self):
        reference, candidate = self.build("reference"), self.build("candidate")
        for side in (reference, candidate):
            self.assertIsNone(side.problem)
            self.assertEqual(Path(side.program).read_text(), Path(side.folder).name)
            self.assertTrue((Path(side.program).parent / "tern-server").exists())
            self.assertTrue((Path(side.program).parent / "bridge").is_dir())
            self.assertEqual(side.facts["profile"], {"name": "release", "opt_level": "3"})

    def test_a_side_of_two_is_never_one_that_was_built_there_before(self):
        self.assertIsNone(self.build("reference", anew=True).problem)
        self.assertEqual(self.ran, ["clean", "build"])
        # What is left there could be another checkout's, so it is not built on.
        side = self.build("candidate", code=101, anew=True)
        self.assertIn("cargo did not remove what is left", str(side.problem))
        self.assertEqual(self.ran, ["clean"])
        # One checkout builds where it always does.
        self.build("this")
        self.assertEqual(self.ran, ["build"])

    def test_a_side_that_does_not_build_has_no_number(self):
        side = self.build("reference", code=101)
        with contextlib.redirect_stderr(io.StringIO()):
            report = side.run(["tern/startup", "tern/memory"])
        self.assertEqual(report["benchmarks"], [])
        self.assertEqual(
            [failed["benchmark"] for failed in report["invalid"]], ["tern/startup", "tern/memory"]
        )
        self.assertIn("it did not build", report["invalid"][0]["reason"])

    def test_windows_starts_no_build_that_would_write_to_the_start_menu(self):
        self.assertFalse(desktop.writes_start_menu(benchmark.ROOT))
        (self.folder / "crates").mkdir()
        (self.folder / "crates" / "notify.rs").write_text("pub fn start() {}")
        with mock.patch.object(benchmark, "describe", lambda root: {}):
            side = desktop.Side(str(self.folder), "programs", "target", {})
        # A git that calls this test, such as a rebase's, sets GIT_DIR.
        env = {name: value for name, value in os.environ.items() if not name.startswith("GIT_")}
        with mock.patch.dict(os.environ, env, clear=True):
            subprocess.run(["git", "init", "-q", str(self.folder)], check=True)
            subprocess.run(["git", "add", "."], cwd=self.folder, check=True)
            with contextlib.redirect_stderr(io.StringIO()):
                with mock.patch.object(desktop.os, "name", "nt"):
                    side.build({})
                    self.assertIn("in your Start menu", str(side.problem))
                    # Git that fails or hangs says nothing of the build.
                    (self.folder / ".git" / "HEAD").write_text("")
                    side.build({})
                    self.assertIn("git could not search its source", str(side.problem))
                    stalled = benchmark.Problem("git did not end")
                    with mock.patch.object(desktop.seed_target, "finish", side_effect=stalled):
                        side.build({})
                    self.assertIs(side.problem, stalled)


class Displays(unittest.TestCase):
    MAIN = display.Display("main", True, 0, 0)
    OTHER = display.Display("other", False, 1920, 0)

    def test_the_windows_leave_the_main_display_free(self):
        self.assertEqual(display.choose(None, [self.MAIN, self.OTHER]), self.OTHER)
        self.assertIsNone(display.choose(None, [self.MAIN]))
        self.assertIsNone(display.choose(None, []))
        self.assertEqual(display.choose("MAIN", [self.MAIN, self.OTHER]), self.MAIN)

    def test_a_display_that_is_not_there_stops_the_run(self):
        with self.assertRaisesRegex(benchmark.Problem, "is main \\(the main one\\), other"):
            display.choose("gone", [self.MAIN, self.OTHER])
        with self.assertRaisesRegex(benchmark.Problem, "leave --display out"):
            display.choose("gone", [])

    def test_what_each_system_prints_is_read(self):
        shown = {"_name": "A display", "_spdisplays_resolution": "1 x 2"}
        card = {"sppci_model": "Apple M1", "spdisplays_ndrvs": [shown]}
        printed = json.dumps({"SPDisplaysDataType": [card]})
        self.assertEqual(display.macos_graphics(printed), ("1 x 2", "Apple M1"))
        # A virtual machine may leave names out.
        printed = json.dumps({"SPDisplaysDataType": [{"_name": "A card", "spdisplays_ndrvs": [{}]}]})
        self.assertEqual(display.macos_graphics(printed), ("", "A card"))
        card = {"Name": "Hyper-V", "CurrentHorizontalResolution": 1024}
        card["CurrentVerticalResolution"] = 768
        self.assertEqual(display.windows_graphics(json.dumps(card)), ("1024x768", "Hyper-V"))
        without = {**card, "CurrentHorizontalResolution": None}
        self.assertEqual(display.windows_graphics(json.dumps([without])), ("", "Hyper-V"))
        self.assertEqual(
            display.linux_graphics("GPU0:\n\tdeviceName         = llvmpipe (LLVM 20)\n"),
            (None, "llvmpipe (LLVM 20)"),
        )

    def test_a_linux_without_a_display_gets_a_virtual_one(self):
        with mock.patch.dict(os.environ, {"DISPLAY": "", "WAYLAND_DISPLAY": ""}):
            with mock.patch.object(display.sys, "platform", "linux"):
                with mock.patch.object(display.shutil, "which", lambda name: None):
                    with self.assertRaisesRegex(benchmark.Problem, "no xvfb-run"):
                        display.virtual_display()
                with mock.patch.object(display.shutil, "which", lambda name: name):
                    with mock.patch.object(display.os, "execvp") as again:
                        display.virtual_display()
                        self.assertEqual(again.call_args.args[0], "xvfb-run")
                        os.environ["DISPLAY"] = ":1"
                        display.virtual_display()
                        self.assertEqual(again.call_count, 1)


if __name__ == "__main__":
    unittest.main()
