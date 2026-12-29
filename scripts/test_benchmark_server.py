"""Tests for scripts/benchmark-server.mjs: what it does with a server that does not
start, does not answer, answers something else or does not stop, and that neither
a server nor a file is left. The server is a stand-in that Node runs
(scripts/benchmark-server/stand-in.mjs), so nothing is built.

usage: python3 scripts/test_benchmark_server.py
"""

import importlib.util
import json
import os
import shutil
import signal
import subprocess
import tempfile
import time
import unittest
from pathlib import Path

SCRIPTS = Path(__file__).parent
DRIVER = SCRIPTS / "benchmark-server.mjs"
NODE = shutil.which("node")
# Seconds a server has where the test waits for all of them. It still has to start in them.
SHORT = "5"
# What only a server that counts can say.
COUNTS = ("statements", "steps")

spec = importlib.util.spec_from_file_location("benchmark", SCRIPTS / "benchmark.py")
benchmark = importlib.util.module_from_spec(spec)
spec.loader.exec_module(benchmark)


@unittest.skipIf(os.name == "nt", "the stand-in is started by a shell script")
class Driver(unittest.TestCase):
    def setUp(self):
        self.assertIsNotNone(NODE, "Install Node 22.13 or later; the driver runs on it")
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name).resolve()
        self.temporary = self.folder / "tmp"
        self.temporary.mkdir()
        self.log = self.folder / "starts.jsonl"

    def start(self, mode, *arguments):
        """Starts the driver on a server that does what `mode` says."""
        server = self.folder / "tern-server"
        stand_in = SCRIPTS / "benchmark-server" / "stand-in.mjs"
        server.write_text(
            f'#!/bin/sh\nexec "{NODE}" --no-warnings "{stand_in}" {mode} "{self.log}" "$@"\n',
            encoding="utf-8",
        )
        server.chmod(0o755)
        private = {"CLAUDE_CONFIG_DIR": "/person/.claude", "CODEX_HOME": "/person/.codex"}
        driver = subprocess.Popen(
            [NODE, "--no-warnings", str(DRIVER), *arguments, str(server), "startup"],
            env={**os.environ, **private, "TMPDIR": str(self.temporary)},
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        self.addCleanup(driver.kill)
        return driver

    def starts(self):
        """What each server that started wrote down."""
        if not self.log.exists():
            return []
        return [json.loads(line) for line in self.log.read_text(encoding="utf-8").splitlines()]

    def finish(self, driver):
        """What the driver printed, once it ended with nothing left of its servers."""
        printed, errors = driver.communicate(timeout=120)
        # One that was killed as the driver ended may take a moment to go.
        end = time.monotonic() + 30
        for started in self.starts():
            with self.assertRaises(ProcessLookupError):
                while time.monotonic() < end:
                    os.kill(started["pid"], 0)
                    time.sleep(0.02)
        self.assertEqual(list(self.temporary.iterdir()), [])
        return printed, errors

    def failed(self, mode, *reasons, deadline="60"):
        """Fails for `reasons`, all of which scripts/benchmark.py keeps."""
        driver = self.start(mode, "--deadline", deadline)
        printed, errors = self.finish(driver)
        self.assertEqual((driver.returncode, printed), (1, ""))
        for reason in reasons:
            self.assertIn(reason, errors.strip()[-benchmark.ERROR_CHARACTERS :])

    def test_a_server_that_answers_is_timed_on_a_copy_of_its_own(self):
        driver = self.start("answers")
        printed, errors = self.finish(driver)
        self.assertEqual((driver.returncode, errors), (0, ""))
        result = benchmark.read(printed, "tern-server/startup")
        ready, shell = (work for work in result["workloads"] if work["unit"] == "ns")
        self.assertEqual((ready["id"], shell["id"]), ("ready", "first-shell"))
        for workload in (ready, shell):
            self.assertEqual(len(workload["samples"]), 15)
            self.assertTrue((SCRIPTS.parent / workload["fixture"]).is_file())
        self.assertEqual(shell["counts"], {"projects": 20, "threads": 201})
        self.assertEqual(
            ready["counts"],
            # As docs/performance.md says, but for the 151 events tern-server adds at its
            # first start on them, which the stand-in does not.
            {
                "projects": 20,
                "threads": 201,
                "turns": 950,
                "messages": 2_200,
                "rows": 4_700,
                "events": 36_573,
            },
        )
        # Two to make the data, two to warm up, the samples and the counted ones.
        asked = [started["env"].get("TERN_DATABASE_WORK") for started in self.starts()]
        self.assertEqual(asked, [None] * 19 + ["1"] * 5)
        # This one is from before the counts, so it has the size of its answers alone.
        lacking = {failed["workload"]: failed["reason"] for failed in result["invalid"]}
        starts = [f"{name}/{count}" for name in ("ready", "first-shell") for count in COUNTS]
        self.assertEqual(list(lacking), starts)
        for reason in lacking.values():
            self.assertIn("from before #1704", reason)
        sizes = [work["id"] for work in result["workloads"] if work["unit"] != "ns"]
        self.assertEqual(sizes, ["ready/answer-bytes", "first-shell/answer-bytes"])

    def counted(self, mode):
        """The samples of what the driver counts on such a server, and the reasons for what it
        does not, by their workloads."""
        driver = self.start(mode)
        printed, errors = self.finish(driver)
        self.assertEqual((driver.returncode, errors), (0, ""))
        result = benchmark.read(printed, "tern-server/startup")
        counted = {work["id"]: work["samples"] for work in result["workloads"]}
        self.assertEqual((len(counted.pop("ready")), len(counted.pop("first-shell"))), (15, 15))
        return counted, {
            failed["workload"]: failed["reason"] for failed in result.get("invalid", [])
        }

    def test_what_the_database_did_for_a_client_is_counted_apart_from_the_times(self):
        counted, missing = self.counted("counts")
        self.assertEqual(missing, {})
        sizes = {name: counted.pop(f"{name}/answer-bytes") for name in ("ready", "first-shell")}
        self.assertEqual(
            counted,
            {
                "ready/statements": [60] * 5,
                "ready/steps": [2_000] * 5,
                "first-shell/statements": [7] * 5,
                "first-shell/steps": [500] * 5,
            },
        )
        for samples in sizes.values():
            self.assertEqual((len(samples), len(set(samples))), (5, 1))
        self.assertGreater(sizes["first-shell"][0], sizes["ready"][0])

    def test_what_a_server_did_beside_work_of_its_own_does_not_count(self):
        counted, missing = self.counted("busy")
        self.assertEqual(counted, {})
        for name in ("ready", "first-shell"):
            for count in (*COUNTS, "answer-bytes"):
                reason = missing.pop(f"{name}/{count}")
                self.assertIn("did work of its own during all but 0 of 15 passes", reason)
        self.assertEqual(missing, {})

    def test_a_server_that_does_not_start_says_why_after_a_long_log(self):
        self.failed("exits", "tern-server exited with 3", "the stand-in cannot open its database")

    def test_a_server_gets_nothing_of_the_person(self):
        self.failed("exits", "exited with 3")
        [started] = self.starts()
        env = started["env"]
        self.assertEqual(env["TERN_KEYCHAIN"], "off")
        for name in ("CLAUDE_CONFIG_DIR", "CODEX_HOME", "GH_TOKEN", "TERN_NODE"):
            self.assertNotIn(name, env)
        for name in ("HOME", "TMPDIR", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_RUNTIME_DIR"):
            self.assertIn(self.temporary, Path(env[name]).parents)
        # The first holds stand-ins, which hide any the system has.
        first, *others = env["PATH"].split(":")
        self.assertIn(self.temporary, Path(first).parents)
        self.assertLessEqual({"claude", "codex", "agy", "git", "gh"}, {*started["programs"]})
        self.assertEqual(others, ["/usr/bin", "/bin"])

    def test_a_server_that_never_listens_is_stopped_at_the_deadline(self):
        reason = f"tern-server's start took over {SHORT} s"
        self.failed("silent", reason, "the stand-in waits", deadline=SHORT)

    def test_a_server_that_does_not_stop_is_ended(self):
        reason = f"tern-server did not stop in {SHORT} s once its standard input closed"
        self.failed("deaf", reason, deadline=SHORT)

    def test_a_stream_that_is_never_synchronized_has_no_time(self):
        reason = f"orchestration.subscribeShell took over {SHORT} s"
        self.failed("unsynchronized", reason, deadline=SHORT)

    def test_a_stream_the_server_ends_has_no_time(self):
        self.failed("refuses", "ended before it was synchronized")
        self.log.unlink()
        self.failed("dies", "tern-server exited with 9")

    def test_an_answer_without_all_there_is_has_no_time(self):
        self.failed("forgets", "Expected 201 (", " threads, got 200 (")

    def test_stopping_the_driver_stops_the_server(self):
        driver = self.start("silent")
        while not (self.log.exists() and self.log.read_text(encoding="utf-8").endswith("\n")):
            self.assertIsNone(driver.poll())
            time.sleep(0.02)
        driver.send_signal(signal.SIGTERM)
        self.finish(driver)
        self.assertEqual(driver.returncode, 143)

    def test_arguments_it_cannot_use_show_the_usage(self):
        for arguments in ([], ["tern-server"], ["tern-server", "writes"], ["--deadline", "no"]):
            with self.subTest(arguments=arguments):
                driver = subprocess.run(
                    [NODE, str(DRIVER), *arguments], capture_output=True, text=True, timeout=60
                )
                self.assertEqual(driver.returncode, 2)
                self.assertIn("usage: node scripts/benchmark-server.mjs", driver.stderr)


if __name__ == "__main__":
    unittest.main()
