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

# protocol <- core <- app, state <- app, and leaf alone.
CRATES = {
    "tern-protocol": {"folder": "crates/protocol", "lib": True, "uses": [], "tests_use": []},
    "tern-core": {"folder": "crates/core", "lib": True, "uses": ["tern-protocol"], "tests_use": []},
    "tern-state": {"folder": "crates/state", "lib": True, "uses": [], "tests_use": []},
    "tern": {
        "folder": "crates/app",
        "lib": False,
        "uses": ["tern-core", "tern-state"],
        "tests_use": [],
    },
    "tern-leaf": {"folder": "crates/leaf", "lib": True, "uses": [], "tests_use": []},
}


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
            windows=False,
        )
        self.assertEqual(
            env,
            {
                "HOME": "/scratch",
                "PATH": "/bin",
                "CARGO_HOME": os.path.join("/home/me", ".cargo"),
                "CARGO_TARGET_DIR": "/target",
                "RUSTUP_HOME": os.path.join("/home/me", ".rustup"),
                "TERN_KEYCHAIN": "off",
                "TERN_NODE": "/node",
            },
        )

    def test_on_windows_the_whole_profile_is_a_scratch_one(self):
        # With HOME alone, the tests still found the person's own accounts in USERPROFILE.
        person = "C:\\Users\\Jo"
        temporary = f"{person}\\AppData\\Local\\Temp"
        with tempfile.TemporaryDirectory() as home:
            env = verify.test_environment(
                home,
                {
                    # Git Bash sets one, which cargo and rustup do not read.
                    "HOME": "D:\\msys\\Jo",
                    "HOMEDRIVE": "C:",
                    "HOMEPATH": "\\Users\\Jo",
                    "USERPROFILE": person,
                    "APPDATA": f"{person}\\AppData\\Roaming",
                    "LOCALAPPDATA": f"{person}\\AppData\\Local",
                    "TEMP": temporary,
                    "TMP": temporary,
                    "SYSTEMROOT": "C:\\Windows",
                },
                windows=True,
            )
            self.assertEqual(
                env,
                {
                    "HOME": home,
                    "USERPROFILE": home,
                    "APPDATA": os.path.join(home, "AppData", "Roaming"),
                    "LOCALAPPDATA": os.path.join(home, "AppData", "Local"),
                    "CARGO_HOME": os.path.join(person, ".cargo"),
                    "RUSTUP_HOME": os.path.join(person, ".rustup"),
                    "TEMP": temporary,
                    "TMP": temporary,
                    "SYSTEMROOT": "C:\\Windows",
                    "TERN_KEYCHAIN": "off",
                },
            )
            for name in ("APPDATA", "LOCALAPPDATA"):
                self.assertTrue(os.path.isdir(env[name]))

    def test_cargo_stays_where_its_own_variables_say(self):
        with tempfile.TemporaryDirectory() as home:
            for windows in (False, True):
                own = {"CARGO_HOME": "/cargo", "RUSTUP_HOME": "/rustup"}
                person = {"HOME": "/home/me", "USERPROFILE": "/home/me"}
                env = verify.test_environment(home, {**own, **person}, windows=windows)
                self.assertEqual({name: env[name] for name in own}, own)


class RustfmtNotes(unittest.TestCase):
    def notes(self, printed):
        notes = []
        with mock.patch.object(verify, "run", return_value=(True, printed)), mock.patch.object(
            verify, "build", return_value=True
        ):
            self.assertTrue(verify.lint(["crates/leaf/src/a.rs"], ["tern-leaf"], notes))
        return notes

    def test_a_file_rustfmt_changed_is_named_from_the_repository(self):
        path = os.path.join("crates", "leaf", "src", "a.rs")
        whole = os.path.join(verify.ROOT, path)
        # On Windows rustfmt prints `\\?\C:\...`, which stopped the run before clippy.
        for printed in (whole, "\\\\?\\" + whole):
            self.assertEqual(self.notes(printed + "\n"), [f"rustfmt changed {path}; commit it"])

    def test_a_file_on_another_drive_keeps_its_whole_path(self):
        with mock.patch.object(verify.os.path, "relpath", side_effect=ValueError):
            self.assertEqual(self.notes("/share/a.rs"), ["rustfmt changed /share/a.rs; commit it"])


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
            mock.patch.object(verify, "read_workspace", lambda: CRATES),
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
        self.env = env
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

    def test_a_server_in_a_test_looks_for_no_program_of_the_person_who_runs_it(self):
        self.write("crates/protocol/src/a.rs", "pub fn a() -> u8 {\n    2\n}\n")
        verify.verify("main")
        self.assertEqual(self.env["TERN_INSTALLED_PATH"], "off")

    def test_a_public_change_checks_the_crates_that_use_it(self):
        self.write("crates/protocol/src/a.rs", "pub fn a() -> u16 {\n    1\n}\n")
        self.commit()
        report = verify.verify("main")
        self.assertEqual(report["users"], ["tern", "tern-core"])
        self.assertEqual(self.results(report), ["passed"] * 3)
        self.assertEqual(
            self.commands[-1][1:], ["check", "-p", "tern", "-p", "tern-core", "--locked"]
        )

    def test_a_change_to_the_app_lints_it_with_the_state_as_its_module_too(self):
        self.write("crates/app/src/a.rs", "")
        self.assertEqual(verify.verify("main")["crates"], ["tern"])
        _, first, second, tests = self.commands
        self.assertEqual(first[1:4], ["clippy", "-p", "tern"])
        self.assertNotIn("--no-default-features", first)
        self.assertEqual(second[1:5], ["clippy", "-p", "tern", "--no-default-features"])
        self.assertEqual(tests[1:5], ["nextest", "run", "-p", "tern"])

    def test_a_change_to_the_state_is_one_to_the_app(self):
        self.write("crates/state/src/a.rs", "pub fn b() {}\n")
        report = verify.verify("main")
        self.assertEqual(report["crates"], ["tern", "tern-state"])
        self.assertEqual(
            self.commands[2][1:7],
            ["clippy", "-p", "tern", "-p", "tern-state", "--no-default-features"],
        )
        self.assertEqual(self.results(report), ["passed", "passed", "skipped"])

    def test_a_second_check_that_fails_stops_the_tests(self):
        self.write("crates/app/src/a.rs", "")
        self.failing = "--no-default-features"
        self.assertEqual(self.results(verify.verify("main")), ["failed", "skipped", "skipped"])

    def test_committed_staged_unstaged_untracked_and_deleted_files_all_count(self):
        self.write("crates/protocol/src/a.rs", "")
        self.write("crates/state/src/a.rs", "")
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
                {
                    "what": "bridge/src/main.ts",
                    "jobs": [
                        "common-web-module",
                        "common-bridge",
                        "linux-server",
                        "macos",
                        "windows-server-test",
                    ],
                },
                {"what": "docs/ci.md", "jobs": []},
            ],
        )

    def test_a_file_under_crates_that_no_crate_holds_fails_the_run(self):
        self.write("crates/new/src/lib.rs", "")
        self.write("crates/notes.txt", "")
        self.write("crates/README.md", "")
        self.write("crates/leaf/src/a.rs", "")
        report = verify.verify("main")
        self.assertFalse(report["passed"])
        self.assertEqual(report["unowned"], ["crates/new/src/lib.rs", "crates/notes.txt"])
        # What does belong to a crate is checked all the same.
        self.assertEqual(self.results(report), ["passed", "passed", "skipped"])
        output = io.StringIO()
        with contextlib.redirect_stdout(output):
            verify.print_report(report)
        self.assertIn("failed: nothing checked crates/new/src/lib.rs", output.getvalue())

    def test_removing_a_crate_passes_and_names_its_files(self):
        for path in ("crates/old/Cargo.toml", "crates/notes.txt"):
            self.write(path, "")
        self.commit()
        self.git("branch", "-f", "main")
        for path in ("crates/old/Cargo.toml", "crates/notes.txt"):
            (self.root / path).unlink()
        report = verify.verify("main")
        self.assertTrue(report["passed"])
        self.assertEqual(report["unowned"], [])
        (note,) = report["notes"]
        self.assertIn("nothing ran for: crates/notes.txt, crates/old/Cargo.toml", note)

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
                verify.read_workspace()
                verify.read_workspace()
                self.assertEqual(run.call_count, 1)
                manifest.write_text("[package]\n")
                verify.read_workspace()
                self.assertEqual(run.call_count, 2)
                Path(folder, "target", "verify", "crates.json").write_text("{")
                verify.read_workspace()
                self.assertEqual(run.call_count, 3)

    def test_crates_an_older_version_kept_are_read_again(self):
        # Format 2 kept `crates\a` on Windows, which goes on hiding the crate.
        metadata = json.dumps({"workspace_root": "/w", "packages": []})
        asked = subprocess.CompletedProcess([], 0, stdout=metadata, stderr="")
        with tempfile.TemporaryDirectory() as folder, mock.patch.object(
            verify, "ROOT", folder
        ), mock.patch.dict(os.environ, {"CARGO_TARGET_DIR": folder}):
            with mock.patch.object(verify, "CRATES_FORMAT", "2"):
                old = {"key": verify.manifests_key(), "crates": {"a": {"folder": "crates\\a"}}}
            kept = Path(folder, "verify", "crates.json")
            kept.parent.mkdir()
            kept.write_text(json.dumps(old))
            with mock.patch.object(verify.subprocess, "run", return_value=asked):
                self.assertEqual(verify.read_workspace(), {})


if __name__ == "__main__":
    unittest.main()
