import contextlib
import copy
import io
import json
import os
import runpy
import subprocess
import tempfile
import textwrap
import unittest
from pathlib import Path
from urllib.error import HTTPError
from unittest.mock import Mock, patch


ROOT = Path(__file__).resolve().parent.parent
RETRY = runpy.run_path(str(ROOT / "scripts/ci-macos-retry.py"))
NOT_ACQUIRED = RETRY["missing_runner"].NOT_ACQUIRED
BASE = "a" * 40
HEAD = "b" * 40
PULL_HEAD = "c" * 40
BRANCH = f"gh-readonly-queue/main/pr-123-{BASE}"
REF = f"refs/heads/{BRANCH}"
RUN_URL = "https://github.com/example/tern/actions/runs/56"
JOBS = "actions/runs/56/attempts/1/jobs?per_page=100"
ANNOTATIONS = "check-runs/78/annotations?per_page=100"
STATUSES = f"commits/{HEAD}/statuses?per_page=100"
LIVE_REF = f"git/ref/heads/{BRANCH}"


class MacosRetryTests(unittest.TestCase):
    def setUp(self):
        self.env = {
            "GITHUB_EVENT_NAME": "merge_group",
            "GITHUB_RUN_ATTEMPT": "1",
            "GITHUB_REPOSITORY": "example/tern",
            "GITHUB_REPOSITORY_ID": "12",
            "GITHUB_REF": REF,
            "GITHUB_SHA": HEAD,
            "GITHUB_RUN_ID": "56",
            "ORIGINAL_PULL_HEAD": PULL_HEAD,
        }
        self.event = {
            "action": "checks_requested",
            "repository": {"id": 12},
            "merge_group": {
                "head_ref": REF, "head_sha": HEAD, "base_ref": "refs/heads/main", "base_sha": BASE,
            },
        }
        self.macos = {
            "id": 78, "name": "macos / macos", "status": "completed", "conclusion": "cancelled",
            "labels": ["macos-latest"], "steps": [], "runner_id": 0, "runner_name": "",
            "run_attempt": 1, "run_id": 56, "head_sha": HEAD, "head_branch": BRANCH,
            "check_run_url": "https://api.github.com/repos/example/tern/check-runs/78",
        }
        self.responses = {
            JOBS: {"total_count": 3, "jobs": [
                self.macos,
                {"name": "common-lint", "conclusion": "success"},
                {"name": "macos-recovery", "conclusion": None},
            ]},
            ANNOTATIONS: [
                {"path": ".github", "annotation_level": "failure", "message": NOT_ACQUIRED},
                {"path": ".github", "annotation_level": "notice", "message": "Capacity constraints."},
            ],
            STATUSES: [{
                "context": "codex-review", "state": "success", "target_url": RUN_URL,
                "creator": {"login": "github-actions[bot]"},
            }],
            "pulls/123": {
                "number": 123, "state": "open", "draft": False,
                "head": {"repo": {"id": 12}, "sha": PULL_HEAD},
                "base": {"ref": "main", "repo": {"id": 12}, "sha": BASE},
            },
            f"git/commits/{HEAD}": {"sha": HEAD, "parents": [{"sha": BASE}]},
            LIVE_REF: {"ref": REF, "object": {"sha": HEAD, "type": "commit"}},
        }
        self.get = Mock(side_effect=self.responses.__getitem__)

    def retry(self):
        group = RETRY["merge_group"](self.env, self.event)
        return RETRY["retry_job"](self.get, self.env, group) if group else None

    def test_accepts_only_the_live_attempt_with_a_positive_github_annotation(self):
        group = RETRY["merge_group"](self.env, self.event)
        self.assertEqual(RETRY["current_pull_head"](self.get, self.env, group), PULL_HEAD)
        self.get.reset_mock()
        self.assertEqual(self.retry(), 78)
        self.assertEqual([call.args[0] for call in self.get.call_args_list], [
            JOBS, ANNOTATIONS, STATUSES, "pulls/123", f"git/commits/{HEAD}", LIVE_REF,
        ])

    def test_retries_when_main_moved_after_the_pull_request_opened(self):
        # GitHub keeps the base.sha the pull request had, as #1296's run
        # 50962283689 showed, while the queue builds on main's head.
        self.responses["pulls/123"]["base"]["sha"] = "d" * 40
        group = RETRY["merge_group"](self.env, self.event)
        self.assertEqual(RETRY["current_pull_head"](self.get, self.env, group), PULL_HEAD)
        self.assertEqual(self.retry(), 78)

    def test_retries_an_entry_behind_others_until_the_queue_rebuilds_it(self):
        # Its base is an earlier entry's commit, which main does not have yet.
        # It asks nothing about main, whose head would say so.
        self.assertEqual(self.retry(), 78)
        self.assertNotIn("git/ref/heads/main", [call.args[0] for call in self.get.call_args_list])

        # The entry before it failed, so the queue deleted this ref for one named
        # by the new base, as it did when #1315 failed ahead of #1318 and #1320.
        gone = HTTPError(LIVE_REF, 404, "Not Found", None, None)

        def get(path):
            if path == LIVE_REF:
                raise gone
            return self.responses[path]

        self.get.side_effect = get
        with self.assertRaises(HTTPError):
            self.retry()

    def test_does_not_inspect_ineligible_workflow_events(self):
        for field, invalid in [
            ("GITHUB_EVENT_NAME", "pull_request"),
            ("GITHUB_EVENT_NAME", "push"),
            ("GITHUB_RUN_ATTEMPT", "2"),
            ("GITHUB_REF", "refs/heads/main"),
            ("GITHUB_SHA", BASE),
            ("GITHUB_REPOSITORY_ID", "99"),
        ]:
            with self.subTest(field=field, invalid=invalid):
                with patch.dict(self.env, {field: invalid}):
                    self.assertIsNone(self.retry())
                self.get.assert_not_called()

    def test_does_not_retry_mac_when_it_ran_or_metadata_is_ambiguous(self):
        for field, invalid in [
            ("conclusion", "success"), ("conclusion", "failure"), ("conclusion", "skipped"),
            ("status", "in_progress"), ("runner_id", 34), ("runner_name", "a runner"),
            ("steps", [{"name": "Set up job", "conclusion": "cancelled"}]),
            ("run_attempt", 2), ("run_id", 90), ("head_sha", BASE),
            ("head_branch", "another-queue-branch"), ("labels", ["ubuntu-latest"]),
            ("check_run_url", "https://api.github.com/repos/another/tern/check-runs/78"),
        ]:
            with self.subTest(field=field, invalid=invalid):
                with patch.dict(self.macos, {field: invalid}):
                    self.assertIsNone(self.retry())
                self.get.assert_called_once_with(JOBS)
                self.get.reset_mock()

    def test_rejects_generic_cancellation_missing_annotations_and_conflicting_evidence(self):
        exact = self.responses[ANNOTATIONS][0]
        for annotations in [
            [],
            [{**exact, "message": "The operation was canceled."}],
            [{**exact, "message": NOT_ACQUIRED + "."}],
            [{**exact, "path": "crates/app/src/main.rs"}],
            [exact, {**exact, "message": "This job was cancelled by a user."}],
        ]:
            with self.subTest(annotations=annotations):
                self.responses[ANNOTATIONS] = annotations
                self.assertIsNone(self.retry())

    def test_rejects_other_failures_or_incomplete_jobs(self):
        for conclusion in ("failure", "cancelled", "timed_out"):
            with self.subTest(conclusion=conclusion):
                self.responses[JOBS]["jobs"][1]["conclusion"] = conclusion
                self.assertIsNone(self.retry())
        self.responses[JOBS]["jobs"][1]["conclusion"] = "success"
        self.responses[JOBS]["total_count"] = 4
        self.assertIsNone(self.retry())
        self.responses[JOBS]["jobs"].append(copy.copy(self.macos))
        self.assertIsNone(self.retry())

    def test_rejects_stale_or_failed_review(self):
        review = self.responses[STATUSES][0]
        for stale in (
            {"state": "failure"},
            {"state": "pending"},
            {"creator": {"login": "someone-else"}},
            {"target_url": RUN_URL + "9"},
        ):
            with self.subTest(stale=stale):
                with patch.dict(review, stale):
                    self.assertIsNone(self.retry())

    def test_rejects_old_pr_head_moved_ref_closed_pr_forks_and_grouped_entries(self):
        pull = self.responses["pulls/123"]
        commit = self.responses[f"git/commits/{HEAD}"]
        for resource, stale in [
            (pull["head"], {"repo": {"id": 93}}),
            (pull["head"], {"repo": None}),
            (pull["head"], {"sha": "d" * 40}),
            (pull["base"], {"ref": "release"}),
            (pull, {"state": "closed"}),
            (pull, {"draft": True}),
            (self.responses[LIVE_REF]["object"], {"sha": BASE}),
            (commit, {"parents": [{"sha": "e" * 40}]}),
        ]:
            with self.subTest(stale=stale):
                with patch.dict(resource, stale):
                    self.assertIsNone(self.retry())

    def test_cli_leaves_retry_output_empty_when_the_queue_ref_disappears(self):
        with tempfile.TemporaryDirectory() as scratch:
            event_file = Path(scratch) / "event.json"
            event_file.write_text(json.dumps(self.event))
            self.env.update(GITHUB_EVENT_PATH=str(event_file), GITHUB_TOKEN="fake-token")
            prefix = "https://api.github.com/repos/example/tern/"

            def read(request, *, timeout):
                self.assertEqual(request.get_method(), "GET")
                self.assertEqual(timeout, 10)
                self.assertTrue(request.full_url.startswith(prefix))
                path = request.full_url.removeprefix(prefix)
                if path == LIVE_REF:
                    raise HTTPError(request.full_url, 404, "Not Found", None, None)
                response = Mock()
                response.read.return_value = json.dumps(self.responses[path])
                return contextlib.nullcontext(response)

            with (
                patch.dict(os.environ, self.env, clear=True),
                patch("sys.argv", ["ci-macos-retry.py", "retry"]),
                patch("urllib.request.urlopen", side_effect=read) as requests,
                contextlib.redirect_stdout(io.StringIO()) as output,
                contextlib.redirect_stderr(io.StringIO()) as errors,
            ):
                RETRY["main"]()
            self.assertEqual(output.getvalue(), "")
            self.assertIn("Could not verify", errors.getvalue())
            self.assertEqual(requests.call_count, 6)


class RequiredCheckTests(unittest.TestCase):
    def check(self, *, macos, retry="skipped", approved=False, lint="success", needed="true",
              event="merge_group", attempt="1", changes="success"):
        # Run the required job's actual script against synthetic needs results.
        workflow = (ROOT / ".github/workflows/ci.yml").read_text()
        required_job = workflow.split("\n  check:\n", 1)[1]
        bash = textwrap.dedent(required_job.rsplit("        run: |\n", 1)[1])
        results = {
            "changes": {"result": changes, "outputs": {"macos": needed} if needed else {}},
            "common-lint": {"result": lint},
            "macos": {"result": macos},
            "macos-recovery": {"result": "success" if approved else "skipped",
                               "outputs": {"job-id": "78"} if approved else {}},
            "macos-retry": {"result": retry},
        }
        with tempfile.TemporaryDirectory() as scratch:
            summary = Path(scratch) / "summary"
            result = subprocess.run(
                ["/bin/bash", "-e", "-c", bash],
                env={"PATH": "/usr/bin:/bin", "HOME": scratch, "RESULTS": json.dumps(results),
                     "GITHUB_EVENT_NAME": event, "GITHUB_RUN_ATTEMPT": attempt,
                     "GITHUB_STEP_SUMMARY": str(summary)},
                capture_output=True, text=True, timeout=5, check=False,
            )
            return result, summary.read_text() if summary.exists() else ""

    def test_passes_with_a_primary_pass_or_an_allowed_retry_that_passes(self):
        self.assertEqual(self.check(macos="success")[0].returncode, 0)
        # Merge queue entries skip macos (verified post-merge on pushes to main).
        result, _ = self.check(macos="skipped", needed="true", event="merge_group")
        self.assertEqual(result.returncode, 0, result.stderr)
        for event in ("merge_group", "pull_request", "push"):
            # A run that does not select macos does not need it.
            result, _ = self.check(macos="skipped", needed="false", event=event)
            self.assertEqual(result.returncode, 0, result.stderr)
        for event in ("pull_request", "push"):
            result, _ = self.check(macos="success", needed="true", event=event)
            self.assertEqual(result.returncode, 0, result.stderr)
        result, summary = self.check(macos="abandoned", retry="success", approved=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("did not assign a hosted runner", summary)

    def test_stays_red_for_missing_runners_failed_checks_and_invalid_recovery(self):
        for case in [
            {"macos": "skipped", "event": "pull_request"},
            {"macos": "skipped", "event": "push"},
            {"macos": "cancelled"},
            {"macos": "cancelled", "event": "pull_request"},
            {"macos": "cancelled", "event": "push"},
            {"macos": "abandoned", "retry": "cancelled", "approved": True},
            {"macos": "abandoned", "retry": "abandoned", "approved": True},
            {"macos": "abandoned", "retry": "failure", "approved": True},
            {"macos": "abandoned", "retry": "success"},
            {"macos": "abandoned", "retry": "success", "approved": True, "lint": "failure"},
            {"macos": "abandoned", "retry": "success", "approved": True, "attempt": "2"},
            {"macos": "abandoned", "retry": "success", "approved": True, "event": "pull_request"},
            {"macos": "failure", "retry": "success", "approved": True},
        ]:
            with self.subTest(case=case):
                result, _ = self.check(**case)
                self.assertEqual(result.returncode, 1, result.stderr)

    def test_an_entry_that_selects_nothing_passes_only_when_the_selection_did(self):
        # An entry on whose code CI already passed skips every job, and so does one whose
        # selection failed or never ran, which nothing has tested.
        nothing = {"macos": "skipped", "lint": "skipped"}
        result, _ = self.check(**nothing, needed="false")
        self.assertEqual(result.returncode, 0, result.stderr)
        for changes in ("failure", "cancelled", "abandoned"):
            with self.subTest(changes=changes):
                result, _ = self.check(**nothing, needed="", changes=changes)
                self.assertEqual(result.returncode, 1, result.stderr)
                self.assertIn("changes did not pass", result.stdout)
