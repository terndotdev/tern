"""Tests for scripts/cargo-path.sh and scripts/cargo_path.py: the scripts that
run cargo find it in the folder rustup installs it in when PATH, as a GUI app
or a non-login shell passes it, lacks that folder.

usage: python3 -m unittest discover -s scripts -p 'test_*.py'
"""

import os
import re
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPTS = Path(__file__).resolve().parent
HELPER = SCRIPTS / "cargo-path.sh"
BASH = shutil.which("bash")

sys.path.insert(0, str(SCRIPTS))
import cargo_path  # noqa: E402


def fake_cargo(folder):
    folder.mkdir(parents=True, exist_ok=True)
    cargo = folder / "cargo"
    cargo.write_text("#!/bin/sh\nexit 0\n")
    cargo.chmod(0o755)
    return cargo


class Fixture(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.scratch = Path(scratch.name)
        self.home = self.scratch / "home"
        self.home.mkdir()
        # PATH without cargo: an empty folder, as the helpers use builtins only.
        self.bare = self.scratch / "bare"
        self.bare.mkdir()

    def env(self, **extra):
        return {"HOME": str(self.home), "PATH": str(self.bare), **extra}


@unittest.skipIf(BASH is None, "bash is not installed")
class Shell(Fixture):
    def run_helper(self, env):
        # Prints where cargo resolves to and PATH after sourcing, as a script that
        # sources the helper under `set -euo pipefail` sees them.
        return subprocess.run(
            [
                BASH,
                "-c",
                'set -euo pipefail; source "$1"; command -v cargo || echo none; echo "$PATH"',
                "bash",
                str(HELPER),
            ],
            env=env,
            text=True,
            capture_output=True,
        )

    def test_finds_cargo_in_home_cargo_bin(self):
        cargo = fake_cargo(self.home / ".cargo" / "bin")
        result = self.run_helper(self.env())
        self.assertEqual(result.returncode, 0, result.stderr)
        found, path = result.stdout.splitlines()
        self.assertEqual(found, str(cargo))
        self.assertEqual(path, f"{cargo.parent}:{self.bare}")

    def test_prefers_cargo_home_over_home(self):
        fake_cargo(self.home / ".cargo" / "bin")
        cargo = fake_cargo(self.scratch / "cargo-home" / "bin")
        result = self.run_helper(self.env(CARGO_HOME=str(self.scratch / "cargo-home")))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.splitlines()[0], str(cargo))

    def test_leaves_path_alone_when_cargo_is_on_it(self):
        fake_cargo(self.home / ".cargo" / "bin")
        cargo = fake_cargo(self.bare)
        result = self.run_helper(self.env())
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.splitlines(), [str(cargo), str(self.bare)])

    def test_leaves_path_alone_when_cargo_is_set(self):
        result = self.run_helper(self.env(CARGO="/opt/cargo"))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.splitlines(), ["none", str(self.bare)])

    def test_works_without_path(self):
        cargo = fake_cargo(self.home / ".cargo" / "bin")
        result = self.run_helper({"HOME": str(self.home)})
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.splitlines()[0], str(cargo))

    def test_stops_with_what_to_do_when_cargo_is_nowhere(self):
        result = self.run_helper(self.env())
        self.assertEqual(result.returncode, 1)
        self.assertEqual(result.stdout, "")
        self.assertIn("rustup", result.stderr)


class Python(Fixture):
    def test_finds_cargo_in_home_cargo_bin(self):
        cargo = fake_cargo(self.home / ".cargo" / "bin")
        env = self.env()
        cargo_path.ensure(env)
        self.assertEqual(env["PATH"], f"{cargo.parent}{os.pathsep}{self.bare}")

    def test_prefers_cargo_home_over_home(self):
        fake_cargo(self.home / ".cargo" / "bin")
        cargo = fake_cargo(self.scratch / "cargo-home" / "bin")
        env = self.env(CARGO_HOME=str(self.scratch / "cargo-home"))
        cargo_path.ensure(env)
        self.assertEqual(env["PATH"], f"{cargo.parent}{os.pathsep}{self.bare}")

    def test_leaves_path_alone_when_cargo_is_on_it_or_set(self):
        fake_cargo(self.home / ".cargo" / "bin")
        for env in (self.env(CARGO="/opt/cargo"), self.env()):
            if "CARGO" not in env:
                fake_cargo(self.bare)
            cargo_path.ensure(env)
            self.assertEqual(env["PATH"], str(self.bare))

    def test_works_without_path(self):
        cargo = fake_cargo(self.home / ".cargo" / "bin")
        env = {"HOME": str(self.home)}
        cargo_path.ensure(env)
        self.assertEqual(env["PATH"], str(cargo.parent))

    def test_stops_with_what_to_do_when_cargo_is_nowhere(self):
        with self.assertRaises(SystemExit) as stop:
            cargo_path.ensure(self.env())
        self.assertIn("rustup", str(stop.exception.code))


class EveryScript(unittest.TestCase):
    """Every script that runs cargo goes through a helper, so none of them fails
    from a GUI app's or a non-login shell's PATH."""

    CARGO = re.compile(r"\bcargo\b")

    def test_shell_scripts_source_the_helper(self):
        for script in sorted(SCRIPTS.glob("*.sh")):
            if script == HELPER:
                continue
            text = script.read_text()
            code = [line for line in text.splitlines() if not line.lstrip().startswith("#")]
            if any(self.CARGO.search(line) for line in code):
                with self.subTest(script=script.name):
                    self.assertIn('source "$root/scripts/cargo-path.sh"', text)

    def test_python_scripts_call_the_helper(self):
        # The helper itself, the hook that reads cargo commands but runs none,
        # and the tests that put a stand-in cargo on PATH.
        others = {"cargo_path.py", "claude-cargo-guard.py"}
        others |= {"test_ci_rust.py", "test_release_workflow.py"}
        for script in [*sorted(SCRIPTS.glob("*.py")), SCRIPTS / "verify", SCRIPTS / "cargo-slot"]:
            text = script.read_text()
            if '"cargo"' in text and script.name not in others:
                with self.subTest(script=script.name):
                    self.assertIn("cargo_path.ensure()", text)


if __name__ == "__main__":
    unittest.main()
