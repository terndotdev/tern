"""Tests for scripts/ci-changes.py: which commits an event compares, that a
merge queue entry runs the jobs its own pull request needs, which crates each
platform checks for a change, and which pull requests run macos.

usage: python3 -m unittest discover -s scripts -p 'test_*.py'
"""

import contextlib
import importlib.util
import io
import json
import os
import re
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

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

    def test_merge_group_compares_its_head_with_the_commit_it_is_built_on(self):
        event = {"merge_group": {"base_sha": "a" * 40, "head_sha": "b" * 40}}
        self.assertEqual(ci_changes.diff_range("merge_group", event), ("a" * 40, "b" * 40))

    def test_push_and_other_events_run_every_job(self):
        for event_name in ("push", "workflow_dispatch", ""):
            self.assertIsNone(ci_changes.diff_range(event_name, {}))


class Repository(unittest.TestCase):
    """A scratch git repository to run the script's git commands in."""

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

    def commit(self, **files):
        """Commits `files`, each path's text."""
        for path, text in files.items():
            file = Path(self.repo.name, path)
            file.parent.mkdir(parents=True, exist_ok=True)
            file.write_text(text)
            self.git("add", path)
        self.git("commit", "-q", "-m", ", ".join(files))
        return self.git("rev-parse", "HEAD")

    @contextlib.contextmanager
    def inside(self, folder=None):
        """Runs in the repository, or in `folder`, such as a clone of it."""
        cwd = os.getcwd()
        os.chdir(folder or self.repo.name)
        try:
            yield
        finally:
            os.chdir(cwd)


class Events(Repository):
    """The selection an event ends in, from its payload and a real repository."""

    def setUp(self):
        super().setUp()
        self.base = self.commit(**{
            "crates/usage-view/src/lib.rs": "pub fn view() {}\n",
            "crates/app/src/host.rs": '#[cfg(target_os = "macos")]\nmod mac;\nmod shared;\n',
            "crates/app/src/host/mac.rs": "pub fn open() {}\n",
            "crates/app/src/host/shared.rs": "pub fn close() {}\n",
        })

    def select(self, event_name, event):
        payload = Path(self.repo.name, ".git/event.json")
        payload.write_text(json.dumps(event))
        env = {"GITHUB_EVENT_NAME": event_name, "GITHUB_EVENT_PATH": str(payload)}
        with self.inside(), patch.dict(os.environ, env):
            with contextlib.redirect_stderr(io.StringIO()):
                selection = ci_changes.select_for_event(fake_graph)
        return dict(ci_changes.outputs(selection, fake_graph))

    def both(self, **files):
        """What a pull request that commits `files` runs, and its queue entry."""
        self.git("checkout", "-q", "-B", "feature", self.base)
        head = self.commit(**files)
        # GitHub's merge commit, which a pull request's CI checks out.
        self.git("checkout", "-q", "-B", "merge", self.base)
        self.git("merge", "-q", "--no-ff", "-m", "merge", "feature")
        pull_request = self.select("pull_request", {})
        group = {"base_sha": self.base, "head_sha": head}
        return pull_request, self.select("merge_group", {"merge_group": group})

    def test_shared_code_leaves_macos_to_main(self):
        for path in ("crates/usage-view/src/lib.rs", "crates/app/src/host/shared.rs"):
            with self.subTest(path=path):
                pull_request, queued = self.both(**{path: "pub fn changed() {}\n"})
                self.assertEqual((pull_request["macos"], queued["macos"]), ("false", "true"))
                # Every other job runs on the same crates in both.
                self.assertEqual({**pull_request, "macos": "true"}, queued)
                self.assertIn("-p tern", queued["client"])

    def test_code_only_macos_builds_runs_macos_in_both(self):
        for path, text in (
            ("crates/app/src/host/mac.rs", "pub fn changed() {}\n"),
            # The `cfg` comes off, so only the text before holds it.
            ("crates/app/src/host.rs", "mod mac;\nmod shared;\n"),
            ("crates/usage-view/src/lib.rs", '#[cfg(target_os = "macos")]\npub fn view() {}\n'),
        ):
            with self.subTest(path=path):
                pull_request, queued = self.both(**{path: text})
                self.assertEqual(pull_request, queued)
                self.assertEqual(pull_request["macos"], "true")

    def test_a_file_moved_to_another_crate_selects_the_one_it_left_too(self):
        self.git("checkout", "-q", "-B", "feature", self.base)
        Path(self.repo.name, "crates/server-usage/src").mkdir(parents=True)
        self.git("mv", "crates/usage-view/src/lib.rs", "crates/server-usage/src/lib.rs")
        self.git("commit", "-q", "-m", "move")
        head = self.git("rev-parse", "HEAD")
        self.git("checkout", "-q", "-B", "merge", self.base)
        self.git("merge", "-q", "--no-ff", "-m", "merge", "feature")
        group = {"base_sha": self.base, "head_sha": head}
        for event_name, event in (("pull_request", {}), ("merge_group", {"merge_group": group})):
            with self.subTest(event_name=event_name):
                selected = self.select(event_name, event)
                self.assertEqual(selected["client"], "-p tern -p tern-usage-view")
                self.assertEqual(selected["server"], "-p tern-server -p tern-server-usage")

    def test_a_queue_entry_selects_its_own_pull_request_not_the_ones_ahead(self):
        # GitHub gives an entry the commit of the one ahead as its base, as #1322's
        # entry on #1314's did in run 51038782299.
        ahead = self.commit(**{"crates/server-usage/src/lib.rs": "mod usage;\n"})
        head = self.commit(**{"scripts/verify": "#!/bin/sh\n"})
        first = self.select("merge_group", {"merge_group": {"base_sha": self.base, "head_sha": ahead}})
        second = self.select("merge_group", {"merge_group": {"base_sha": ahead, "head_sha": head}})
        self.assertEqual(first["server"], "-p tern-server -p tern-server-usage")
        self.assertEqual((second["lint"], second["server"], second["macos"]), ("true", "", "false"))

    def test_a_push_selects_everything(self):
        everything = dict(ci_changes.outputs(ci_changes.everything(fake_graph), fake_graph))
        self.assertEqual(self.select("push", {}), everything)
        self.assertEqual(everything["macos"], "true")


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
    """The pull request Release: Cut opens needs no job, and nothing else passes for one."""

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
        lists = ("hubs.txt", "layers-allowed.txt", "old-state.txt", "sizes-allowed.txt")
        for name in ("check-layers.py", "crate_size.py", *lists):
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

    def test_what_writes_the_web_clients_files_runs_its_check(self):
        for path in (
            "scripts/protocol-ts.py",
            "scripts/test_protocol_ts.py",
            "scripts/web-theme.py",
            "scripts/test_web_theme.py",
        ):
            with self.subTest(path=path):
                self.assertEqual(ci_changes.needs_of(path), {"lint"})
        for path in ("protocol.txt", "server-wire.txt"):
            with self.subTest(path=path):
                self.assertIn("lint", ci_changes.needs_of(f"crates/protocol/schema/{path}"))

    def test_web_build_includes_generated_types_and_their_schema(self):
        for path in ("web/src/main.tsx", "web/package.json", "assets/icons/tern-dark.svg"):
            selection = ci_changes.select([path], fake_graph)
            self.assertEqual(ci_changes.job_names(selection), ["common-web-module", "common-bridge", "common-web", "common-web-browser"])
            self.assertEqual(dict(ci_changes.outputs(selection, fake_graph))["web"], "true")
        for part in ("protocol", "state"):
            needs = ci_changes.needs_of(f"web/src/{part}/generated.ts")
            self.assertEqual(needs, {"web", "lint", "bridge"})
        for path in ("protocol.txt", "server-wire.txt"):
            needs = ci_changes.needs_of(f"crates/protocol/schema/{path}")
            self.assertEqual(needs, {"web", "lint", "crate", "bridge"})
        self.assertFalse(ci_changes.select(["docs/web.md"], fake_graph)["web"])
        self.assertTrue(ci_changes.everything(fake_graph)["web"])

    def test_what_the_browser_tests_read_runs_them(self):
        for path in (
            "crates/server/src/own/web_client.rs",
            "crates/protocol/tests/fixtures/shell-stream.jsonl",
            "crates/protocol/tests/fixtures/thread-stream.jsonl",
        ):
            with self.subTest(path=path):
                self.assertEqual(ci_changes.needs_of(path), {"web", "lint", "crate"})
                self.assertTrue((Path(ci_changes.ROOT) / path).is_file())

    def test_a_change_to_what_a_browser_runs_builds_it_for_one(self):
        graph = {**FAKE, "tern-web": crate("crates/web", ["tern-usage-view"])}
        jobs = lambda path: ci_changes.job_names(ci_changes.select([path], lambda: graph))  # noqa: E731
        # The web client runs on it, so its own tests run too.
        for path in ("crates/web/src/lib.rs", "crates/protocol/src/lib.rs"):
            self.assertLessEqual({"common-web-module", "common-web", "common-web-browser", "common-wasm"}, set(jobs(path)))
        for path in ("crates/app/src/main.rs", "crates/server/src/lib.rs", "web/src/main.tsx"):
            self.assertNotIn("common-wasm", jobs(path))
        for path in ("scripts/wasm-test-runner.mjs", "scripts/build-web-mermaid", "scripts/check-mermaid-module.mjs"):
            self.assertEqual(jobs(path), ["common-wasm"])
        self.assertEqual(jobs("scripts/check-web-module.mjs"), ["common-web-module", "common-web", "common-web-browser"])
        for path in ("scripts/bundle-web.sh", "scripts/compress-web.mjs"):
            self.assertEqual(jobs(path), ["common-web-module", "common-bridge"])
        for path in (
            "scripts/build-web-module",
            "scripts/build-web-state",
            "scripts/fetch-web-tools.sh",
            "web/src/mermaid/draw.ts",
        ):
            self.assertEqual(
                jobs(path),
                ["common-web-module", "common-bridge", "common-web", "common-web-browser", "common-wasm"],
            )
        self.assertTrue(ci_changes.everything(lambda: graph)["wasm"])

    def test_the_tailnet_helper_runs_its_own_job_and_no_crate(self):
        for path in ("tailnet/main.go", "tailnet/go.sum", "tailnet/tags.txt", "scripts/bundle-tailnet.sh",
                     "scripts/check-tailnet.sh", "scripts/tailnet-env.sh"):
            with self.subTest(path=path):
                self.assertEqual(ci_changes.job_names(ci_changes.select([path], fake_graph)), ["common-tailnet"])
        self.assertEqual(
            ci_changes.job_names(ci_changes.select(["scripts/go-licenses.py"], fake_graph)),
            ["common-lint", "common-tailnet"],
        )
        self.assertTrue(ci_changes.everything(fake_graph)["tailnet"])

    def test_web_packaging_changes_select_the_bundle_smoke(self):
        for path in (
            "scripts/bundle-macos.sh",
            "scripts/bundle-linux.sh",
            "scripts/check-linux-installation.sh",
            "packaging/linux/PKGBUILD",
        ):
            with self.subTest(path=path):
                self.assertEqual(ci_changes.job_names(ci_changes.select([path], fake_graph)), ["common-web-module", "common-bridge"])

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
            "scripts/benchmark-desktop.py",
            "scripts/desktop_app.py",
            "scripts/desktop_display.py",
            "scripts/desktop_profile.py",
            "scripts/test_benchmark_desktop.py",
            "scripts/benchmark.py",
            "scripts/test_benchmark.py",
            "scripts/benchmark_report.py",
            "scripts/test_benchmark_report.py",
            "scripts/benchmark_history.py",
            "scripts/benchmark_history_state.py",
            "scripts/test_benchmark_history.py",
            "scripts/benchmark-server.mjs",
            "scripts/benchmark-server/dataset.mjs",
            "scripts/test_benchmark_server.py",
            "scripts/ci-benchmarks-comment.py",
            "scripts/test_ci_benchmarks_comment.py",
            "scripts/ci-benchmarks-retry.py",
            "scripts/test_ci_benchmarks_retry.py",
            "scripts/release-retry.py",
            "scripts/sign-in-site.mjs",
            "scripts/sign-in-site/page/steps.mjs",
            "scripts/measure-sign-ins.mjs",
            "scripts/measure-sign-ins/tab.mjs",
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

    def test_the_adapter_runs_the_node_tests_without_a_crate(self):
        # On Windows only once the list of tests it leaves out lets one run.
        for windows, jobs in ((False, []), (True, ["windows-server-test"])):
            with patch.object(ci_changes, "windows_runs_node_tests", return_value=windows):
                selection = ci_changes.select(["bridge/src/claude/main.ts"], fake_graph)
            self.assertEqual(selection["crates"], set())
            self.assertEqual(
                ci_changes.job_names(selection), ["common-web-module", "common-bridge", "linux-server", "macos", *jobs]
            )

    def test_a_folder_no_crate_claims_selects_everything(self):
        selection = ci_changes.select(["crates/gone/src/lib.rs"], fake_graph)
        self.assertEqual(selection["crates"], set(FAKE))
        self.assertTrue(selection["lint"] and selection["bridge"] and selection["node"])

    def test_a_workflow_ci_does_not_use_runs_only_lint(self):
        for name in (
            "ci-benchmark-history.yml",
            "ci-benchmark-label.yml",
            "ci-benchmark-tries.yml",
            "ci-benchmarks.yml",
            "ci-installed-app.yml",
            "ci-windows-package.yml",
            "release.yml",
            "release-cut.yml",
            "release-linux.yml",
            "repo-benchmark-comment.yml",
            "repo-codex-review.yml",
            "repo-merge-queue-cleanup.yml",
        ):
            with self.subTest(name=name):
                selection = ci_changes.select([f".github/workflows/{name}", "docs/ci.md"], fake_graph)
                self.assertEqual(ci_changes.job_names(selection), ["common-lint"])

    def test_a_workflow_ci_does_not_use_leaves_the_files_beside_it_what_they_need(self):
        view = "crates/usage-view/src/lib.rs"
        self.assertEqual(self.outputs(".github/workflows/release.yml", view), self.outputs(view))

    def test_the_workflows_of_ci_and_unknown_ones_select_every_crate(self):
        for name in ("ci.yml", "ci-macos.yml", "ci-new-role.yml", "deploy.yml"):
            with self.subTest(name=name):
                selection = ci_changes.select([f".github/workflows/{name}"], fake_graph)
                self.assertEqual(selection, ci_changes.everything(fake_graph))

    def test_an_unknown_path_selects_everything(self):
        selection = ci_changes.select(["Makefile"], fake_graph)
        self.assertEqual(selection["crates"], set(FAKE))
        self.assertEqual(selection["windows"], set(FAKE))


def lock(ring="0.17.8", tern="1.20261219.1"):
    return (
        f'[[package]]\nname = "ring"\nversion = "{ring}"\nsource = "registry"\n\n'
        f'[[package]]\nname = "tern"\nversion = "{tern}"\n'
    )


class PullRequest(unittest.TestCase):
    """Whether a pull request runs macos, or leaves it to the push to main."""

    def macos(self, path, before=None, after=None):
        """Whether a change of the file at `path` from one text to the other
        runs macos on a pull request. A queue entry always selects it for these."""
        self.assertTrue(ci_changes.select([path], fake_graph)["macos"], path)
        sides = [{path: text}.get for text in (before, after)]
        return ci_changes.select([path], fake_graph, sides)["macos"]

    def test_an_outside_dependency_runs_it_and_a_crate_of_the_workspace_does_not(self):
        self.assertTrue(self.macos("Cargo.lock", lock(), lock(ring="0.17.9")))
        self.assertFalse(self.macos("Cargo.lock", lock(), lock(tern="1.20261226.0")))
        manifest = '[workspace.dependencies]\nring = "0.17"\n'
        self.assertTrue(self.macos("Cargo.toml", manifest, manifest + 'jiff = "1"\n'))
        self.assertFalse(
            self.macos("Cargo.toml", manifest, manifest + 'tern-ui = { path = "crates/ui" }\n')
        )

    def test_the_toolchain_and_what_runs_the_job_run_it(self):
        for path in (
            "rust-toolchain.toml",
            ".cargo/config.toml",
            "clippy.toml",
            ".github/workflows/ci.yml",
            ".github/workflows/ci-macos.yml",
            "scripts/ci-changes.py",
            "scripts/ci_tested.py",
            "scripts/ci-rust.sh",
            "scripts/macos_code.py",
            "scripts/workspace_crates.py",
        ):
            self.assertTrue(self.macos(path, "a", "b"), path)

    def test_what_the_job_does_not_read_leaves_it_to_the_queue(self):
        for path in (
            "bridge/src/claude/main.ts",
            "rustfmt.toml",
            "scripts/ci-gpui-packages.sh",
            ".github/workflows/ci-new-role.yml",
        ):
            self.assertFalse(self.macos(path, "a", "b"), path)

    def test_a_path_nothing_can_judge_runs_it(self):
        # No rule knows it, no crate claims its folder, and neither side reads
        # as a file.
        self.assertTrue(self.macos("Makefile", "a", "b"))
        self.assertTrue(self.macos("crates/gone/src/lib.rs", "a", None))
        self.assertTrue(self.macos("crates/app/vendored"))

    def test_a_file_a_change_adds_or_removes_is_read_where_it_is(self):
        macos_only = '#![cfg(target_os = "macos")]\n'
        for text, runs in ((macos_only, True), ("fn f() {}\n", False)):
            self.assertEqual(self.macos("crates/app/src/new.rs", None, text), runs)
            self.assertEqual(self.macos("crates/app/src/old.rs", text, None), runs)

    def test_a_change_no_crate_reads_does_not_run_it(self):
        read = {"docs/ci.md": "CI"}.get
        self.assertFalse(ci_changes.select(["docs/ci.md"], fake_graph, [read, read])["macos"])


class WindowsNode(unittest.TestCase):
    """Whether the Windows jobs need Node, from the list of tests they leave out."""

    def runs(self, left_out):
        with tempfile.TemporaryDirectory() as folder:
            skips = Path(folder, "skips.txt")
            skips.write_text(
                "".join(f"binary_id(tern-server::it) & test(={name})\n" for name in left_out)
            )
            with patch.object(ci_changes, "WINDOWS_SKIPS", str(skips)):
                return ci_changes.windows_runs_node_tests()

    def test_windows_needs_node_once_one_of_the_tests_is_not_left_out(self):
        names = ci_changes.WINDOWS_NODE_TESTS
        self.assertFalse(self.runs(names))
        for name in names:
            self.assertTrue(self.runs(set(names) - {name}), name)

    def test_the_names_are_the_servers_tests_that_need_node_and_build_on_windows(self):
        tests = Path(__file__).parents[1] / "crates/server/tests/it"
        modules = (tests / "main.rs").read_text(encoding="utf-8")
        unix = set(re.findall(r"#\[cfg\(unix\)\]\nmod (\w+);", modules))
        found = set()
        for path in tests.rglob("*.rs"):
            text = path.read_text(encoding="utf-8")
            module = path.relative_to(tests).with_suffix("").parts
            if module[0] in unix or "#![cfg(unix)]" in text:
                continue
            for name in re.findall(r'#\[ignore = "needs Node[^"]*"\]\n(?:async )?fn (\w+)', text):
                found.add("::".join((*module, name)))
        self.assertEqual(found, set(ci_changes.WINDOWS_NODE_TESTS))


class Workflow(unittest.TestCase):
    """The jobs in ci.yml, which the script and scripts/verify name."""

    WORKFLOW = Path(__file__).parents[1] / ".github/workflows/ci.yml"
    # The selector, the retry of a macOS job no runner took, and the required status.
    OTHERS = {"changes", "macos-recovery", "macos-retry", "check"}

    def setUp(self):
        _, text = self.WORKFLOW.read_text(encoding="utf-8").split("\njobs:\n")
        parts = re.split(r"^  ([\w-]+):\n", text, flags=re.MULTILINE)
        self.jobs = dict(zip(parts[1::2], parts[2::2]))

    def test_the_script_names_every_job(self):
        names = ci_changes.job_names(ci_changes.everything(fake_graph))
        self.assertEqual(sorted(names), sorted(set(self.jobs) - self.OTHERS))

    def test_a_workflow_that_ci_calls_selects_every_crate(self):
        # A workflow that selects only common-lint has to lose that rule once CI uses it.
        found, unread = set(), ["ci.yml"]
        while unread:
            text = (self.WORKFLOW.parent / unread.pop()).read_text(encoding="utf-8")
            called = set(re.findall(r"uses: \./\.github/workflows/([\w-]+\.yml)", text)) - found
            found |= called
            unread += called
        self.assertIn("ci-macos.yml", found)
        for name in found:
            self.assertIn(ci_changes.EVERY, ci_changes.needs_of(f".github/workflows/{name}"), name)

    def test_the_required_status_needs_every_other_job(self):
        needs = re.search(r"^    needs: \[(.*)\]$", self.jobs["check"], flags=re.MULTILINE)
        self.assertEqual(sorted(needs[1].split(", ")), sorted(set(self.jobs) - {"check"}))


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

    def test_a_crate_that_common_wasm_builds_or_tests_runs_it(self):
        _, text = Workflow.WORKFLOW.read_text(encoding="utf-8").split("\n  common-wasm:\n")
        job = re.split(r"^  [\w-]+:\n", text, maxsplit=1, flags=re.MULTILINE)[0]
        built = re.search(r"cargo clippy (.*) --locked", job)[1]
        self.assertEqual(tuple(re.findall(r"-p (\S+)", built)), ci_changes.BROWSER)
        named = set(re.findall(r"-p (tern-\S+)", job))
        for name in named:
            with self.subTest(crate=name):
                folder = self.graph()[name]["folder"]
                self.assertTrue(self.select(f"{folder}/src/lib.rs")["wasm"])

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
            self.assertEqual(ci_changes.job_names(self.select(path)), ["common-lint"], path)

    def test_the_installed_app_scenario_is_run_by_its_own_workflow(self):
        for path in (
            "scripts/check-macos-installation.sh",
            "scripts/installed-app/scenario.mjs",
            "scripts/smoke-installed-app.mjs",
        ):
            self.assertEqual(ci_changes.job_names(self.select(path)), ["common-lint"], path)

    def test_the_windows_skip_list_selects_every_crate_on_windows_only(self):
        for path in ("scripts/windows-test-skips.txt", "scripts/windows-test-filter.py"):
            selection = self.select(path)
            self.assertEqual(selection["crates"], set(), path)
            self.assertEqual(selection["windows"], self.crates, path)
            self.assertFalse(selection["node"])
            self.assertEqual(selection["windows-node"], ci_changes.windows_runs_node_tests())
            self.assertEqual(
                ci_changes.job_names(selection),
                [
                    "common-lint",
                    "windows-client-clippy",
                    "windows-client-test",
                    "windows-server-clippy",
                    "windows-server-test",
                ],
            )


if __name__ == "__main__":
    unittest.main()
