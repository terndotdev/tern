"""Tests for scripts/measure-loop.py: which file it edits, that the edit is taken
back, what is timed, and what the commands can reach. The workspace and cargo
are stand-ins in a scratch folder.

usage: python3 -B -m unittest discover -s scripts -p 'test_*.py'
"""

import contextlib
import importlib.util
import io
import json
import os
import signal
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path
from unittest import mock

SCRIPT = Path(__file__).with_name("measure-loop.py")
spec = importlib.util.spec_from_file_location("measure_loop", SCRIPT)
measure_loop = importlib.util.module_from_spec(spec)
spec.loader.exec_module(measure_loop)

# Notes each command that builds, with whether the edit is there and what it can
# reach, and fails or stalls when a test asks for it.
CARGO = """#!/bin/sh
[ "$1 $2" = "nextest --version" ] && exit "${NO_NEXTEST:-0}"
[ "$1" = metadata ] && exec cat "$STAND_IN/metadata.json"
edit=clean
grep -rq tern_measure_loop_edit "$STAND_IN/crates" && edit=edited
echo "$edit $*" >> "$STAND_IN/calls"
echo "$HOME $TERN_KEYCHAIN ${GH_TOKEN:-none}" >> "$STAND_IN/reached"
if [ "$2" = --timings ]; then
    mkdir -p "$CARGO_TARGET_DIR/cargo-timings"
    echo report > "$CARGO_TARGET_DIR/cargo-timings/cargo-timing.html"
fi
[ -e "$STAND_IN/stall" ] && [ $edit = edited ] && { touch "$STAND_IN/stalled"; sleep 60; }
case "$edit $*" in $(cat "$STAND_IN/fail" 2>/dev/null)) exit 101 ;; esac
exit 0
"""
CLIPPY = "clippy -p {0} --all-targets --locked -- -D warnings"
BUILD_TESTS = "nextest run -p {0} --locked --no-run"
TEST = "nextest run -p {0} --locked --no-fail-fast --no-tests=pass"


class Workspace(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name).resolve()
        self.sources = {}
        packages = [
            self.package("tern-protocol", "protocol", "lib"),
            self.package("tern", "app", "bin", "tern-protocol"),
            self.package("tern-server", "server", "bin", "tern-protocol"),
        ]
        self.write(
            "metadata.json",
            json.dumps(
                {
                    "workspace_root": str(self.folder),
                    "target_directory": str(self.folder / "target"),
                    "packages": packages,
                }
            ),
        )
        cargo = self.write("fake-cargo", CARGO)
        cargo.chmod(0o755)
        rustc = self.write("fake-rustc", "#!/bin/sh\necho rustc 1.99.0\n")
        rustc.chmod(0o755)
        self.environment = {
            **{name: value for name, value in os.environ.items() if name != "NO_NEXTEST"},
            "CARGO": str(cargo),
            "RUSTC": str(rustc),
            "STAND_IN": str(self.folder),
            "GH_TOKEN": "secret",
            "TERN_CARGO_SLOTS_DIR": str(self.folder / "slots"),
        }
        self.patch(mock.patch.dict(os.environ, self.environment, clear=True))

    def patch(self, patcher):
        patcher.start()
        self.addCleanup(patcher.stop)

    def write(self, path, text):
        path = self.folder / path
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)
        return path

    def package(self, name, folder, kind, *uses):
        root = self.write(f"crates/{folder}/src/{'lib' if kind == 'lib' else 'main'}.rs", "//! x\n")
        self.sources[name] = root
        return {
            "name": name,
            "manifest_path": str(self.folder / "crates" / folder / "Cargo.toml"),
            "dependencies": [{"name": use, "kind": None, "path": "/x"} for use in uses],
            "targets": [{"kind": [kind], "src_path": str(root)}],
        }

    def lines(self, name):
        path = self.folder / name
        return path.read_text().splitlines() if path.exists() else []

    def main(self, *arguments):
        """Runs the script, and returns its exit code or message and what it printed."""
        out = io.StringIO()
        with mock.patch.object(sys, "argv", ["measure-loop.py", *arguments]):
            with contextlib.redirect_stdout(out), open(os.devnull, "w") as quiet:
                with contextlib.redirect_stderr(quiet):
                    before = signal.getsignal(signal.SIGTERM)
                    try:
                        code = measure_loop.main()
                    except SystemExit as stop:
                        code = stop.code
                    finally:
                        signal.signal(signal.SIGTERM, before)
        return code, out.getvalue()

    def kept(self, name):
        (path,) = (self.folder / "target" / "measure-loop").glob(f"*/{name}")
        return path.read_text()


class TheEditedFile(Workspace):
    def leaf(self, root):
        return Path(measure_loop.leaf_module(str(root))).relative_to(self.folder).as_posix()

    def test_the_largest_file_without_modules_of_its_own_is_edited(self):
        root = self.write("src/lib.rs", "pub mod small;\nmod parent;\n" + "// long\n" * 50)
        self.write("src/small.rs", "// x\n")
        self.write("src/parent.rs", "pub(crate) mod child;\n" + "// long\n" * 50)
        self.write("src/parent/child.rs", "// x\n" * 9)
        self.assertEqual(self.leaf(root), "src/parent/child.rs")

    def test_files_this_build_may_not_compile_are_left_out(self):
        root = self.write(
            "src/lib.rs",
            "mod plain;\n#[cfg(test)]\nmod tests;\n#[cfg(windows)]\n/// Docs.\nmod windows;\n"
            '#[path = "other.rs"]\nmod moved;\nmod inner;\n// mod missing;\n',
        )
        self.write("src/plain.rs", "// x\n")
        self.write("src/inner.rs", "#![cfg(windows)]\n" * 9)
        for name in ("tests", "windows", "other", "unused"):
            self.write(f"src/{name}.rs", "// long\n" * 50)
        self.assertEqual(self.leaf(root), "src/plain.rs")

    def test_a_crate_without_such_a_file_has_its_root_edited(self):
        root = self.write("src/lib.rs", "#[cfg(test)]\nmod tests;\n")
        self.assertEqual(self.leaf(root), "src/lib.rs")

    def test_a_library_comes_before_the_binary_beside_it(self):
        targets = [
            {"kind": ["bin"], "src_path": "main.rs"},
            {"kind": ["lib"], "src_path": "lib.rs"},
            {"kind": ["test"], "src_path": "t.rs"},
        ]
        found = measure_loop.roots({"packages": [{"name": "both", "targets": targets}]})
        self.assertEqual(found, {"both": "lib.rs"})


class TheEdit(Workspace):
    def test_it_is_taken_back_when_the_run_fails(self):
        path = self.write("lib.rs", "// no newline at the end")
        with self.assertRaises(KeyboardInterrupt), measure_loop.edited(str(path)):
            self.assertIn(measure_loop.MARK, path.read_text())
            raise KeyboardInterrupt
        self.assertEqual(path.read_text(), "// no newline at the end")

    def test_the_file_is_newer_after_it_so_cargo_builds_again(self):
        path = self.write("lib.rs", "")
        os.utime(path, (1, 1))
        with measure_loop.edited(str(path)):
            pass
        self.assertGreater(path.stat().st_mtime, 1)

    def test_what_someone_wrote_meanwhile_stays(self):
        path = self.write("lib.rs", "")
        with self.assertRaisesRegex(measure_loop.Problem, "changed during the run"):
            with measure_loop.edited(str(path)):
                path.write_text("// theirs\n")
        self.assertEqual(path.read_text(), "// theirs\n")

    def test_an_edit_a_killed_run_left_is_not_taken_for_the_source(self):
        path = self.write("lib.rs", measure_loop.EDIT)
        with self.assertRaisesRegex(measure_loop.Problem, "Remove it first"):
            with measure_loop.edited(str(path)):
                self.fail("ran on the old edit")
        self.assertEqual(path.read_text(), measure_loop.EDIT)


class TheRun(Workspace):
    def loop(self, name):
        warm = [f"clean {command.format(name)}" for command in (CLIPPY, BUILD_TESTS)]
        return warm + [f"edited {command.format(name)}" for command in (CLIPPY, TEST)]

    def test_each_crate_is_built_then_timed_after_the_edit_and_its_users_come_first(self):
        code, out = self.main()
        self.assertEqual(code, 0)
        builds = []
        for app in ("tern", "tern-server"):
            builds += [f"{state} build -p {app} --locked" for state in ("clean", "edited")]
        self.assertEqual(
            self.lines("calls"),
            [
                *self.loop("tern"),
                *self.loop("tern-server"),
                *self.loop("tern-protocol"),
                *builds,
                "clean build --timings -p tern -p tern-server --locked",
            ],
        )
        for name, path in self.sources.items():
            self.assertEqual(path.read_text(), "//! x\n")
            self.assertIn(f"| {name} | `", out)
        self.assertEqual(self.kept("table.md"), out)
        self.assertEqual(self.kept("timings.html"), "report\n")
        self.assertEqual(len(json.loads(self.kept("results.json"))["builds"]), 3)
        self.assertEqual(os.listdir(self.folder / "target"), ["measure-loop"])

    def test_named_crates_run_alone(self):
        self.assertEqual(self.main("tern")[0], 0)
        self.assertEqual(self.lines("calls"), self.loop("tern"))

    def test_the_commands_reach_no_account_of_the_person(self):
        self.main("tern")
        for line in self.lines("reached"):
            home, keychain, token = line.rsplit(" ", 2)
            self.assertNotEqual(home, os.environ["HOME"])
            self.assertFalse(os.path.exists(home))
            self.assertEqual((keychain, token), ("off", "none"))

    def test_a_failure_shows_in_the_table_and_the_other_crates_go_on(self):
        self.write("fail", "edited*nextest*-p?tern?--locked*")
        code, out = self.main()
        self.assertEqual(code, 1)
        self.assertRegex(out, r"\| tern \| .* \| [\d.]+ \| [\d.]+ \(failed\) \|")
        self.assertRegex(out, r"\| tern-protocol \| .* \| [\d.]+ \| [\d.]+ \|")

    def test_a_crate_that_does_not_build_before_the_edit_is_not_timed(self):
        self.write("fail", "clean*clippy*")
        code, out = self.main("tern")
        self.assertEqual(code, 1)
        self.assertIn("| failed | failed |", out)
        self.assertEqual(self.lines("calls"), ["clean " + CLIPPY.format("tern")])

    def test_the_wait_for_a_slot_is_not_counted(self):
        @contextlib.contextmanager
        def slow(*_):
            time.sleep(0.5)
            yield {}

        with mock.patch.object(measure_loop.cargo_slot, "held", slow):
            with open(os.devnull, "w") as quiet, contextlib.redirect_stderr(quiet):
                result = measure_loop.run(["/usr/bin/true"], {})
        self.assertLess(result["seconds"], 0.5)

    def test_it_says_what_is_missing_before_it_builds(self):
        self.assertIn("tern-nope", self.main("tern-nope")[0])
        with mock.patch.dict(os.environ, NO_NEXTEST="1"):
            self.assertIn("cargo install cargo-nextest", self.main()[0])
        self.assertEqual(self.lines("calls"), [])

    def test_a_stopped_run_takes_the_edit_back(self):
        self.write("stall", "")
        child = subprocess.Popen(
            [sys.executable, "-B", str(SCRIPT), "tern"],
            env=self.environment,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        self.addCleanup(child.kill)
        deadline = time.monotonic() + 30
        while not (self.folder / "stalled").exists():
            self.assertLess(time.monotonic(), deadline, "it never got to the edit")
            time.sleep(0.02)
        child.terminate()
        self.assertEqual(child.wait(timeout=30), 143)
        self.assertEqual(self.sources["tern"].read_text(), "//! x\n")


if __name__ == "__main__":
    unittest.main()
