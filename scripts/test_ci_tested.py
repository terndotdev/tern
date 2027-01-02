"""Tests for scripts/ci_tested.py: a merge queue entry relies on an earlier run of CI only
when that run passed all of its jobs on exactly its code, and runs everything otherwise.

usage: python3 -m unittest discover -s scripts -p 'test_*.py'
"""

import contextlib
import io
import json
import os
import re
import subprocess
import sys
import threading
import unittest
import urllib.error
from datetime import datetime, timedelta, timezone
from pathlib import Path
from unittest.mock import patch

import ci_tested
import test_ci_changes

ci_changes = test_ci_changes.ci_changes

REPOSITORY = "example/tern"
HOME = 12
NUMBER = 34
API = f"https://api.github.com/repos/{REPOSITORY}/"
CALLED = f"{REPOSITORY}/.github/workflows/ci-macos.yml"
MERGE_REF = f"refs/pull/{NUMBER}/merge"
WEB_JOBS = ["common-web-module", "common-bridge", "common-web", "common-web-browser"]


def at(age):
    return (datetime.now(timezone.utc) - age).strftime("%Y-%m-%dT%H:%M:%SZ")


class Queue(test_ci_changes.Repository):
    """A scratch repository with a pull request and its queue entry, and a GitHub that knows
    its commits and the runs a test adds."""

    def setUp(self):
        super().setUp()
        self.base = self.commit(**{"web/a.ts": "a\n", "scripts/check.py": "1\n"})
        self.head, self.merge, self.entry = self.pull(self.base, **{"web/a.ts": "b\n"})
        self.runs = []
        self.jobs = {}
        self.timeouts = []
        self.asked = []

    def pull(self, base, **files):
        """A pull request that commits `files` on `base`: its head, GitHub's merge commit of
        it, and the commit the queue squashes it into."""
        self.git("checkout", "-q", "-B", "feature", base)
        head = self.commit(**files)
        return head, self.merged(base, head), self.squashed(base, head)

    def merged(self, base, head):
        self.git("checkout", "-q", "-B", "merge", base)
        self.git("merge", "-q", "--no-ff", "-m", "merge", head)
        return self.git("rev-parse", "HEAD")

    def squashed(self, base, head):
        merge = self.merged(base, head)
        return self.git("commit-tree", f"{merge}^{{tree}}", "-p", base, "-m", "squash")

    def run_of(self, event, sha, head, branch, **changes):
        run = {
            "id": 100 + len(self.runs),
            "path": ".github/workflows/ci.yml",
            "event": event,
            "status": "completed",
            "conclusion": "success",
            "created_at": at(timedelta(hours=1)),
            "head_sha": head,
            "head_branch": branch,
            "head_repository": {"id": HOME},
            "referenced_workflows": [
                {"path": f"{CALLED}@{sha}", "sha": sha, "ref": MERGE_REF},
            ],
            **changes,
        }
        self.runs.append(run)
        self.jobs[run["id"]] = [
            *({"name": name, "conclusion": "success"} for name in ("changes", *WEB_JOBS, "check")),
            {"name": "macos", "conclusion": "skipped"},
        ]
        return run

    def pull_run(self, **changes):
        """The run of the pull request's CI on its merge commit."""
        return self.run_of("pull_request", self.merge, self.head, "feature", **changes)

    def queue_run(self, sha, base, number=NUMBER, **changes):
        branch = f"gh-readonly-queue/main/pr-{number}-{base}"
        return self.run_of("merge_group", sha, sha, branch, **changes)

    def answer(self, path):
        """What GitHub says at `path`. It returns every run of the event, so that the script
        has to look at each itself."""
        if listed := re.fullmatch(r"actions/workflows/ci\.yml/runs\?event=(\w+)&(.*)", path):
            self.assertIn("status=success", listed[2])
            self.assertIn("created=%3E%3D", listed[2])
            return {"workflow_runs": [run for run in self.runs if run["event"] == listed[1]]}
        if commit := re.fullmatch(r"git/commits/([0-9a-f]{40})", path):
            tree, *parents = self.git("log", "-1", "--format=%T %P", commit[1]).split()
            return {
                "sha": commit[1],
                "tree": {"sha": tree},
                "parents": [{"sha": parent} for parent in parents],
            }
        if listed := re.fullmatch(r"actions/runs/(\d+)/jobs\?filter=latest&per_page=100", path):
            jobs = self.jobs[int(listed[1])]
            return {"total_count": len(jobs), "jobs": jobs[:100]}
        raise AssertionError(f"asked for {path}")

    def urlopen(self, request, *, timeout):
        self.assertEqual(request.get_method(), "GET")
        self.assertTrue(request.full_url.startswith(API), request.full_url)
        self.timeouts.append(timeout)
        self.asked.append(request.full_url.removeprefix(API))
        return contextlib.nullcontext(io.StringIO(json.dumps(self.answer(self.asked[-1]))))

    def environment(self, event_name, event):
        payload = Path(self.repo.name, ".git/event.json")
        payload.write_text(json.dumps(event))
        self.summary = Path(self.repo.name, ".git/summary.md")
        self.summary.unlink(missing_ok=True)
        return {
            "GITHUB_EVENT_NAME": event_name,
            "GITHUB_EVENT_PATH": str(payload),
            "GITHUB_REPOSITORY": REPOSITORY,
            "GITHUB_REPOSITORY_ID": str(HOME),
            "GITHUB_STEP_SUMMARY": str(self.summary),
            "GITHUB_TOKEN": "secret-token",
        }

    def group(self, entry, base):
        ref = f"refs/heads/gh-readonly-queue/main/pr-{NUMBER}-{base}"
        return {"merge_group": {"head_sha": entry, "head_ref": ref, "base_sha": base}}

    def select(self, event_name="merge_group", event=None, urlopen=None, **env):
        """Runs `ci-changes.py --event` as the `changes` job does, and returns its outputs."""
        event = event or self.group(self.entry, self.base)
        env = {**self.environment(event_name, event), **env}
        with (
            self.inside(),
            patch.dict(os.environ, env),
            patch("sys.argv", ["ci-changes.py", "--event"]),
            patch("urllib.request.urlopen", side_effect=urlopen or self.urlopen),
            contextlib.redirect_stdout(io.StringIO()) as output,
            contextlib.redirect_stderr(io.StringIO()) as self.log,
        ):
            ci_changes.main()
        return dict(line.split("=", 1) for line in output.getvalue().splitlines())

    def told(self):
        """What the run's summary says, which the log says too and which tells no secret."""
        summary = self.summary.read_text(encoding="utf-8")
        self.assertIn(summary.strip(), self.log.getvalue())
        self.assertNotIn("secret", self.log.getvalue())
        return summary

    def assert_relies_on(self, run, **how):
        self.assertEqual(set(self.select(**how).values()), {"false", ""})
        self.assertIn(f"https://github.com/{REPOSITORY}/actions/runs/{run['id']}", self.told())

    def assert_runs_everything(self, why="no run of CI passed on this code", **how):
        selected = self.select(**how)
        self.assertEqual((selected["web"], selected["bridge"]), ("true", "true"))
        self.assertIn(why, self.told())
        self.assertNotIn("actions/runs", self.told())


class Taken(Queue):
    def test_the_pull_requests_own_run_on_the_same_trees_stands_for_the_entry(self):
        self.assert_relies_on(self.pull_run())

    def test_an_entry_that_left_the_queue_and_came_back_is_not_tested_again(self):
        # As #1818's was on 2026-12-31: two commits with the same tree on the same base.
        again = self.git("commit-tree", f"{self.entry}^{{tree}}", "-p", self.base, "-m", "again")
        self.assert_relies_on(self.queue_run(again, self.base))

    def test_another_base_commit_with_the_same_tree_is_the_same_code(self):
        base = self.git("commit-tree", f"{self.base}^{{tree}}", "-m", "the same files")
        entry = self.git("commit-tree", f"{self.entry}^{{tree}}", "-p", base, "-m", "squash")
        self.assert_relies_on(self.pull_run(), event=self.group(entry, base))

    def test_a_run_that_does_not_count_hides_no_other(self):
        self.pull_run(conclusion="failure")
        self.assert_relies_on(self.pull_run())

    def test_the_checkout_of_ci_is_deep_enough(self):
        run = self.pull_run()
        clone = Path(self.repo.name, ".git/clone")
        self.git("branch", "-f", "entry", self.entry)
        self.git("clone", "-q", "--depth=2", "--branch=entry", Path(self.repo.name).as_uri(), clone)
        with self.inside(clone), patch.dict(os.environ, self.environment("merge_group", {})):
            event = self.group(self.entry, self.base)
            with patch("urllib.request.urlopen", side_effect=self.urlopen):
                self.assertEqual(ci_tested.find(event, WEB_JOBS, os.environ), run["id"])


class OtherCode(Queue):
    def test_main_moved_since(self):
        # #1818 was first in the queue with its CI passed, and failed there, because #1851
        # had come to `main` in between.
        self.pull_run()
        self.git("checkout", "-q", "main")
        base = self.commit(**{"web/other.ts": "c\n"})
        event = self.group(self.squashed(base, self.head), base)
        self.assert_runs_everything(event=event)

    def test_the_same_files_on_another_base_are_not_the_same_change(self):
        # The base holds a part of the change already, so the trees of the commits are the
        # same and only the bases' differ.
        self.pull_run()
        self.git("checkout", "-q", "main")
        base = self.commit(**{"web/a.ts": "part\n"})
        entry = self.git("commit-tree", f"{self.entry}^{{tree}}", "-p", base, "-m", "squash")
        self.assert_runs_everything(event=self.group(entry, base))

    def test_another_entry_is_ahead(self):
        self.pull_run()
        self.git("checkout", "-q", "-B", "ahead", self.base)
        ahead = self.commit(**{"web/ahead.ts": "c\n"})
        self.queue_run(ahead, self.base, number=NUMBER - 1)
        event = self.group(self.squashed(ahead, self.head), ahead)
        self.assert_runs_everything(event=event)

    def test_the_pull_request_has_another_head(self):
        self.pull_run()
        _, _, entry = self.pull(self.base, **{"web/a.ts": "changed after the run\n"})
        self.assert_runs_everything(event=self.group(entry, self.base))


class NotTrusted(Queue):
    def test_a_run_that_did_not_pass_or_is_not_this_pull_requests(self):
        for why, changes in {
            "failed": {"conclusion": "failure"},
            "cancelled": {"conclusion": "cancelled"},
            "unfinished": {"status": "in_progress", "conclusion": None},
            "started again": {"status": "in_progress"},
            "old": {"created_at": at(timedelta(days=1, minutes=5))},
            # A run started again keeps the jobs that passed the first time.
            "old and started again": {
                "created_at": at(timedelta(days=1, minutes=5)),
                "run_started_at": at(timedelta(minutes=5)),
                "run_attempt": 2,
            },
            "another workflow": {"path": ".github/workflows/ci-installed-app.yml"},
            "a fork": {"head_repository": {"id": HOME + 1}},
            "a deleted fork": {"head_repository": None},
        }.items():
            with self.subTest(why=why):
                self.runs.clear()
                self.pull_run(**changes)
                self.assert_runs_everything()

    def test_another_pull_request_with_the_same_code(self):
        call = {"path": f"{CALLED}@{self.merge}", "sha": self.merge, "ref": "refs/pull/35/merge"}
        self.pull_run(referenced_workflows=[call])
        self.queue_run(self.entry, self.base, number=35)
        self.assert_runs_everything()

    def test_another_event_is_not_asked_for_and_not_taken(self):
        self.pull_run()
        for run in self.runs:
            run["event"] = "workflow_dispatch"
        self.assert_runs_everything(
            urlopen=lambda request, *, timeout: contextlib.nullcontext(
                io.StringIO(json.dumps({"workflow_runs": self.runs}))
            )
        )

    def test_a_record_a_pull_requests_own_ci_yml_could_have_made(self):
        # The run is of an earlier push, whose ci.yml passes whatever it holds and names the
        # merge commit of the next push. Each case is wrong in one thing alone.
        good = {"path": f"{CALLED}@{self.merge}", "sha": self.merge, "ref": MERGE_REF}
        elsewhere = f"other/tern/.github/workflows/ci-macos.yml@{self.merge}"
        for why, head, call in (
            ("the push that ran is another one", self.base, good),
            # `uses: ...@<sha>`, which GitHub lists without a ref.
            ("named by its commit", self.head, {"path": good["path"], "sha": self.merge}),
            ("named by a branch", self.head, {**good, "ref": "refs/heads/feature"}),
            # GitHub can look this name up again when the run is started again, after `main`
            # moved, so its commit need not be the one the jobs checked out.
            ("named by the merge ref", self.head, {**good, "path": f"{CALLED}@{MERGE_REF}"}),
            ("called from another repository", self.head, {**good, "path": elsewhere}),
        ):
            with self.subTest(why=why):
                self.runs.clear()
                self.pull_run(head_sha=head, referenced_workflows=[call])
                self.assert_runs_everything()

    def test_a_record_that_is_not_there_or_not_clear(self):
        good = {"path": f"{CALLED}@{self.merge}", "sha": self.merge, "ref": MERGE_REF}
        other = {**good, "path": f"{REPOSITORY}/.github/workflows/other.yml@{self.head}"}
        for why, calls in {
            "none": [],
            "twice": [good, good],
            "another workflow only": [other],
            "with one from another commit": [good, {**other, "sha": self.head}],
            "not a commit": [{**good, "path": f"{CALLED}@main", "sha": "main"}],
        }.items():
            with self.subTest(why=why):
                self.runs.clear()
                self.pull_run(referenced_workflows=calls)
                self.assert_runs_everything()
        for why, calls in {"null": None, "no commit": [{"path": good["path"]}]}.items():
            with self.subTest(why=why):
                self.runs.clear()
                self.pull_run(referenced_workflows=calls)
                self.assert_runs_everything("what Git and GitHub say could not be read")

    def test_a_run_that_skipped_or_lacks_a_job(self):
        for why, jobs in {
            # As the run of an entry that itself relied on an earlier one: a chain of them
            # would make a result last longer than a day.
            "all skipped": [{"name": name, "conclusion": "skipped"} for name in WEB_JOBS],
            "one skipped": [
                {"name": "common-web", "conclusion": "success"},
                {"name": "common-bridge", "conclusion": "skipped"},
            ],
            "one missing": [{"name": "common-web", "conclusion": "success"}],
            "two of one name": [
                *({"name": name, "conclusion": "success"} for name in WEB_JOBS),
                {"name": "common-web", "conclusion": "failure"},
            ],
            "more than a page": [
                *({"name": name, "conclusion": "success"} for name in WEB_JOBS),
                *({"name": f"job {n}", "conclusion": "success"} for n in range(100)),
            ],
        }.items():
            with self.subTest(why=why):
                self.runs.clear()
                self.jobs[self.pull_run()["id"]] = jobs
                self.assert_runs_everything("did not run all of its jobs")


class CiItself(Queue):
    def test_a_change_to_ci_runs_everything_and_asks_nothing(self):
        for files in (
            {".github/workflows/ci.yml": "on: push\n"},
            {"scripts/check.py": "2\n"},
            {"scripts/new/한글.sh": "true\n"},
        ):
            with self.subTest(files=files):
                self.runs.clear()
                pulled = self.pull(self.base, **{"web/a.ts": "b\n"}, **files)
                self.head, self.merge, self.entry = pulled
                self.pull_run()
                with patch.object(ci_changes, "graph_reader", lambda: test_ci_changes.fake_graph):
                    self.assert_runs_everything("it changes CI itself")
                self.assertEqual(self.asked, [])

    def test_a_file_moved_out_of_scripts_is_a_change_to_ci(self):
        self.git("checkout", "-q", "-B", "feature", self.base)
        self.git("mv", "scripts/check.py", "web/check.py")
        self.git("commit", "-q", "-m", "move")
        self.head = self.git("rev-parse", "HEAD")
        self.merge = self.merged(self.base, self.head)
        self.entry = self.squashed(self.base, self.head)
        self.pull_run()
        self.assert_runs_everything("it changes CI itself")

    def test_a_list_the_checks_read_is_not_ci(self):
        pulled = self.pull(self.base, **{"web/a.ts": "b\n", "scripts/sizes-allowed.txt": "1\n"})
        self.head, self.merge, self.entry = pulled
        run = self.pull_run()
        self.jobs[run["id"]].append({"name": "common-lint", "conclusion": "success"})
        self.assert_relies_on(run)


class Unanswered(Queue):
    def setUp(self):
        super().setUp()
        self.pull_run()

    def test_an_error_of_githubs_runs_everything_and_is_not_repeated(self):
        def refused(request, *, timeout):
            raise urllib.error.HTTPError(request.full_url, 503, "secret", None, None)

        def unreachable(request, *, timeout):
            raise urllib.error.URLError("secret")

        def nonsense(request, *, timeout):
            return contextlib.nullcontext(io.StringIO("<html>secret"))

        def wrong(request, *, timeout):
            answer = {"workflow_runs": [{**self.runs[0], "created_at": "secret"}]}
            return contextlib.nullcontext(io.StringIO(json.dumps(answer)))

        for why, urlopen in (
            ("HTTP 503", refused),
            ("could not be read (URLError)", unreachable),
            ("could not be read (JSONDecodeError)", nonsense),
            ("could not be read (ValueError)", wrong),
        ):
            with self.subTest(why=why):
                self.assert_runs_everything(why, urlopen=urlopen)

    def test_an_answer_that_never_comes_is_not_waited_for(self):
        # Looking up an address does not end at the request's own time limit, so the limit
        # here is one this request knows nothing of.
        released = threading.Event()
        self.addCleanup(released.set)

        def stuck(request, *, timeout):
            released.wait()
            raise TimeoutError

        # Git has answered already, so that the time runs out on the request.
        with self.inside():
            group = self.group(self.entry, self.base)["merge_group"]
            entry = ci_tested.Entry(group, lambda: 60)
        within = ci_tested.within
        with (
            patch.object(ci_tested, "Entry", lambda group, left: entry),
            patch.object(ci_tested, "within", lambda _, work: within(0.05, work)),
        ):
            self.assert_runs_everything("took over 8 seconds", urlopen=stuck)

    def test_git_that_hangs_is_not_waited_for(self):
        env = self.environment("merge_group", {})
        given = []

        def hangs(args, *, timeout, **how):
            given.append(timeout)
            raise subprocess.TimeoutExpired(args, timeout)

        def hangs_at_diff(args, *, run=subprocess.run, **how):
            return hangs(args, **how) if args[1] == "diff" else run(args, **how)

        for run in (hangs, hangs_at_diff):
            with self.subTest(run=run.__name__), self.inside(), patch("subprocess.run", run):
                with self.assertRaisesRegex(ci_tested.Doubt, "took over 8 seconds"):
                    ci_tested.find(self.group(self.entry, self.base), WEB_JOBS, env)
        self.assertEqual(len(given), 2)
        self.assertLessEqual(max(given), ci_tested.SECONDS)
        self.assertEqual(self.asked, [])

    def test_all_requests_share_one_limit(self):
        self.select()
        self.assertGreaterEqual(len(self.timeouts), 3)
        self.assertLessEqual(self.timeouts[0], ci_tested.SECONDS)
        self.assertEqual(self.timeouts, sorted(self.timeouts, reverse=True))
        with self.assertRaises(TimeoutError):
            ci_tested.within(0, lambda left: left())

    def test_a_request_left_behind_does_not_keep_the_step_from_ending(self):
        code = (
            "import ci_tested, threading\n"
            "try:\n"
            "    ci_tested.within(0.05, lambda left: threading.Event().wait())\n"
            "except TimeoutError:\n"
            "    print('late')\n"
        )
        ended = subprocess.run(
            [sys.executable, "-B", "-c", code], cwd=Path(ci_tested.__file__).parent,
            capture_output=True, text=True, timeout=60, check=True,
        )
        self.assertEqual(ended.stdout.strip(), "late")

    def test_no_token_runs_everything(self):
        self.assert_runs_everything("there is no token", GITHUB_TOKEN="")
        self.assertEqual(self.asked, [])

    def test_a_checkout_without_the_base_runs_everything(self):
        clone = Path(self.repo.name, ".git/clone")
        self.git("branch", "-f", "entry", self.entry)
        self.git("clone", "-q", "--depth=1", "--branch=entry", Path(self.repo.name).as_uri(), clone)
        env = self.environment("merge_group", {})
        with self.inside(clone), self.assertRaisesRegex(ci_tested.Doubt, "Git could not read"):
            ci_tested.find(self.group(self.entry, self.base), WEB_JOBS, env)

    def test_an_entry_that_is_not_as_the_queue_makes_it_runs_everything(self):
        env = self.environment("merge_group", {})
        good = self.group(self.entry, self.base)["merge_group"]
        for changes in (
            {"base_sha": self.head},
            {"head_ref": "refs/heads/feature"},
            {"head_ref": f"refs/heads/gh-readonly-queue/main/pr-{NUMBER}-{self.head}"},
        ):
            with self.subTest(changes=changes), self.inside():
                with self.assertRaisesRegex(ci_tested.Doubt, "the commit its branch names"):
                    ci_tested.find({"merge_group": {**good, **changes}}, WEB_JOBS, env)

    def test_a_summary_that_cannot_be_written_fails_nothing(self):
        missing = str(Path(self.repo.name, "missing/summary.md"))
        self.assertEqual(self.select(GITHUB_STEP_SUMMARY=missing)["web"], "false")
        self.assertIn("could not be written", self.log.getvalue())


class OtherEvents(Queue):
    def test_a_pull_request_and_a_push_ask_nothing(self):
        self.pull_run()
        self.git("checkout", "-q", self.merge)
        self.assertEqual(self.select("pull_request", {"number": NUMBER})["web"], "true")
        with patch.object(ci_changes, "graph_reader", lambda: test_ci_changes.fake_graph):
            self.assertEqual(self.select("push", {"after": self.merge})["web"], "true")
        self.assertEqual(self.asked, [])

    def test_an_entry_that_needs_no_job_asks_nothing(self):
        self.head, self.merge, self.entry = self.pull(self.base, **{"docs/a.md": "text\n"})
        self.assertEqual(set(self.select().values()), {"false", ""})
        self.assertEqual(self.asked, [])
        self.assertFalse(self.summary.exists())


class Workflow(unittest.TestCase):
    def test_ci_calls_the_workflow_that_records_the_commit_from_its_own(self):
        # Without this call, or with a ref in it, GitHub's record of a run no longer names the
        # commit it tested, and every entry quietly runs everything again.
        root = Path(__file__).parents[1]
        text = (root / ci_tested.WORKFLOW).read_text(encoding="utf-8")
        self.assertRegex(text, rf"(?m)^    uses: \./{re.escape(ci_tested.CALLED)}$")


if __name__ == "__main__":
    unittest.main()
