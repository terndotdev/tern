"""Tests for scripts/cargo-slot: how many commands run at once, when a slot is
free again, and what a waiting run says. The lock files are in a scratch folder.

CI runs them on Linux alone. When the module's part for Windows changes, run
them there too: python -B -m unittest discover -s scripts -p test_cargo_slot.py

usage: python3 -B -m unittest discover -s scripts -p 'test_*.py'
"""

import contextlib
import ctypes
import io
import os
import signal
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path
from unittest import mock

import cargo_slot

SCRIPT = Path(__file__).with_name("cargo-slot")
DEADLINE = 30
# Says it is running, then goes on until its standard input closes. Others show
# this command while they wait, so it does not hold the word itself.
HOLD = "import sys; print('RUNNING'.lower(), flush=True); sys.stdin.read()"
WINDOWS = sys.platform == "win32"
# Each run gets a console of its own on Windows, without a window, so a Ctrl-C
# reaches that run alone, as `start_new_session` has it elsewhere.
OWN_CONSOLE = subprocess.CREATE_NO_WINDOW if WINDOWS else 0
# Presses Ctrl-C in the console of another process, which it has to join for that.
CTRL_C = """
import ctypes, sys
kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
kernel32.FreeConsole()
for call, arguments in (
    (kernel32.AttachConsole, (int(sys.argv[1]),)),
    (kernel32.SetConsoleCtrlHandler, (None, True)),
    (kernel32.GenerateConsoleCtrlEvent, (0, 0)),
):
    if not call(*arguments):
        raise ctypes.WinError(ctypes.get_last_error())
"""


def interrupt(process):
    """Stops a run as Ctrl-C does."""
    if WINDOWS:
        subprocess.run([sys.executable, "-c", CTRL_C, str(process.pid)], check=True)
    else:
        os.kill(process.pid, signal.SIGINT)


def kill(process):
    """Kills a run, together with its command except on Windows, where a kill ends one process."""
    if WINDOWS:
        process.kill()
    else:
        with contextlib.suppress(ProcessLookupError):
            os.killpg(process.pid, signal.SIGKILL)


class Slots(unittest.TestCase):
    def setUp(self):
        if WINDOWS:
            # Some shells start their commands with Ctrl-C ignored, which the runs would inherit.
            ctypes.WinDLL("kernel32").SetConsoleCtrlHandler(None, False)
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name).resolve()
        self.env = {
            name: value
            for name, value in os.environ.items()
            if not name.startswith(("TERN_", "CARGO_"))
        }
        self.env.update(
            HOME=folder.name,
            TERN_CARGO_SLOTS="1",
            TERN_CARGO_SLOTS_DIR=str(self.folder / "slots"),
        )

    def start(self, *command, **env):
        """Starts a command in a worktree of its own, with its output in a file."""
        number = len(list(self.folder.glob("worktree-*")))
        worktree = self.folder / f"worktree-{number}"
        (worktree / ".git").mkdir(parents=True)
        (worktree / "crates").mkdir()
        log = self.folder / f"log-{number}"
        with open(log, "w") as output:
            process = subprocess.Popen(
                [sys.executable, "-B", str(SCRIPT), *command],
                cwd=worktree / "crates",
                env={**self.env, **env},
                stdin=subprocess.PIPE,
                stdout=output,
                stderr=subprocess.STDOUT,
                start_new_session=True,
                creationflags=OWN_CONSOLE,
            )
        process.log, process.worktree = log, worktree
        self.addCleanup(self.stop, process)
        return process

    def hold(self, **env):
        return self.start(sys.executable, "-c", HOLD, **env)

    def stop(self, process):
        kill(process)
        process.stdin.close()
        process.wait()
        self.wait_for_the_command_to_end(process)

    def wait_for_the_command_to_end(self, process):
        """Waits until nothing the run started has its log open, which only Windows tells:
        it deletes no open file."""
        end = time.monotonic() + DEADLINE
        while WINDOWS and process.log.exists():
            try:
                process.log.unlink()
            except PermissionError:
                self.assertLess(time.monotonic(), end, "the command still runs")
                time.sleep(0.02)

    def wait_for(self, process, text):
        end = time.monotonic() + DEADLINE
        while text not in process.log.read_text():
            self.assertLess(time.monotonic(), end, f"{text!r} not in {process.log.read_text()!r}")
            time.sleep(0.02)

    def test_the_third_of_three_waits_names_the_holders_and_starts_when_one_ends(self):
        first, second = self.hold(TERN_CARGO_SLOTS="2"), self.hold(TERN_CARGO_SLOTS="2")
        self.wait_for(first, "running")
        self.wait_for(second, "running")
        third = self.hold(TERN_CARGO_SLOTS="2")
        self.wait_for(third, "waiting for one of 2 slots")
        for holder in (first, second):
            self.wait_for(third, f"{holder.worktree}: {sys.executable} -c")
            self.wait_for(third, f"(pid {holder.pid})")
        self.assertNotIn("running", third.log.read_text())
        second.stdin.close()
        self.assertEqual(second.wait(DEADLINE), 0)
        self.wait_for(third, "running")
        self.assertEqual(third.log.read_text().count("waiting"), 1)

    def test_a_killed_run_frees_its_slot(self):
        first = self.hold()
        self.wait_for(first, "running")
        kill(first)
        first.wait(DEADLINE)
        # On Windows cargo went on without its slot when only cargo-slot was killed.
        self.wait_for_the_command_to_end(first)
        self.wait_for(self.hold(), "running")

    def test_a_stopped_run_stops_its_command_then_frees_its_slot(self):
        stops = {signal.SIGINT: interrupt}
        if not WINDOWS:  # Its SIGTERM is a kill.
            stops[signal.SIGTERM] = lambda run: os.kill(run.pid, signal.SIGTERM)
        for number, stop in stops.items():
            # It ends with a code of its own, which shows that the signal reached it.
            command = (
                "import signal, sys, time\n"
                f"signal.signal({int(number)}, lambda *_: sys.exit(7))\n"
                "print('running', flush=True)\n"
                "while True: time.sleep(0.01)"
            )
            first = self.start(sys.executable, "-c", command)
            self.wait_for(first, "running")
            stop(first)
            self.assertEqual(first.wait(DEADLINE), 7)
        self.wait_for(self.hold(), "running")

    def test_a_process_the_command_leaves_behind_holds_no_slot(self):
        pid = self.folder / "pid"
        leave = (
            "import subprocess, sys; "
            "left = subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(60)'], "
            f"close_fds=False); open({str(pid)!r}, 'w').write(str(left.pid))"
        )
        self.assertEqual(self.start(sys.executable, "-c", leave).wait(DEADLINE), 0)
        self.wait_for(self.hold(), "running")
        # It still runs, or this fails.
        os.kill(int(pid.read_text()), signal.SIGTERM)

    def test_a_build_inside_a_slot_takes_no_second_one(self):
        inner = (sys.executable, "-B", str(SCRIPT), sys.executable, "-c", "print('inner')")
        nested = self.start(*inner)
        self.assertEqual(nested.wait(DEADLINE), 0)
        self.assertIn("inner", nested.log.read_text())

    def test_zero_slots_set_no_limit(self):
        self.wait_for(self.hold(), "running")
        self.wait_for(self.hold(TERN_CARGO_SLOTS="0"), "running")

    def test_a_folder_it_cannot_use_does_not_stop_the_build(self):
        (self.folder / "slots").write_text("")
        run = self.start(sys.executable, "-c", "print('ran')")
        self.assertEqual(run.wait(DEADLINE), 0)
        self.assertIn("without a slot", run.log.read_text())
        self.assertIn("ran", run.log.read_text())

    def test_the_exit_code_is_the_commands(self):
        self.assertEqual(self.start(sys.executable, "-c", "exit(3)").wait(DEADLINE), 3)
        killed = self.start(sys.executable, "-c", "import os; os.kill(os.getpid(), 9)")
        # Windows has no signals: the number is the exit code itself.
        self.assertEqual(killed.wait(DEADLINE), 9 if WINDOWS else 137)
        missing = self.start(str(self.folder / "missing"))
        self.assertEqual(missing.wait(DEADLINE), 127)
        self.assertIn("Could not run", missing.log.read_text())

    def test_a_slot_count_that_is_no_number_says_what_to_set(self):
        run = self.hold(TERN_CARGO_SLOTS="two")
        self.assertEqual(run.wait(DEADLINE), 1)
        self.assertIn("TERN_CARGO_SLOTS is 'two'", run.log.read_text())


class Settings(unittest.TestCase):
    def test_a_scratch_home_still_shares_the_accounts_slots(self):
        accounts = cargo_slot.slots_folder({})
        names = ("HOME", "USERPROFILE", "LOCALAPPDATA", "XDG_CACHE_HOME")
        scratch = dict.fromkeys(names, os.path.abspath("/scratch"))
        # The system's calls read the process's own variables.
        with mock.patch.dict(os.environ, scratch):
            self.assertEqual(cargo_slot.slots_folder(scratch), accounts)

    def test_a_build_uses_about_60_percent_of_the_cores(self):
        jobs = [cargo_slot.build_jobs(cores) for cores in (1, 4, 8, 10, 12)]
        self.assertEqual(jobs, [1, 2, 5, 6, 7])

    def test_the_jobs_a_person_set_stay(self):
        with tempfile.TemporaryDirectory() as folder:
            env = {"TERN_CARGO_SLOTS_DIR": folder}
            with mock.patch.object(cargo_slot, "performance_cores", return_value=10):
                with cargo_slot.held(["build"], folder, env) as variables:
                    self.assertEqual(variables["CARGO_BUILD_JOBS"], "6")
                env["CARGO_BUILD_JOBS"] = "3"
                with cargo_slot.held(["build"], folder, env) as variables:
                    self.assertNotIn("CARGO_BUILD_JOBS", variables)

    def test_a_build_that_cannot_be_tied_to_its_run_goes_on_and_says_so(self):
        refused = mock.patch.object(
            cargo_slot, "command_ends_with_this_process", side_effect=OSError(5, "refused")
        )
        said = io.StringIO()
        with tempfile.TemporaryDirectory() as folder:
            env = {"TERN_CARGO_SLOTS_DIR": folder}
            with refused, contextlib.redirect_stderr(said):
                with cargo_slot.held(["build"], folder, env) as variables:
                    self.assertEqual(variables[cargo_slot.HOLDING], "1")
        self.assertIn("(refused)", said.getvalue())

    def test_a_run_that_waits_goes_before_one_that_comes_later(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)

        def lock_file(name):
            file = os.open(os.path.join(folder.name, name), os.O_RDWR | os.O_CREAT)
            self.addCleanup(os.close, file)
            return file

        slot, queue, waiting = lock_file("a"), lock_file("b"), lock_file("b")
        self.assertTrue(cargo_slot.try_lock(waiting))

        def leave(_seconds):
            # The slot is free, and the run that waited longer takes its turn now.
            cargo_slot.unlock(waiting)

        with mock.patch.object(cargo_slot.time, "sleep", side_effect=leave) as sleep:
            with contextlib.redirect_stderr(io.StringIO()):
                self.assertEqual(cargo_slot.take([slot], queue), slot)
        self.assertEqual(sleep.call_count, 1)


if __name__ == "__main__":
    unittest.main()
