"""Tests for scripts/seed-target.py: when the seed is stale, what a rebuild
leaves, and what a clone does without a seed it can use. The checkout, the seed
and cargo are stand-ins in a scratch folder. Where folders cannot be cloned, as
on CI's Linux, a plain copy stands in for the clone.

usage: python3 -B -m unittest discover -s scripts -p 'test_*.py'
"""

import contextlib
import fcntl
import importlib.util
import io
import os
import shutil
import sys
import tempfile
import time
import unittest
from pathlib import Path
from unittest import mock

SCRIPT = Path(__file__).with_name("seed-target.py")
spec = importlib.util.spec_from_file_location("seed_target", SCRIPT)
seed_target = importlib.util.module_from_spec(spec)
spec.loader.exec_module(seed_target)

MANIFEST = """[workspace]
members = []

[profile.dev]
debug = "line-tables-only"

[profile.dev.package."*"]
debug = false

[patch.crates-io]
"""
# Leaves an object named after Cargo.lock, as cargo does for each version of a
# dependency, and fails or changes the checkout when a test asks for it.
CARGO = """#!/bin/sh
[ "$1" = nextest ] && exit 1
[ "$1" = metadata ] && echo '{"packages": [{"name": "tern-git"}]}' && exit
echo "$*" >> "$CALLS"
[ -e fail ] && exit 101
[ -e stall ] && { sleep 60 & echo $! > "$CALLS.child"; wait; }
[ -e touch ] && echo changed >> Cargo.lock
mkdir -p "$CARGO_TARGET_DIR/debug/deps"
touch "$CARGO_TARGET_DIR/debug/deps/$(head -n 1 Cargo.lock).o"
"""
RUSTC = """#!/bin/sh
cat version
"""


def copy_tree(source, destination):
    shutil.copytree(source, destination, dirs_exist_ok=True)


class SeedTarget(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name).resolve()
        self.checkout = self.folder / "checkout"
        self.checkout.mkdir()
        self.write("Cargo.lock", "one\n")
        self.write("Cargo.toml", MANIFEST)
        self.write("rust-toolchain.toml", '[toolchain]\nchannel = "1.99"\n')
        self.write("version", "rustc 1.99.0\n")
        for name, text in (("fake-cargo", CARGO), ("fake-rustc", RUSTC)):
            path = self.folder / name
            path.write_text(text)
            path.chmod(0o755)
        self.seeds = self.folder / "seeds"
        self.target = self.folder / "target"
        self.calls = self.folder / "calls"
        self.patch(
            mock.patch.dict(
                os.environ,
                {
                    "PATH": os.environ["PATH"],
                    "HOME": str(self.folder),
                    "CARGO": str(self.folder / "fake-cargo"),
                    "RUSTC": str(self.folder / "fake-rustc"),
                    "CALLS": str(self.calls),
                    "TERN_SEED_DIR": str(self.seeds),
                    "TERN_CARGO_SLOTS_DIR": str(self.folder / "slots"),
                },
                clear=True,
            )
        )
        self.patch(mock.patch.object(seed_target, "ROOT", str(self.checkout)))
        self.patch(mock.patch.object(seed_target.signal, "signal"))
        if sys.platform != "darwin" or seed_target.why_no_clone(str(self.folder), str(self.folder)):
            self.patch(mock.patch.object(seed_target, "why_no_clone", return_value=None))
            self.patch(mock.patch.object(seed_target, "copy_tree", copy_tree))

    def patch(self, patcher):
        patcher.start()
        self.addCleanup(patcher.stop)

    def write(self, name, text):
        (self.checkout / name).write_text(text)

    def run_script(self, *arguments):
        """The exit code and what it said, as the command line gives them."""
        output = io.StringIO()
        with mock.patch.object(sys, "argv", [str(SCRIPT), *arguments]):
            with contextlib.redirect_stdout(output), contextlib.redirect_stderr(io.StringIO()):
                try:
                    code = seed_target.main()
                except SystemExit as exit:
                    return 1, str(exit)
        return code, output.getvalue()

    def build(self):
        code, output = self.run_script()
        self.assertEqual(code, 0, output)

    def objects(self, target):
        return sorted(path.name for path in Path(target).rglob("*.o"))

    def assert_stale(self, reason):
        code, output = self.run_script("--check")
        self.assertEqual(code, 1)
        self.assertIn(f"stale: {reason} changed", output)

    def test_a_lockfile_change_makes_the_seed_stale_and_a_rebuild_makes_it_current(self):
        self.assertIn("There is no seed", self.run_script("--check")[1])
        self.build()
        self.assertEqual(self.run_script("--check")[0], 0)
        self.write("Cargo.lock", "two\n")
        self.assert_stale("Cargo.lock")
        self.build()
        self.assertEqual(self.run_script("--check")[0], 0)

    def test_a_rebuild_leaves_no_objects_of_the_old_seed(self):
        self.build()
        self.write("Cargo.lock", "two\n")
        self.build()
        self.assertEqual(self.objects(self.seeds), ["two.o"])
        self.assertFalse((self.seeds / "seed.old").exists())
        self.assertFalse((self.seeds / "seed.next").exists())

    def test_the_toolchain_the_profiles_and_the_flags_make_it_stale(self):
        self.build()
        self.write("version", "rustc 1.99.1\n")
        self.assert_stale("the toolchain")
        self.write("version", "rustc 1.99.0\n")
        self.write("Cargo.toml", MANIFEST.replace("debug = false", "debug = true"))
        self.assert_stale("the profiles in Cargo.toml")
        self.write("Cargo.toml", MANIFEST)
        for name in ("RUSTFLAGS", "CARGO_PROFILE_DEV_DEBUG"):
            with mock.patch.dict(os.environ, {name: "1"}):
                self.assert_stale("the compiler flags in the environment")
        self.assertEqual(self.run_script("--check")[0], 0)

    def test_the_rest_of_the_manifest_leaves_it_current(self):
        self.build()
        self.write("Cargo.toml", MANIFEST.replace("members = []", 'members = ["a"]') + "a = 1\n")
        self.assertEqual(self.run_script("--check")[0], 0)

    def test_a_current_seed_is_built_again_only_with_force(self):
        self.build()
        built = self.calls.read_text()
        self.build()
        self.assertEqual(self.calls.read_text(), built)
        self.assertEqual(self.run_script("--force")[0], 0)
        self.assertEqual(self.calls.read_text(), built * 2)

    def test_the_seed_holds_what_each_crate_alone_needs(self):
        self.build()
        self.assertIn("clippy -p tern-git --all-targets --locked\n", self.calls.read_text())

    def test_a_failed_build_keeps_the_old_seed(self):
        self.build()
        self.write("Cargo.lock", "two\n")
        self.write("fail", "")
        code, output = self.run_script()
        self.assertEqual(code, 1)
        self.assertIn("failed, so the seed stays as it was", output)
        self.assertEqual(self.objects(self.seeds), ["one.o"])
        self.assert_stale("Cargo.lock")

    def test_a_build_that_stalls_is_stopped_with_what_it_started(self):
        self.build()
        self.write("Cargo.lock", "two\n")
        self.write("stall", "")
        with mock.patch.object(seed_target, "BUILD_SECONDS", 1):
            code, output = self.run_script()
        self.assertEqual(code, 1)
        self.assertIn("did not end within 1 seconds", output)
        self.assertEqual(self.objects(self.seeds), ["one.o"])
        child = int(Path(f"{self.calls}.child").read_text())
        end = time.monotonic() + 30
        with self.assertRaises(ProcessLookupError):
            while time.monotonic() < end:
                os.kill(child, 0)
                time.sleep(0.02)
        (self.checkout / "stall").unlink()
        self.build()

    def test_a_checkout_that_changes_during_the_build_makes_no_seed(self):
        self.write("touch", "")
        self.assertIn("The checkout changed during the build", self.run_script()[1])
        self.assertIn("There is no seed", self.run_script("--check")[1])

    def test_only_one_run_builds_at_a_time(self):
        self.seeds.mkdir()
        with open(self.seeds / "build.lock", "a") as file:
            fcntl.flock(file, fcntl.LOCK_EX)
            self.assertIn("Another run is building the seed", self.run_script()[1])
        self.assertFalse(self.calls.exists())

    def test_a_folder_it_did_not_build_is_never_deleted(self):
        (self.seeds / "seed").mkdir(parents=True)
        (self.seeds / "seed" / "mine").touch()
        self.assertIn("is not a seed this script built", self.run_script()[1])
        self.assertTrue((self.seeds / "seed" / "mine").exists())

    def test_a_clone_starts_the_target_folder_from_the_seed(self):
        self.build()
        with mock.patch.dict(os.environ, {"CARGO_TARGET_DIR": str(self.target)}):
            code, output = self.run_script("--clone")
        self.assertEqual((code, output), (0, f"Cloned the seed into {self.target}.\n"))
        self.assertEqual(self.objects(self.target), ["one.o"])
        self.assertEqual([path for path in self.folder.glob("target.*")], [])

    def test_a_clone_leaves_a_target_folder_in_use_alone(self):
        self.build()
        self.target.mkdir()
        (self.target / "mine").touch()
        code, output = self.run_script("--clone", str(self.target))
        self.assertEqual(code, 1)
        self.assertIn("already holds files", output)
        self.assertEqual(os.listdir(self.target), ["mine"])

    def test_a_clone_takes_a_seed_whose_lockfile_alone_is_old(self):
        self.build()
        self.write("Cargo.lock", "two\n")
        code, output = self.run_script("--clone", str(self.target))
        self.assertEqual(code, 0)
        self.assertIn("The seed is stale: Cargo.lock changed", output)
        self.assertEqual(self.objects(self.target), ["one.o"])

    def assert_empty_clone(self, reason):
        code, output = self.run_script("--clone", str(self.target))
        self.assertEqual(code, 0)
        self.assertIn("starts empty", output)
        self.assertIn(reason, output)
        self.assertEqual(os.listdir(self.target), [])

    def test_a_clone_starts_empty_and_says_why_when_no_seed_is_usable(self):
        self.assert_empty_clone("there is no seed")
        with mock.patch.dict(os.environ):
            del os.environ["TERN_SEED_DIR"]
            self.assert_empty_clone("TERN_SEED_DIR is not set")
        self.build()
        with mock.patch.object(seed_target, "why_no_clone", return_value="not on one volume"):
            self.assert_empty_clone("not on one volume")
        self.write("version", "rustc 2.0.0\n")
        self.assert_empty_clone("the toolchain changed")


if __name__ == "__main__":
    unittest.main()
