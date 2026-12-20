"""Tests for scripts/ci-changes.py: which commits an event compares, and that a
merge queue group runs the jobs every pull request in it needs.

usage: python3 -m unittest discover -s scripts -p 'test_*.py'
"""

import importlib.util
import os
import subprocess
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).with_name("ci-changes.py")
spec = importlib.util.spec_from_file_location("ci_changes", SCRIPT)
ci_changes = importlib.util.module_from_spec(spec)
spec.loader.exec_module(ci_changes)


class DiffRange(unittest.TestCase):
    def test_pull_request_compares_its_merge_commit_with_the_base(self):
        self.assertEqual(ci_changes.diff_range("pull_request", {}), ("HEAD^1", "HEAD"))

    def test_merge_group_compares_its_head_with_the_queue_base(self):
        event = {"merge_group": {"base_sha": "a" * 40, "head_sha": "b" * 40}}
        self.assertEqual(ci_changes.diff_range("merge_group", event), ("a" * 40, "b" * 40))

    def test_push_and_other_events_run_every_job(self):
        for event_name in ("push", "workflow_dispatch", ""):
            self.assertIsNone(ci_changes.diff_range(event_name, {}))


class MergeGroup(unittest.TestCase):
    """A group with two queued pull requests is two commits above the queue's
    base, so the jobs come from both, not from the head commit alone."""

    def setUp(self):
        self.repo = tempfile.TemporaryDirectory()
        self.addCleanup(self.repo.cleanup)
        self.env = {
            **os.environ,
            "GIT_AUTHOR_NAME": "ci",
            "GIT_AUTHOR_EMAIL": "ci@example.invalid",
            "GIT_COMMITTER_NAME": "ci",
            "GIT_COMMITTER_EMAIL": "ci@example.invalid",
            "GIT_CONFIG_GLOBAL": os.devnull,
            "GIT_CONFIG_NOSYSTEM": "1",
        }
        self.git("init", "-q", "-b", "main")

    def git(self, *args):
        return subprocess.run(
            ["git", *args],
            cwd=self.repo.name,
            env=self.env,
            check=True,
            text=True,
            capture_output=True,
        ).stdout.strip()

    def commit(self, path):
        file = Path(self.repo.name, path)
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_text(path)
        self.git("add", path)
        self.git("commit", "-q", "-m", path)
        return self.git("rev-parse", "HEAD")

    def test_jobs_cover_every_queued_pull_request(self):
        base = self.commit("README.md")
        self.commit("crates/server-vcs/src/lib.rs")
        head = self.commit("docs/ci.md")
        cwd = os.getcwd()
        os.chdir(self.repo.name)
        try:
            paths = ci_changes.changed_paths(base, head)
        finally:
            os.chdir(cwd)
        self.assertEqual(sorted(paths), ["crates/server-vcs/src/lib.rs", "docs/ci.md"])
        self.assertEqual(
            ci_changes.jobs_for_paths(paths),
            {"lint", "server", "macos", "windows", "bridge"},
        )


BUMP = """\
diff --git a/Cargo.lock b/Cargo.lock
index 6f7b0024..05bdb76a 100644
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -8253 +8253 @@ name = "tern"
-version = "1.20261219.0"
+version = "1.20261219.1"
@@ -8314 +8314 @@ name = "tern-backend"
-version = "1.20261219.0"
+version = "1.20261219.1"
diff --git a/Cargo.toml b/Cargo.toml
index 1111111..2222222 100644
--- a/Cargo.toml
+++ b/Cargo.toml
@@ -5 +5 @@ members = ["crates/*"]
-version = "1.20261219.0"
+version = "1.20261219.1"
"""
CARGO = ["Cargo.toml", "Cargo.lock"]


class VersionBump(unittest.TestCase):
    """Cut release's pull request needs no job, and nothing else passes for one."""

    def test_a_release_version_bump_needs_no_job(self):
        self.assertTrue(ci_changes.version_bump_only(CARGO, BUMP))

    def test_another_file_or_line_is_not_a_bump(self):
        self.assertFalse(ci_changes.version_bump_only([*CARGO, "crates/app/src/main.rs"], BUMP))
        self.assertFalse(ci_changes.version_bump_only(["Cargo.lock"], BUMP))
        dependency = BUMP + "@@ -40 +40 @@\n-serde = \"1.0.0\"\n+serde = \"1.0.1\"\n"
        self.assertFalse(ci_changes.version_bump_only(CARGO, dependency))
        # A third-party package's version line is not the release's.
        self.assertFalse(ci_changes.version_bump_only(CARGO, BUMP + "@@ -9 +9 @@\n-version = \"0.4.1\"\n+version = \"0.4.2\"\n"))

    def test_versions_must_move_together_and_change(self):
        mixed = BUMP.replace('+version = "1.20261219.1"', '+version = "1.20261219.2"', 1)
        self.assertFalse(ci_changes.version_bump_only(CARGO, mixed))
        same = BUMP.replace('+version = "1.20261219.1"', '+version = "1.20261219.0"')
        self.assertFalse(ci_changes.version_bump_only(CARGO, same))
        added = BUMP + '@@ -0,0 +9 @@\n+version = "1.20261219.1"\n'
        self.assertFalse(ci_changes.version_bump_only(CARGO, added))

    def test_a_changed_line_that_looks_like_a_header_still_counts(self):
        sneaky = BUMP + "@@ -12 +12 @@\n--- not a header\n+++ nor this\n"
        self.assertFalse(ci_changes.version_bump_only(CARGO, sneaky))


class Rules(unittest.TestCase):
    def test_the_cargo_helpers_run_their_tests_and_the_scripts_that_use_them(self):
        self.assertEqual(ci_changes.jobs_for("scripts/cargo-path.sh"), {"lint"})
        self.assertEqual(ci_changes.jobs_for("scripts/cargo_path.py"), {"lint"})

    def test_the_layer_check_and_its_lists_run_lint(self):
        for name in ("check-layers.py", "crate_size.py", "hubs.txt", "sizes-allowed.txt"):
            self.assertEqual(ci_changes.jobs_for(f"scripts/{name}"), {"lint"})

    def test_the_schema_check_runs_lint_and_so_do_the_crates_it_reads(self):
        for name in ("base_commit.py", "check-schema.py", "wire_compat.py", "wire_schema.py"):
            self.assertEqual(ci_changes.jobs_for(f"scripts/{name}"), {"lint"})
        for path in (
            "crates/protocol/src/rpc.rs",
            "crates/protocol/schema/protocol.txt",
            "crates/server-wire/src/envelope.rs",
        ):
            self.assertIn("lint", ci_changes.jobs_for(path))

    def test_the_scripts_tests_run_in_lint(self):
        self.assertEqual(ci_changes.jobs_for("scripts/test_ci_changes.py"), {"lint"})

    def test_the_claude_adapter_runs_its_checks_and_the_server_tests_that_need_it(self):
        self.assertEqual(ci_changes.jobs_for("bridge/src/claude/main.ts"), {"bridge", "server"})
        self.assertEqual(ci_changes.jobs_for("scripts/bundle-bridge.sh"), {"bridge"})

    def test_the_local_check_and_its_hook_run_their_tests(self):
        self.assertEqual(ci_changes.jobs_for("scripts/verify"), {"lint"})
        self.assertEqual(ci_changes.jobs_for("scripts/cargo-slot"), {"lint"})
        self.assertEqual(ci_changes.jobs_for("scripts/cargo_slot.py"), {"lint"})
        self.assertEqual(ci_changes.jobs_for("scripts/claude-cargo-guard.py"), {"lint"})
        self.assertEqual(ci_changes.jobs_for("scripts/seed-target.py"), {"lint"})
        self.assertEqual(ci_changes.jobs_for("scripts/measure-loop.py"), {"lint"})
        self.assertEqual(ci_changes.jobs_for(".claude/settings.json"), {"lint"})

    def test_every_crate_builds_and_tests_on_windows(self):
        for path in (
            "crates/app/src/main.rs",
            "crates/connections/src/front.rs",
            "crates/server/src/main.rs",
            "crates/server-store/src/secrets.rs",
        ):
            self.assertIn("windows", ci_changes.jobs_for(path))

    def test_the_workspace_and_ci_run_windows_and_the_rest_need_it_not(self):
        for path in ("Cargo.lock", "rust-toolchain.toml", ".github/workflows/ci.yml"):
            self.assertIn("windows", ci_changes.jobs_for(path))
        for path in ("docs/ci.md", "bridge/src/claude/main.ts", "scripts/verify", "README.md"):
            self.assertNotIn("windows", ci_changes.jobs_for(path))

    def test_the_tests_windows_leaves_out_run_windows_and_lint(self):
        for path in ("scripts/windows-test-skips.txt", "scripts/windows-test-filter.py"):
            self.assertEqual(ci_changes.jobs_for(path), {"lint", "windows"})

    def test_the_readme_images_need_no_job(self):
        self.assertEqual(ci_changes.jobs_for(".github/readme/hero-dark.webp"), set())

    def test_upstream_needs_no_job(self):
        self.assertEqual(ci_changes.jobs_for("UPSTREAM_REF"), set())
        self.assertEqual(ci_changes.jobs_for("scripts/fetch-upstream.sh"), set())


if __name__ == "__main__":
    unittest.main()
