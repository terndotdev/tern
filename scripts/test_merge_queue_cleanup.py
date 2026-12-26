"""Tests for repo-merge-queue-cleanup.yml: which CI runs it cancels once their queue
entries are gone, and what it says when GitHub refuses, without GitHub.

usage: python3 -m unittest discover -s scripts -p 'test_*.py'
"""

import contextlib
import io
import json
import os
import subprocess
import textwrap
import unittest
from pathlib import Path
from unittest.mock import patch


WORKFLOW = Path(__file__).resolve().parents[1] / ".github/workflows/repo-merge-queue-cleanup.yml"
# The last step's code, which runs to the end of the file.
CODE = compile(textwrap.dedent(WORKFLOW.read_text().rsplit("        run: |\n", 1)[1]), str(WORKFLOW), "exec")
RUNS = "repos/example/tern/actions/workflows/ci.yml/runs?event=merge_group&per_page=100"
REFS = "repos/example/tern/git/matching-refs/heads/gh-readonly-queue/"


def run(number, commit, status="in_progress", event="merge_group"):
    return {"id": number, "event": event, "status": status, "head_sha": commit * 40,
            "head_branch": f"gh-readonly-queue/main/pr-{number}-{'0' * 40}",
            "html_url": f"https://github.com/example/tern/actions/runs/{number}"}


def ref(commit):
    return {"ref": f"refs/heads/gh-readonly-queue/main/pr-1-{'0' * 40}", "object": {"sha": commit * 40}}


class Cleanup(unittest.TestCase):
    def clean(self, runs, refs, failures=None):
        """Runs the step against a fake `gh`. Returns the calls it made, what it
        printed and what it exited with. `failures` maps an endpoint to the error
        `gh` answers it with, or to an exception to raise."""
        answers = {RUNS: {"workflow_runs": runs}, REFS: refs}
        calls = []

        def gh(command, **options):
            self.assertEqual(command[:2], ["gh", "api"])
            endpoint = command[-1]
            calls.append(endpoint)
            self.assertEqual("POST" in command, endpoint.endswith("/cancel"))
            failure = (failures or {}).get(endpoint)
            if isinstance(failure, Exception):
                raise failure
            if failure:
                return subprocess.CompletedProcess(command, 1, "", f"gh: {failure}\n")
            return subprocess.CompletedProcess(command, 0, json.dumps(answers.get(endpoint, {})), "")

        output = io.StringIO()
        with (
            patch.dict(os.environ, {"GITHUB_REPOSITORY": "example/tern"}),
            patch("subprocess.run", side_effect=gh),
            contextlib.redirect_stdout(output),
            self.assertRaises(SystemExit) as exit,
        ):
            exec(CODE, {"__name__": "__main__"})
        return calls, output.getvalue(), exit.exception.code

    def cancelled(self, calls):
        return [int(call.split("/")[-2]) for call in calls if call.endswith("/cancel")]

    def test_cancels_the_unfinished_runs_of_entries_that_are_gone(self):
        # Entry 1 failed, so the queue dropped it and built 2 and 3 again as 4 and 5.
        calls, output, code = self.clean(
            [run(5, "e", "queued"), run(4, "d"), run(3, "c", "queued"), run(2, "b"), run(1, "a", "completed")],
            [ref("d"), ref("e")],
        )
        self.assertEqual(self.cancelled(calls), [3, 2])
        self.assertIn("Cancelled https://github.com/example/tern/actions/runs/3", output)
        self.assertEqual(code, 0)

    def test_reads_the_runs_before_the_entries(self):
        # The other way around, an entry built in between would look gone.
        calls, _, _ = self.clean([], [])
        self.assertEqual(calls, [RUNS, REFS])

    def test_leaves_other_events_alone(self):
        calls, _, code = self.clean([run(1, "a", event="pull_request"), run(2, "b", event="push")], [])
        self.assertEqual((self.cancelled(calls), code), ([], 0))

    def test_cancels_nothing_when_the_queue_cannot_be_read(self):
        for endpoint in (RUNS, REFS):
            for failure in ("Server Error (HTTP 502)", subprocess.TimeoutExpired("gh", 30)):
                with self.subTest(endpoint=endpoint, failure=failure):
                    calls, _, code = self.clean([run(1, "a")], [], {endpoint: failure})
                    self.assertEqual(self.cancelled(calls), [])
                    self.assertIn("no run was cancelled", code)

    def test_a_run_that_finished_meanwhile_is_no_failure(self):
        refused = "Cannot cancel a workflow run that is completed. (HTTP 409)"
        calls, output, code = self.clean([run(1, "a")], [], {"repos/example/tern/actions/runs/1/cancel": refused})
        self.assertIn("Already finished", output)
        self.assertEqual(code, 0)

    def test_a_refused_cancel_fails_the_job_after_the_others(self):
        for failure in ("Resource not accessible by integration (HTTP 403)", subprocess.TimeoutExpired("gh", 30)):
            with self.subTest(failure=failure):
                calls, output, code = self.clean(
                    [run(1, "a"), run(2, "b")], [], {"repos/example/tern/actions/runs/1/cancel": failure}
                )
                self.assertEqual(self.cancelled(calls), [1, 2])
                self.assertIn("::error title=Could not cancel a merge queue run::", output)
                self.assertEqual(code, 1)

    def test_only_mains_copy_runs_with_the_token_and_it_takes_no_other_code(self):
        lines = [line.strip() for line in WORKFLOW.read_text().splitlines()]
        triggers = lines[lines.index("on:") + 1:lines.index("permissions: {}")]
        self.assertEqual([line for line in triggers if line],
                         ["workflow_run:", "workflows: [CI]", "types: [requested]"])
        self.assertFalse([line for line in lines if line.removeprefix("- ").startswith("uses:")])


if __name__ == "__main__":
    unittest.main()
