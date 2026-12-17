"""Tests for scripts/verify: which crates a change belongs to, when the crates
that use them are checked, and what the tests can reach.

usage: python3 -B -m unittest discover -s scripts -p 'test_*.py'
"""

import contextlib
import importlib.machinery
import importlib.util
import io
import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

SCRIPT = Path(__file__).with_name("verify")
loader = importlib.machinery.SourceFileLoader("verify", str(SCRIPT))
spec = importlib.util.spec_from_loader("verify", loader)
verify = importlib.util.module_from_spec(spec)
spec.loader.exec_module(verify)

# protocol <- core <- app, and leaf alone.
CRATES = {
    "tern-protocol": {"folder": "crates/protocol", "uses": []},
    "tern-core": {"folder": "crates/core", "uses": ["tern-protocol"]},
    "tern": {"folder": "crates/app", "uses": ["tern-core"]},
    "tern-leaf": {"folder": "crates/leaf", "uses": []},
}


class Crates(unittest.TestCase):
    def test_only_normal_dependencies_in_the_workspace_count(self):
        def dependency(name, kind=None, path="/w/crates/x"):
            return {"name": name, "kind": kind, "path": path}

        def package(name, folder, dependencies=()):
            manifest = f"/w/crates/{folder}/Cargo.toml"
            return {"name": name, "manifest_path": manifest, "dependencies": list(dependencies)}

        uses = [
            dependency("tern-protocol"),
            dependency("tern-fakes", "dev"),
            dependency("tern-codegen", "build"),
            dependency("serde", path=None),
        ]
        crates = verify.read_crates(
            {
                "workspace_root": "/w",
                "packages": [
                    package("tern", "app", uses),
                    package("tern-protocol", "protocol"),
                    package("tern-fakes", "fakes"),
                    package("tern-codegen", "codegen"),
                ],
            }
        )
        self.assertEqual(crates["tern"], {"folder": "crates/app", "uses": ["tern-protocol"]})

    def test_a_file_belongs_to_the_crate_whose_folder_holds_it(self):
        crates = {**CRATES, "tern-server": {"folder": "crates/server", "uses": []}}
        self.assertEqual(verify.owner("crates/server/src/lib.rs", crates), "tern-server")
        self.assertIsNone(verify.owner("crates/server-vcs/src/lib.rs", crates))
        self.assertIsNone(verify.owner("scripts/verify", crates))

    def test_users_include_those_through_another_crate(self):
        self.assertEqual(verify.users_of(["tern-protocol"], CRATES), ["tern", "tern-core"])
        self.assertEqual(verify.users_of(["tern-leaf"], CRATES), [])


class PublicSurface(unittest.TestCase):
    def assertSame(self, old, new):
        self.assertEqual(verify.public_surface(old), verify.public_surface(new))

    def assertDiffers(self, old, new):
        self.assertNotEqual(verify.public_surface(old), verify.public_surface(new))

    def test_a_function_body_is_not_public(self):
        self.assertSame("pub fn a() -> u8 { 1 }", "pub fn a() -> u8 { if x { 2 } else { 3 } }")
        self.assertSame(
            "impl A { pub const fn a(&self) { 1 } }", "impl A { pub const fn a(&self) { 2 } }"
        )

    def test_private_and_crate_items_are_not_public(self):
        self.assertSame("", "fn a() {} struct B { c: u8 } pub(crate) fn d() {} const E: u8 = 1;")
        self.assertSame("", "#[cfg(test)] mod tests { pub fn a() {} }")
        self.assertSame("", "use a::{b, c}; // pub fn d() {}\n /* pub struct E; */")

    def test_any_line_of_a_signature_is_public(self):
        self.assertDiffers("pub fn a(\n    b: u8,\n) {}", "pub fn a(\n    b: u16,\n) {}")

    def test_the_parts_of_public_types_are_public(self):
        self.assertDiffers("pub enum A { B }", "pub enum A { B, C }")
        self.assertDiffers("pub trait A { fn b(); }", "pub trait A { fn b(); fn c(); }")
        self.assertDiffers("#[derive(Clone)] pub struct A;", "pub struct A;")
        self.assertDiffers("pub const A: B = B { c: 1 };", "pub const A: B = B { c: 2 };")

    def test_impls_are_public_as_far_as_others_see_them(self):
        self.assertDiffers("impl Clone for A {}", "")
        self.assertDiffers("impl B for A { type C = u8; }", "impl B for A { type C = u16; }")
        self.assertDiffers("impl A { pub fn b() {} }", "impl A { fn b() {} }")
        self.assertSame(
            "impl B for A { fn c() { 1 } } impl A { fn d() {} }",
            "impl B for A { fn c() { 2 } } impl A { fn e() {} }",
        )

    def test_public_items_in_private_modules_and_macros_count(self):
        self.assertDiffers("mod a { pub fn b() {} }", "mod a { pub fn c() {} }")
        self.assertDiffers("actions!(tern, [Open]);", "actions!(tern, [Open, Close]);")
        self.assertDiffers("macro_rules! a { () => { pub struct A; } }", "")
        self.assertSame("macro_rules! a { () => { 1 } }", "macro_rules! a { () => { 2 } }")

    def test_text_that_looks_like_code_does_not_end_an_item(self):
        source = """
            fn a<'a>(b: &'a str) { let c = ['{', '\\'', '"']; let d = r#"}" {"#; let e = "\\"}"; }
            pub fn f() {}
        """
        self.assertEqual(list(verify.public_surface(source)), ["pub fn f()"])

    def test_source_that_does_not_parse_still_ends(self):
        for source in ("pub fn a( {", "} pub struct A", "#[", "impl {", "'"):
            verify.public_surface(source)


class TouchesPublic(unittest.TestCase):
    def touches(self, path, old="", new="pub fn a() {}"):
        return verify.touches_public(path, "crates/leaf", lambda: old, lambda: new)

    def test_lib_and_the_manifest_always_reach_other_crates(self):
        self.assertTrue(self.touches("crates/leaf/src/lib.rs", "", ""))
        self.assertTrue(self.touches("crates/leaf/Cargo.toml", "", ""))

    def test_only_source_files_hold_public_items(self):
        self.assertTrue(self.touches("crates/leaf/src/a.rs"))
        self.assertFalse(self.touches("crates/leaf/src/a.rs", "pub fn a() {}"))
        self.assertFalse(self.touches("crates/leaf/tests/a.rs"))
        self.assertFalse(self.touches("crates/leaf/src/a.json"))


class TestEnvironment(unittest.TestCase):
    def test_the_tests_reach_no_account_and_cargo_stays_where_it_is(self):
        env = verify.test_environment(
            "/scratch",
            {
                "HOME": "/home/me",
                "PATH": "/bin",
                "CARGO_TARGET_DIR": "/target",
                "CLAUDE_CONFIG_DIR": "/home/me/.claude",
                "CODEX_HOME": "/home/me/.codex",
                "GH_TOKEN": "token",
                "GIT_DIR": "/repo/.git",
                "SSH_AUTH_SOCK": "/agent",
                "TERN_KEYCHAIN": "on",
                "TERN_NODE": "/node",
                "TERN_TOKEN": "token",
                "XDG_CONFIG_HOME": "/home/me/.config",
            },
        )
        self.assertEqual(
            env,
            {
                "HOME": "/scratch",
                "PATH": "/bin",
                "CARGO_HOME": "/home/me/.cargo",
                "CARGO_TARGET_DIR": "/target",
                "RUSTUP_HOME": "/home/me/.rustup",
                "TERN_KEYCHAIN": "off",
                "TERN_NODE": "/node",
            },
        )


class Verify(unittest.TestCase):
    """Whole runs on a scratch repository, with the commands recorded, not run."""

    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        self.commands = []
        self.failing = None
        self.nextest = True
        # Run from a rebase's --exec, GIT_DIR would point this git at the real repository.
        env = {name: value for name, value in os.environ.items() if not name.startswith("GIT_")}
        env.update(GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_NOSYSTEM="1")
        for person in ("AUTHOR", "COMMITTER"):
            env[f"GIT_{person}_NAME"] = "ci"
            env[f"GIT_{person}_EMAIL"] = "ci@example.invalid"
        for patch in (
            mock.patch.dict(os.environ, env, clear=True),
            mock.patch.object(verify, "ROOT", folder.name),
            mock.patch.object(verify, "run", self.run_command),
            mock.patch.object(verify, "has_nextest", lambda: self.nextest),
            mock.patch.object(verify, "workspace_crates", lambda: CRATES),
            mock.patch.object(verify.cargo_path, "ensure"),
            # A run of these tests must not wait for the machine's own slots.
            mock.patch.object(
                verify.cargo_slot, "held", lambda *_args: contextlib.nullcontext({})
            ),
        ):
            patch.start()
            self.addCleanup(patch.stop)
        self.git("init", "-q", "-b", "main")
        for crate in CRATES.values():
            self.write(f"{crate['folder']}/src/lib.rs", "mod a;\n")
            self.write(f"{crate['folder']}/src/a.rs", "pub fn a() -> u8 {\n    1\n}\n")
        self.commit()
        self.git("checkout", "-q", "-b", "feat/x")

    def git(self, *args):
        subprocess.run(["git", *args], cwd=self.root, check=True, capture_output=True)

    def write(self, path, text):
        file = self.root / path
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_text(text)

    def commit(self):
        self.git("add", "-A")
        self.git("commit", "-q", "-m", "change")

    def run_command(self, command, env=None, capture=False):
        self.commands.append(command)
        return self.failing not in command, ""

    def results(self, report):
        return [stage["result"] for stage in report["stages"]]

    def test_a_change_in_a_body_runs_its_own_crate_only(self):
        self.write("crates/protocol/src/a.rs", "pub fn a() -> u8 {\n    2\n}\n")
        report = verify.verify("main")
        self.assertEqual(report["crates"], ["tern-protocol"])
        self.assertEqual(self.results(report), ["passed", "passed", "skipped"])
        rustfmt, clippy, tests = self.commands
        self.assertEqual(rustfmt[-1], "crates/protocol/src/a.rs")
        self.assertEqual(clippy[1:4], ["clippy", "-p", "tern-protocol"])
        self.assertEqual(tests[1:5], ["nextest", "run", "-p", "tern-protocol"])

    def test_a_public_change_checks_the_crates_that_use_it(self):
        self.write("crates/protocol/src/a.rs", "pub fn a() -> u16 {\n    1\n}\n")
        self.commit()
        report = verify.verify("main")
        self.assertEqual(report["users"], ["tern", "tern-core"])
        self.assertEqual(self.results(report), ["passed"] * 3)
        self.assertEqual(
            self.commands[-1][1:], ["check", "-p", "tern", "-p", "tern-core", "--locked"]
        )

    def test_committed_staged_unstaged_untracked_and_deleted_files_all_count(self):
        self.write("crates/protocol/src/a.rs", "")
        self.commit()
        self.write("crates/core/src/a.rs", "")
        self.git("add", "-A")
        self.write("crates/app/src/a b.rs", "")
        (self.root / "crates/leaf/src/a.rs").unlink()
        report = verify.verify("main")
        self.assertEqual(report["crates"], sorted(CRATES))
        self.assertNotIn("crates/leaf/src/a.rs", self.commands[0])
        self.assertIn("crates/app/src/a b.rs", self.commands[0])

    def test_changes_on_main_after_the_branch_left_do_not_count(self):
        self.git("checkout", "-q", "main")
        self.write("crates/core/src/a.rs", "")
        self.commit()
        self.git("checkout", "-q", "feat/x")
        self.assertEqual(verify.verify("main")["crates"], [])

    def test_a_failed_stage_stops_the_next_ones(self):
        self.write("crates/protocol/src/lib.rs", "")
        self.failing = "clippy"
        report = verify.verify("main")
        self.assertFalse(report["passed"])
        self.assertEqual(self.results(report), ["failed", "skipped", "skipped"])
        self.assertEqual(report["stages"][1]["reason"], "stage 0 failed")

    def test_files_outside_the_crates_name_their_ci_jobs_and_run_nothing(self):
        self.write("bridge/src/main.ts", "")
        self.write("docs/ci.md", "")
        report = verify.verify("main")
        self.assertEqual(self.commands, [])
        self.assertTrue(report["passed"])
        self.assertEqual(
            report["skipped"],
            [
                {"what": "bridge/src/main.ts", "jobs": ["server", "bridge"]},
                {"what": "docs/ci.md", "jobs": []},
            ],
        )

    def test_without_nextest_cargo_test_runs_and_the_report_says_so(self):
        self.nextest = False
        self.write("crates/leaf/src/a.rs", "")
        report = verify.verify("main")
        self.assertEqual(self.commands[2][1:4], ["test", "-p", "tern-leaf"])
        self.assertIn("cargo-nextest is not installed", report["notes"][0])
        self.assertNotIn("doc tests", [item["what"] for item in report["skipped"]])

    def test_a_base_that_is_missing_says_what_to_do(self):
        with self.assertRaisesRegex(verify.Problem, "git fetch origin main"):
            verify.verify("origin/main")

    def test_json_prints_the_same_report_and_nothing_else(self):
        self.write("crates/leaf/src/a.rs", "")
        self.failing = "nextest"
        output = io.StringIO()
        with mock.patch.object(sys, "argv", ["verify", "--base", "main", "--json"]):
            with contextlib.redirect_stdout(output), self.assertRaises(SystemExit) as stopped:
                verify.main()
        self.assertEqual(stopped.exception.code, 1)
        report = json.loads(output.getvalue())
        self.assertEqual(self.results(report), ["passed", "failed", "skipped"])


class Build(unittest.TestCase):
    def test_a_build_runs_in_a_slot_with_the_environment_it_was_given(self):
        with tempfile.TemporaryDirectory() as folder:
            slots = {"TERN_CARGO_SLOTS": "1", "TERN_CARGO_SLOTS_DIR": folder}
            seen = []

            def run(command, env=None):
                holder = json.loads(Path(folder, "slot-1").read_text())
                seen.append((env["HOME"], env["CARGO_BUILD_JOBS"], holder["command"]))
                return True, ""

            with mock.patch.dict(os.environ, {**slots, "CARGO_BUILD_JOBS": ""}):
                os.environ.pop(verify.cargo_slot.HOLDING, None)
                with mock.patch.object(verify, "run", run), mock.patch.object(
                    verify.cargo_slot, "performance_cores", return_value=10
                ):
                    self.assertTrue(verify.build(["build", "it"], env={"HOME": "/scratch"}))
            self.assertEqual(seen, [("/scratch", "6", "build it")])
            self.assertEqual(Path(folder, "slot-1").read_text(), "")


class Cache(unittest.TestCase):
    def test_the_crates_are_kept_until_a_manifest_changes(self):
        metadata = json.dumps({"workspace_root": "/w", "packages": []})
        asked = subprocess.CompletedProcess([], 0, stdout=metadata, stderr="")
        with tempfile.TemporaryDirectory() as folder:
            manifest = Path(folder, "crates", "a", "Cargo.toml")
            manifest.parent.mkdir(parents=True)
            manifest.write_text("[package]")
            target = {"CARGO_TARGET_DIR": str(Path(folder, "target"))}
            with mock.patch.object(verify, "ROOT", folder), mock.patch.dict(
                os.environ, target
            ), mock.patch.object(verify.subprocess, "run", return_value=asked) as run:
                verify.workspace_crates()
                verify.workspace_crates()
                self.assertEqual(run.call_count, 1)
                manifest.write_text("[package]\n")
                verify.workspace_crates()
                self.assertEqual(run.call_count, 2)
                Path(folder, "target", "verify", "crates.json").write_text("{")
                verify.workspace_crates()
                self.assertEqual(run.call_count, 3)


if __name__ == "__main__":
    unittest.main()
