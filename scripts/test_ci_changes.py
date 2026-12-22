"""Tests for scripts/ci-changes.py: which commits an event compares, that a
merge queue group runs the jobs every pull request in it needs, and which
crates each platform checks for a change.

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


def crate(folder, uses=(), lib=True):
    return {"folder": folder, "lib": lib, "uses": list(uses), "tests_use": []}


# A small workspace: the app on a view on the protocol, and the server on an
# area on the protocol.
FAKE = {
    "tern": crate("crates/app", ["tern-usage-view"], lib=False),
    "tern-usage-view": crate("crates/usage-view", ["tern-protocol"]),
    "tern-protocol": crate("crates/protocol"),
    "tern-server": crate("crates/server", ["tern-server-usage"]),
    "tern-server-usage": crate("crates/server-usage", ["tern-protocol"]),
}


def fake_graph():
    return FAKE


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
        self.commit("crates/server-usage/src/lib.rs")
        head = self.commit("docs/ci.md")
        cwd = os.getcwd()
        os.chdir(self.repo.name)
        try:
            paths = ci_changes.changed_paths(base, head)
        finally:
            os.chdir(cwd)
        self.assertEqual(sorted(paths), ["crates/server-usage/src/lib.rs", "docs/ci.md"])
        selection = ci_changes.select(paths, fake_graph)
        self.assertEqual(selection["crates"], {"tern-server", "tern-server-usage"})
        self.assertTrue(selection["lint"] and selection["bridge"] and selection["node"])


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
        self.assertEqual(ci_changes.needs_of("scripts/cargo-path.sh"), {"lint"})
        self.assertEqual(ci_changes.needs_of("scripts/cargo_path.py"), {"lint"})

    def test_the_layer_check_and_its_lists_run_lint(self):
        for name in ("check-layers.py", "crate_size.py", "hubs.txt", "sizes-allowed.txt"):
            self.assertEqual(ci_changes.needs_of(f"scripts/{name}"), {"lint"})

    def test_the_schema_check_runs_lint_and_so_do_the_crates_it_reads(self):
        for name in ("base_commit.py", "check-schema.py", "wire_compat.py", "wire_schema.py"):
            self.assertEqual(ci_changes.needs_of(f"scripts/{name}"), {"lint"})
        for path in (
            "crates/protocol/src/rpc.rs",
            "crates/protocol/schema/protocol.txt",
            "crates/server-wire/src/envelope.rs",
        ):
            self.assertIn("lint", ci_changes.needs_of(path))

    def test_protocol_types_run_the_generation_check(self):
        for path in (
            "scripts/protocol-ts.py",
            "scripts/test_protocol_ts.py",
        ):
            with self.subTest(path=path):
                self.assertEqual(ci_changes.needs_of(path), {"lint"})
        for path in ("protocol.txt", "server-wire.txt"):
            with self.subTest(path=path):
                self.assertIn("lint", ci_changes.needs_of(f"crates/protocol/schema/{path}"))

    def test_web_build_includes_generated_types_and_their_schema(self):
        for path in ("web/src/main.tsx", "web/package-lock.json", "assets/icons/tern-dark.svg"):
            selection = ci_changes.select([path], fake_graph)
            self.assertEqual(ci_changes.job_names(selection), ["web", "bridge"])
            self.assertEqual(dict(ci_changes.outputs(selection, fake_graph))["web"], "true")
        self.assertEqual(ci_changes.needs_of("web/src/protocol/generated.ts"), {"web", "lint", "bridge"})
        for path in ("protocol.txt", "server-wire.txt"):
            needs = ci_changes.needs_of(f"crates/protocol/schema/{path}")
            self.assertEqual(needs, {"web", "lint", "crate", "bridge"})
        self.assertFalse(ci_changes.select(["docs/web.md"], fake_graph)["web"])
        self.assertTrue(ci_changes.everything(fake_graph)["web"])

    def test_web_packaging_changes_select_the_bundle_smoke(self):
        for path in (
            "scripts/bundle-web.sh",
            "scripts/bundle-macos.sh",
            "scripts/bundle-linux.sh",
            "scripts/check-linux-installation.sh",
            "packaging/linux/PKGBUILD",
        ):
            with self.subTest(path=path):
                self.assertEqual(ci_changes.job_names(ci_changes.select([path], fake_graph)), ["bridge"])

    def test_the_scripts_tests_run_in_lint(self):
        self.assertEqual(ci_changes.needs_of("scripts/test_ci_changes.py"), {"lint"})

    def test_the_claude_adapter_runs_its_checks_and_the_server_tests_that_need_it(self):
        self.assertEqual(ci_changes.needs_of("bridge/src/claude/main.ts"), {"bridge", "node"})
        self.assertEqual(ci_changes.needs_of("scripts/bundle-bridge.sh"), {"bridge"})

    def test_the_local_check_and_its_hook_run_their_tests(self):
        for path in (
            "scripts/verify",
            "scripts/cargo-slot",
            "scripts/cargo_slot.py",
            "scripts/claude-cargo-guard.py",
            "scripts/seed-target.py",
            "scripts/measure-loop.py",
            ".claude/settings.json",
        ):
            self.assertEqual(ci_changes.needs_of(path), {"lint"})

    def test_the_readme_images_need_no_job(self):
        self.assertEqual(ci_changes.needs_of(".github/readme/hero-dark.webp"), set())

    def test_upstream_needs_no_job(self):
        self.assertEqual(ci_changes.needs_of("UPSTREAM_REF"), set())
        self.assertEqual(ci_changes.needs_of("scripts/fetch-upstream.sh"), set())


class Selection(unittest.TestCase):
    """Which crates and jobs a change selects, on a small workspace."""

    def outputs(self, *paths):
        return dict(ci_changes.outputs(ci_changes.select(paths, fake_graph), fake_graph))

    def test_text_selects_nothing_and_reads_no_crate(self):
        def unread():
            raise AssertionError("the crates were read")

        selection = ci_changes.select(["docs/ci.md", "README.md"], unread)
        self.assertEqual(ci_changes.job_names(selection), [])
        self.assertTrue(all(value in ("", "false") for _, value in ci_changes.outputs(selection, unread)))

    def test_each_side_lists_its_crates_and_those_with_doc_tests(self):
        outputs = self.outputs("crates/protocol/src/lib.rs")
        self.assertEqual(outputs["client"], "-p tern -p tern-protocol -p tern-usage-view")
        self.assertEqual(outputs["client-doc"], "-p tern-protocol -p tern-usage-view")
        self.assertEqual(outputs["server"], "-p tern-server -p tern-server-usage")
        self.assertEqual(outputs["server-doc"], "-p tern-server -p tern-server-usage")
        self.assertEqual(outputs["windows-client"], outputs["client"])
        self.assertEqual(outputs["windows-server"], outputs["server"])
        self.assertEqual(
            (outputs["macos"], outputs["node"], outputs["bridge"]), ("true", "true", "true")
        )

    def test_a_side_with_nothing_affected_is_empty(self):
        outputs = self.outputs("crates/app/src/main.rs")
        self.assertEqual(outputs["client"], "-p tern")
        self.assertEqual(outputs["client-doc"], "")
        self.assertEqual(outputs["server"], "")
        self.assertEqual((outputs["node"], outputs["bridge"]), ("false", "false"))

    def test_the_adapter_runs_the_node_tests_on_every_platform_without_a_crate(self):
        selection = ci_changes.select(["bridge/src/claude/main.ts"], fake_graph)
        self.assertEqual(selection["crates"], set())
        self.assertEqual(
            ci_changes.job_names(selection), ["server", "macos", "windows-server", "bridge"]
        )

    def test_a_folder_no_crate_claims_selects_everything(self):
        selection = ci_changes.select(["crates/gone/src/lib.rs"], fake_graph)
        self.assertEqual(selection["crates"], set(FAKE))
        self.assertTrue(selection["lint"] and selection["bridge"] and selection["node"])

    def test_an_unknown_path_selects_everything(self):
        selection = ci_changes.select(["Makefile"], fake_graph)
        self.assertEqual(selection["crates"], set(FAKE))
        self.assertEqual(selection["windows"], set(FAKE))


class Workspace(unittest.TestCase):
    """The selections docs/ci.md promises, on this workspace's own crates."""

    @classmethod
    def setUpClass(cls):
        cls.graph = staticmethod(ci_changes.graph_reader())
        cls.crates = set(cls.graph())

    def select(self, *paths):
        return ci_changes.select(paths, self.graph)

    def sides(self, names):
        server = {name for name in names if name.startswith("tern-server")}
        return names - server, server

    def test_a_view_selects_that_view_and_the_app(self):
        selection = self.select("crates/usage-view/src/usage_view.rs")
        self.assertEqual(selection["crates"], {"tern", "tern-usage-view"})
        self.assertEqual(selection["windows"], selection["crates"])
        self.assertFalse(selection["node"] or selection["bridge"])

    def test_the_protocol_selects_the_client_and_server_crates_that_use_it(self):
        selection = self.select("crates/protocol/src/rpc.rs")
        client, server = self.sides(selection["crates"])
        self.assertLessEqual({"tern", "tern-protocol", "tern-core"}, client)
        self.assertIn("tern-server", server)
        for name in server:
            used = self.graph()[name]["uses"] + self.graph()[name]["tests_use"]
            self.assertTrue(
                name == "tern-server" or set(used) & selection["crates"],
                f"{name} uses no selected crate",
            )
        self.assertLess(server, {name for name in self.crates if name.startswith("tern-server")})
        self.assertTrue(selection["node"] and selection["bridge"])

    def test_a_server_area_selects_only_the_server_crates_that_use_it(self):
        selection = self.select("crates/server-usage/src/lib.rs")
        client, server = self.sides(selection["crates"])
        self.assertEqual(client, set())
        self.assertLessEqual({"tern-server", "tern-server-usage"}, server)
        self.assertTrue(selection["node"])

    def test_the_lockfile_and_the_workflows_select_every_crate(self):
        for path in ("Cargo.lock", ".github/workflows/ci.yml", "scripts/ci-changes.py"):
            selection = self.select(path)
            self.assertEqual(selection["crates"], self.crates, path)
            self.assertEqual(selection["windows"], self.crates, path)
            self.assertTrue(selection["node"] and selection["bridge"] and selection["lint"])

    def test_the_windows_zip_is_checked_by_its_own_workflow(self):
        for path in ("scripts/bundle-windows.sh", "scripts/smoke-windows.py"):
            self.assertEqual(ci_changes.job_names(self.select(path)), ["lint"], path)

    def test_the_windows_skip_list_selects_every_crate_on_windows_only(self):
        for path in ("scripts/windows-test-skips.txt", "scripts/windows-test-filter.py"):
            selection = self.select(path)
            self.assertEqual(selection["crates"], set(), path)
            self.assertEqual(selection["windows"], self.crates, path)
            self.assertFalse(selection["node"])
            self.assertTrue(selection["windows-node"])
            self.assertEqual(
                ci_changes.job_names(selection),
                ["lint", "windows-client-clippy", "windows-client-test", "windows-server"],
            )


if __name__ == "__main__":
    unittest.main()
