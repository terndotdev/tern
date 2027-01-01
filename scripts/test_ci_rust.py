"""Tests for scripts/ci-rust.sh: when the app gets its second clippy check, and
how it says how many tests ran.

usage: python3 -B -m unittest discover -s scripts -p 'test_*.py'
"""

import os
import subprocess
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).with_name("ci-rust.sh")
OPTIONS = "--all-targets --locked -- -D warnings"


@unittest.skipIf(os.name == "nt", "the stand-in for cargo is a shell script")
class Clippy(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name)
        self.log = self.folder / "log"
        self.fail_on("nothing")

    def fail_on(self, words):
        """Puts a cargo first on PATH that writes down its commands and fails on one with `words`."""
        cargo = self.folder / "cargo"
        cargo.write_text(f'#!/bin/sh\necho "$*" >> "{self.log}"\ncase "$*" in *"{words}"*) exit 1 ;; esac\n')
        cargo.chmod(0o755)

    def run_script(self, *arguments):
        """The commands cargo was given, and whether the script passed."""
        env = {**os.environ, "PATH": f"{self.folder}{os.pathsep}{os.environ['PATH']}"}
        self.log.write_text("")
        result = subprocess.run([str(SCRIPT), *arguments], env=env, capture_output=True, text=True)
        return self.log.read_text().splitlines(), result.returncode == 0

    def test_the_app_is_checked_again_with_the_state_as_its_module(self):
        for crates in ("-p tern", "-p tern -p tern-state -p tern-ui", "-p tern-ui -p tern", "--workspace"):
            with self.subTest(crates):
                first = f"clippy {crates} {OPTIONS}"
                second = f"clippy {crates} --no-default-features {OPTIONS}"
                self.assertEqual(self.run_script("clippy", crates), ([first, second], True))

    def test_without_the_app_there_is_one_check(self):
        for crates in ("-p tern-server", "-p tern-ui -p tern-state"):
            with self.subTest(crates):
                self.assertEqual(len(self.run_script("clippy", crates)[0]), 1)

    def test_either_check_fails_the_run(self):
        self.fail_on("--no-default-features")
        self.assertFalse(self.run_script("clippy", "-p tern")[1])
        self.fail_on("clippy -p tern --all-targets")
        commands, passed = self.run_script("clippy", "-p tern")
        self.assertEqual((len(commands), passed), (1, False))


@unittest.skipIf(os.name == "nt", "the stand-in for cargo is a shell script")
class Counts(unittest.TestCase):
    def run_tests(self, check, printed, status=0):
        """The step's outputs when nextest prints `printed`, and the script's exit status."""
        with tempfile.TemporaryDirectory() as folder:
            cargo, output = Path(folder, "cargo"), Path(folder, "output")
            cargo.write_text(f"#!/bin/sh\ncat >&2 <<'END'\n{printed}\nEND\nexit {status}\n")
            cargo.chmod(0o755)
            output.touch()
            path = f"{folder}{os.pathsep}{os.environ['PATH']}"
            env = {**os.environ, "PATH": path, "GITHUB_OUTPUT": str(output)}
            result = subprocess.run([str(SCRIPT), check, "-p tern"], env=env, capture_output=True, text=True)
            self.assertIn(printed, result.stdout)
            return output.read_text().split(), result.returncode

    def test_the_last_summary_gives_the_counts(self):
        for check in ("test", "node"):
            for summary, outputs in {
                "3815 tests run: 3815 passed (1 slow), 421 skipped": ["ran=3815", "skipped=421"],
                "1 test run: 1 passed, 0 skipped": ["ran=1", "skipped=0"],
                "0 tests run: 0 passed, 7 skipped": ["ran=0", "skipped=7"],
            }.items():
                with self.subTest(check=check, summary=summary):
                    printed = f"a test says Summary [ 1s] 9 tests run: 9 passed\n     Summary [   0.123s] {summary}"
                    self.assertEqual(self.run_tests(check, printed), (outputs, 0))

    def test_a_failed_test_fails_the_step_and_is_counted(self):
        printed = "     Summary [   1.000s] 5/8 tests run: 4 passed, 1 failed, 2 skipped\nerror: test run failed"
        self.assertEqual(self.run_tests("test", printed, 100), (["ran=5", "skipped=2"], 100))

    def test_tests_that_do_not_build_have_no_count(self):
        self.assertEqual(self.run_tests("test", "error: could not compile", 101), ([], 101))


if __name__ == "__main__":
    unittest.main()
