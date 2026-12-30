"""Tests for scripts/ci-benchmarks-retry.py: which tries of CI: Benchmarks start
again. And for the workflows around it: that every try is the same, that runs take
turns, and what their jobs may do. GitHub's answers are stand-ins, written as it gave them for
runs of this repository.

usage: python3 scripts/test_ci_benchmarks_retry.py
"""

import contextlib
import io
import json
import os
import re
import runpy
import tempfile
import unittest
from http.client import IncompleteRead
from pathlib import Path
from unittest import mock
from urllib.error import HTTPError

SCRIPTS = Path(__file__).resolve().parent
RETRY = runpy.run_path(str(SCRIPTS / "ci-benchmarks-retry.py"))
NOT_ACQUIRED = RETRY["missing_runner"].NOT_ACQUIRED
API = "https://api.github.com/repos/example/tern"
JOBS = f"{API}/actions/runs/56/attempts/1/jobs?per_page=100"


def job(number, call="compare (macOS)", **fields):
    """A try on macOS that GitHub cancelled before a runner took it."""
    return {
        "id": 70 + number,
        "name": f"{call} / try {number}",
        "status": "completed",
        "conclusion": "cancelled",
        "runner_id": 0,
        "runner_name": "",
        "steps": [],
        "check_run_url": f"{API}/check-runs/{70 + number}",
        **fields,
    }


def ran(number, conclusion):
    """One that got its runner."""
    return job(
        number,
        conclusion=conclusion,
        runner_id=1000042351,
        runner_name="GitHub Actions 1000042351",
        steps=[{"name": "Set up job", "conclusion": "success"}],
    )


def annotations(number):
    return f"{API}/check-runs/{70 + number}/annotations?per_page=100"


def reasons(message):
    """What GitHub writes on a job, with the notice it adds in a shortage."""
    notice = (
        "Due to capacity constraints, jobs targeting macOS arm64 runners may experience longer "
        "queue times."
    )
    return [
        {"path": ".github", "annotation_level": "failure", "message": message},
        {"path": ".github", "annotation_level": "notice", "message": notice},
    ]


class Decisions(unittest.TestCase):
    def decide(self, number, answers, attempt="1", call="compare"):
        """The exit code, the step's output and the run's summary for this try.
        `answers` maps an endpoint to what GitHub says, or to an error."""

        def answer(request, timeout):
            self.assertEqual((request.get_method(), timeout), ("GET", 10))
            said = answers[request.full_url]
            if isinstance(said, Exception):
                raise said
            return contextlib.nullcontext(io.StringIO(json.dumps(said)))

        with tempfile.TemporaryDirectory() as folder, contextlib.ExitStack() as patches:
            output, summary = Path(folder, "output"), Path(folder, "summary")
            output.touch()
            env = {
                "GITHUB_REPOSITORY": "example/tern",
                "GITHUB_RUN_ID": "56",
                "GITHUB_RUN_ATTEMPT": attempt,
                "GITHUB_TOKEN": "a-token",
                "GITHUB_OUTPUT": str(output),
                "GITHUB_STEP_SUMMARY": str(summary),
                "CALL": call,
                "SYSTEM": "macOS",
                "TRY": str(number),
            }
            patches.enter_context(mock.patch.dict(os.environ, env))
            patches.enter_context(mock.patch("urllib.request.urlopen", side_effect=answer))
            patches.enter_context(contextlib.redirect_stdout(io.StringIO()))
            code = RETRY["main"]()
            return code, output.read_text(encoding="utf-8"), summary.read_text(encoding="utf-8")

    def not_again(self, number, answers):
        """Checks that nothing starts again, and returns what the summary says."""
        code, output, summary = self.decide(number, answers)
        self.assertEqual((code, output), (1, ""))
        return summary

    def test_a_try_that_got_no_runner_starts_again_until_the_third(self):
        # The same try on another system got its runner.
        jobs = [{"name": "revisions"}, {"name": "compare (macOS) / Why try 1 has no result"}]
        jobs += [{**ran(number, "success"), "name": f"compare (Linux) / try {number}"} for number in (1, 2, 3)]
        for number in (1, 2, 3):
            jobs.append(job(number))
            answers = {JOBS: {"jobs": jobs}, annotations(number): reasons(NOT_ACQUIRED)}
            with self.subTest(number):
                if number < 3:
                    code, output, summary = self.decide(number, answers)
                    self.assertEqual((code, output), (0, "again=true\n"))
                    self.assertIn(f"**compare (macOS) / try {number}:** GitHub had no macOS", summary)
                    self.assertIn(f"so try {number + 1} of 3 starts now", summary)
                else:
                    summary = self.not_again(number, answers)
                    self.assertIn("any of the 3 tries, so nothing was measured", summary)
                    self.assertIn("gh run rerun 56 --failed", summary)

    def test_the_desktop_benchmarks_beside_it_are_judged_apart(self):
        # Both of one run, of which the desktop's alone got its runner.
        desktop = {**ran(1, "cancelled"), "id": 79, "name": "desktop (macOS) / try 1"}
        answers = {JOBS: {"jobs": [desktop, job(1)]}, annotations(1): reasons(NOT_ACQUIRED)}
        self.assertEqual(self.decide(1, answers)[:2], (0, "again=true\n"))
        code, output, summary = self.decide(1, answers, call="desktop")
        self.assertEqual((code, output), (1, ""))
        self.assertIn("**desktop (macOS) / try 1:** It has no result", summary)

        # And the other way around.
        desktop = job(1, call="desktop (macOS)")
        answers[JOBS] = {"jobs": [desktop, ran(1, "cancelled")]}
        code, output, summary = self.decide(1, answers, call="desktop")
        self.assertEqual((code, output), (0, "again=true\n"))
        self.assertIn("**desktop (macOS) / try 1:** GitHub had no macOS runner", summary)
        self.not_again(1, answers)

    def test_a_try_is_found_when_another_workflow_called_the_benchmarks(self):
        jobs = [job(1, call="benchmarks / compare (macOS)"), ran(1, "success")]
        jobs[1]["name"] = "benchmarks / desktop (macOS) / try 1"
        answers = {JOBS: {"jobs": jobs}, annotations(1): reasons(NOT_ACQUIRED)}
        self.assertEqual(self.decide(1, answers)[:2], (0, "again=true\n"))

    def test_a_run_a_person_started_again_reads_its_own_jobs(self):
        jobs = JOBS.replace("/attempts/1/", "/attempts/2/")
        answers = {jobs: {"jobs": [job(1)]}, annotations(1): reasons(NOT_ACQUIRED)}
        self.assertEqual(self.decide(1, answers, attempt="2")[:2], (0, "again=true\n"))

    def test_a_try_that_got_its_runner_keeps_its_result(self):
        # A benchmark that failed, and a job out of time, which GitHub cancels.
        # Neither is asked for its reason, which has no answer here.
        for conclusion in ("failure", "cancelled"):
            with self.subTest(conclusion):
                summary = self.not_again(1, {JOBS: {"jobs": [ran(1, conclusion)]}})
                self.assertIn("does not say that it had no runner", summary)

    def test_a_run_a_person_cancelled_while_it_waited_is_left_alone(self):
        for message in ("The run was canceled by @someone.", "The operation was canceled."):
            with self.subTest(message):
                self.not_again(1, {JOBS: {"jobs": [job(1)]}, annotations(1): reasons(message)})

    def test_an_answer_that_settles_nothing_starts_nothing(self):
        gone = HTTPError(JOBS, 502, "Bad Gateway", None, None)
        for answers, said in (
            ({JOBS: gone}, "Bad Gateway"),
            ({JOBS: {"jobs": [job(1)]}, annotations(1): gone}, "Bad Gateway"),
            ({JOBS: IncompleteRead(b"{")}, "IncompleteRead"),
            ({JOBS: {"message": "Not Found"}}, "KeyError"),
            ({JOBS: {"jobs": [job(2)]}}, "the run has 0 jobs named compare (macOS) / try 1"),
            ({JOBS: {"jobs": [job(1), job(1)]}}, "the run has 2 jobs named compare (macOS) / try 1"),
        ):
            with self.subTest(said=said):
                summary = self.not_again(1, answers)
                self.assertIn("why could not be read from GitHub", summary)
                self.assertIn(said, summary)


class Workflows(unittest.TestCase):
    FOLDER = SCRIPTS.parent / ".github" / "workflows"
    BENCHMARKS = (FOLDER / "ci-benchmarks.yml").read_text(encoding="utf-8")
    TRIES = (FOLDER / "ci-benchmark-tries.yml").read_text(encoding="utf-8")
    LABEL = (FOLDER / "ci-benchmark-label.yml").read_text(encoding="utf-8")

    def jobs(self, workflow):
        """The text of each job the workflow has, by its id."""
        parts = re.split(r"^  ([\w-]+):\n", workflow.split("\njobs:\n", 1)[1], flags=re.MULTILINE)
        return dict(zip(parts[1::2], parts[2::2]))

    def test_each_system_has_its_jobs_and_each_try_is_found_by_its_call(self):
        jobs = self.jobs(self.BENCHMARKS)
        self.assertEqual(list(jobs), ["revisions", "compare", "desktop"])
        # A system that fails ends no other.
        self.assertIn("    strategy: &systems\n      fail-fast: false\n", jobs["compare"])
        self.assertIn("    strategy: *systems\n", jobs["desktop"])
        self.assertIn("""inputs.system == 'all' && '["macOS", "Linux", "Windows"]'""", jobs["compare"])
        # GitHub puts the name of the call and its system before a try's, and the retry
        # looks for all of it. Under another name none would be found, or started again.
        call = "${{ inputs.desktop && 'desktop' || 'compare' }}"
        self.assertIn(f"          CALL: {call}\n", self.TRIES)
        given = {}
        for name in ("compare", "desktop"):
            self.assertIn("    uses: ./.github/workflows/ci-benchmark-tries.yml\n", jobs[name])
            self.assertNotIn("    name:", jobs[name])
            inputs = jobs[name].split("    with:\n")[1]
            given[name] = re.findall(r"^      (\w+): (.*)$", inputs, flags=re.MULTILINE)
        self.assertEqual(
            given["compare"],
            [
                ("system", "${{ matrix.system }}"),
                ("reference", "${{ needs.revisions.outputs.reference }}"),
                ("candidate", "${{ needs.revisions.outputs.candidate }}"),
            ],
        )
        self.assertEqual(given["desktop"], [*given["compare"], ("desktop", "true")])

    def test_every_try_is_the_same_job(self):
        jobs = self.jobs(self.TRIES)
        numbers = range(1, RETRY["TRIES"] + 1)
        names = [f"{kind}-{number}" for number in numbers for kind in ("try", "why")]
        self.assertEqual(list(jobs), names)
        for number in numbers:
            with self.subTest(number):
                tried, why = jobs[f"try-{number}"], jobs[f"why-{number}"]
                self.assertIn(f"    name: try {number}\n", tried)
                self.assertIn(f"    needs: try-{number}\n", why)
                plain = """fromJSON('["success", "failure", "skipped"]')"""
                ended = f"!contains({plain}, needs.try-{number}.result)"
                self.assertIn(f"    if: ${{{{ !cancelled() && {ended} }}}}\n", why)
                self.assertIn(f"      TRY: {number}\n", why)
                self.assertIn(f"    steps: {'&' if number == 1 else '*'}why\n", why)
                if number > 1:
                    asked = f"needs.why-{number - 1}.outputs.again == 'true'"
                    self.assertIn(f"    if: ${{{{ !cancelled() && {asked} }}}}\n", tried)
                    # The rest is try-1's, part by part.
                    parts = r"^    ([\w-]+): [&*]([\w-]+)"
                    given = re.findall(parts, jobs["try-1"], flags=re.MULTILINE)
                    taken = re.findall(parts, tried, flags=re.MULTILINE)
                    self.assertEqual(taken, given)
                    self.assertEqual(
                        [part for part, _ in taken],
                        ["runs-on", "timeout-minutes", "defaults", "env", "steps"],
                    )

    def triggers(self, workflow):
        events = workflow.split("\non:\n", 1)[1].split("\n\n", 1)[0]
        return re.findall(r"^  (\w+):", events, flags=re.MULTILINE)

    def test_runs_take_turns_and_none_that_waits_is_dropped(self):
        self.assertIn("\nconcurrency:\n  group: ci-benchmarks\n  queue: max\n", self.BENCHMARKS)
        # A caller in the same group would wait for itself, and `queue: max` with one that
        # ends older runs is refused.
        self.assertNotRegex(self.LABEL, r"group: ci-benchmarks\b(?!-)")
        self.assertNotIn("cancel-in-progress", self.BENCHMARKS)
        self.assertNotIn("queue:", self.LABEL)
        self.assertNotIn("concurrency:", self.TRIES)

    def test_the_run_can_only_read_and_what_builds_reads_the_code_alone(self):
        self.assertEqual(self.triggers(self.BENCHMARKS), ["workflow_dispatch", "workflow_call"])
        self.assertEqual(self.triggers(self.LABEL), ["pull_request"])
        for text in (self.BENCHMARKS, self.TRIES, self.LABEL):
            self.assertIn("\npermissions:\n  contents: read\n\n", text)
            self.assertFalse(re.search(r"^[^#\n]*write", text, flags=re.MULTILINE))
            self.assertNotIn("secrets", text)
            self.assertEqual(
                text.count("uses: actions/checkout@"), text.count("persist-credentials: false")
            )
        for name, text in self.jobs(self.TRIES).items():
            with self.subTest(name):
                # A job that may read the run takes nothing of the revisions it is
                # given, and one that builds them has the workflow's own rights.
                self.assertEqual("permissions:" in text, name.startswith("why-"))
                if name.startswith("why-"):
                    self.assertNotIn("ref:", text)


if __name__ == "__main__":
    unittest.main()
