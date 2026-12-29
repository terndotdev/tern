"""Tests for scripts/benchmark-desktop.py: which launches of tern count, what a build
that opens no thread when asked leaves, that no process outlives a run, and what the
scratch profile holds. tern, its server and the reader of their memory are stand-ins
that Python runs, so nothing is built and no window opens.

usage: python3 scripts/test_benchmark_desktop.py
"""

import contextlib
import importlib.util
import io
import json
import os
import signal
import sqlite3
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

SCRIPT = Path(__file__).with_name("benchmark-desktop.py")
spec = importlib.util.spec_from_file_location("benchmark_desktop", SCRIPT)
desktop = importlib.util.module_from_spec(spec)
spec.loader.exec_module(desktop)
benchmark, app, profile = desktop.benchmark, desktop.desktop_app, desktop.desktop_profile
display = desktop.desktop_display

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
used = os.path.exists(os.path.join(home, "used"))
time.sleep(said.get("late", 0))
say("tern-mark 1.0 takes requests")
say("tern-frame 1.9 0.1")
say("tern-mark 2.0 first frame")
say("tern-frame 2.1 0.1")
say(f"tern-mark 3.0 sidebar filled, {{{threads} if used else 0}} threads")
say("tern-frame 3.1 0.1")
for line in sys.stdin:
    say(f"tern-mark 4.0 asked to {{line.strip()}}")
    if line.startswith("open"):
        say("tern-frame 4.1 0.1")
        say("tern-mark 5.0 thread snapshot, 24 rows")
    say("tern-frame 5.1 0.1")
"""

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
        for name, value in (("SETTLE_SECONDS", 0), ("STARTS", 2), ("READINGS", 4)):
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

    def refused(self, side, reason, name="startup"):
        report = self.run_one(side, name)
        self.assertEqual(report["benchmarks"], [])
        [failed] = report["invalid"]
        self.assertEqual(failed["benchmark"], f"tern/{name}")
        self.assertIn(reason, failed["reason"])
        self.assertFalse(self.server_runs())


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
        self.assertFalse(self.server_runs())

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
            self.refused(stalled, "It printed last: tern-mark 1.0 takes requests / no screen")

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


class Memory(StandIns):
    def test_the_processes_are_told_apart_and_added_up(self):
        report = self.run_one(self.made(sizes=[(5, 3), (7, 3), (6, 4), (6, 3)]), "memory")
        self.assertEqual(report["invalid"], [])
        [measured] = report["benchmarks"]
        works = {work["id"]: work for work in measured["workloads"]}
        self.assertEqual(
            list(works),
            [
                f"{moment}/{part}"
                for moment in ("idle", "loaded", "retained")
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


class TwoCheckouts(StandIns):
    """--ab from its arguments to the table, with what cargo would build in place."""

    def test_a_build_that_starts_late_is_slower_than_the_one_before(self):
        programs = {"a": self.side.program, "b": self.made({"late": 0.4}).program}
        built_in = []

        def build(side, variables):
            built_in.append(side.target)
            side.program = programs[os.path.basename(side.root)]
            side.facts = {"profile": {"name": "release"}}
            os.makedirs(os.path.join(side.folder, "bridge"))

        def build_reader(root, target, *_):
            built_in.append(target)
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
        # Cargo would take what it built of one checkout for the other's.
        self.assertEqual(len(set(built_in)), 3)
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
        self.assertFalse(self.server_runs())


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

    def build(self, printed, code=0):
        target = self.folder / f"{printed}-target"
        target.mkdir()
        for name in ("tern", "tern-server"):
            (target / name).write_text(printed)

        def finish(command, seconds, **options):
            if command[1:2] == ["build"]:
                self.assertEqual(options["env"]["CARGO_TARGET_DIR"], str(target))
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
            side = desktop.Side(".", str(self.folder / printed), str(target), {})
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
