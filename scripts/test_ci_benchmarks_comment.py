"""Tests for scripts/ci-benchmarks-comment.py: what it writes on a pull request with the
`benchmark` label, what it refuses of what the pull request's own run handed over, and when
it writes nothing. And for repo-benchmark-comment.yml, which runs it: that it runs `main`'s
code alone. GitHub's answers are stand-ins.

usage: python3 scripts/test_ci_benchmarks_comment.py
"""

import contextlib
import io
import json
import os
import re
import runpy
import tempfile
import unittest
import zipfile
from pathlib import Path
from unittest import mock
from urllib.error import HTTPError
from urllib.request import HTTPRedirectHandler

SCRIPTS = Path(__file__).resolve().parent
COMMENT = runpy.run_path(str(SCRIPTS / "ci-benchmarks-comment.py"))
Unusable = COMMENT["Unusable"]
API = "https://api.github.com/repos/example/tern/"
HEAD = "c" * 40
RUN = 56
NAMES = [
    f"{prefix}{system}" for prefix in COMMENT["PARTS"].values() for system in COMMENT["SYSTEMS"]
]


def count(before=1_000, after=1_000, workload="shell-stream/envelope/allocations", **fields):
    assessment = "the same" if after == before else "more" if after > before else "fewer"
    return {
        "benchmark": "tern-protocol/decode",
        "workload": workload,
        "table": "Allocations",
        "reference": before,
        "candidate": after,
        "noise": 0,
        "assessment": assessment,
        **fields,
    }


def time(before=1_000, after=1_000, assessment="within noise", **fields):
    kind = {"workload": "shell-stream/envelope", "table": "Time", "noise": 15}
    return {**count(before, after), **kind, "assessment": assessment, **fields}


def kept(*rows, **fields):
    """What a job hands over, as bytes."""
    return json.dumps({"format": 1, "changes": rows, "not_compared": [], **fields}).encode()


def packed(text, name="changes.json", **more):
    archive = io.BytesIO()
    with zipfile.ZipFile(archive, "w", zipfile.ZIP_DEFLATED) as file:
        file.writestr(name, text)
        for other, content in more.items():
            file.writestr(other, content)
    return archive.getvalue()


def tried(system, number, part="compare", **fields):
    """A try GitHub cancelled before a runner took it."""
    identity = 70 + number
    return {
        "id": identity,
        "name": f"benchmarks / {part} ({system}) / try {number}",
        "status": "completed",
        "conclusion": "cancelled",
        "runner_id": 0,
        "runner_name": "",
        "steps": [],
        "check_run_url": f"{API}check-runs/{identity}",
        **fields,
    }


class GitHub:
    """A repository with one pull request, whose run handed over `results` by the name of
    each artifact."""

    def __init__(self, results, conclusion="success", jobs=(), comments=()):
        self.run = {
            "id": RUN,
            "html_url": f"https://github.com/example/tern/actions/runs/{RUN}",
            "head_sha": HEAD,
            "head_branch": "feat/faster",
            "head_repository": {"id": 3, "owner": {"login": "someone"}},
            "conclusion": conclusion,
        }
        self.pull = {
            "number": 7,
            "state": "open",
            "head": {"sha": HEAD},
            "labels": [{"name": "benchmark"}],
        }
        self.packed = dict(enumerate(results.values(), 1))
        self.artifacts = [
            {"id": number, "name": name, "expired": False, "size_in_bytes": len(content)}
            for number, (name, content) in enumerate(results.items(), 1)
        ]
        self.jobs, self.comments, self.annotations = list(jobs), list(comments), []
        self.runs = [self.run]
        self.written = []

    def answer(self, request, timeout):
        path = request.full_url.removeprefix(API)
        if request.get_method() != "GET":
            self.written.append((request.get_method(), path, json.loads(request.data)["body"]))
            return contextlib.nullcontext(io.BytesIO(b"{}"))
        artifact = re.fullmatch(r"actions/artifacts/(\d+)/zip", path)
        if artifact:
            return contextlib.nullcontext(io.BytesIO(self.packed[int(artifact[1])]))
        page = re.fullmatch(r"issues/7/comments\?per_page=100&page=(\d+)", path)
        if page:
            start = (int(page[1]) - 1) * 100
            return self.said(self.comments[start : start + 100])
        head = "someone%3Afeat%2Ffaster"
        return self.said(
            {
                f"pulls?state=all&base=main&head={head}&per_page=100": [self.pull],
                f"actions/runs/{RUN}/artifacts?per_page=100": {"artifacts": self.artifacts},
                f"actions/runs/{RUN}/jobs?per_page=100": {"jobs": self.jobs},
                f"actions/workflows/ci-benchmark-label.yml/runs?head_sha={HEAD}&per_page=100": {
                    "workflow_runs": self.runs
                },
                **{f"check-runs/{job['id']}/annotations?per_page=100": self.annotations
                   for job in self.jobs},
            }[path]
        )

    def said(self, answer):
        return contextlib.nullcontext(io.StringIO(json.dumps(answer)))


class Script(unittest.TestCase):
    def run_script(self, github):
        """The exit code and what the script printed."""
        with tempfile.TemporaryDirectory() as folder, contextlib.ExitStack() as patches:
            event = Path(folder, "event.json")
            event.write_text(json.dumps({"workflow_run": github.run}), encoding="utf-8")
            env = {
                "GITHUB_REPOSITORY": "example/tern",
                "GITHUB_TOKEN": "a-token",
                "GITHUB_EVENT_PATH": str(event),
            }
            patches.enter_context(mock.patch.dict(os.environ, env))
            patches.enter_context(mock.patch("urllib.request.urlopen", side_effect=github.answer))
            self.slept = patches.enter_context(mock.patch("time.sleep"))
            printed = patches.enter_context(contextlib.redirect_stdout(io.StringIO()))
            return COMMENT["main"](), printed.getvalue()

    def written(self, github):
        """The one comment the script wrote anew."""
        code, printed = self.run_script(github)
        self.assertEqual(code, 0, printed)
        [(method, path, body)] = github.written
        self.assertEqual((method, path), ("POST", "issues/7/comments"))
        return body

    def everywhere(self, *rows, **others):
        """The same rows from every job, but for those named by their artifact."""
        return {name: others.get(name, packed(kept(*rows))) for name in NAMES}


class Comments(Script):
    def test_one_more_allocation_is_a_warning(self):
        results = self.everywhere(count(), time())
        results["benchmark-changes-Windows"] = packed(kept(count(after=1_001), time()))
        body = self.written(GitHub(results))
        self.assertIn("> **1 count rose**, on Windows.", body)
        self.assertIn(
            "\n| Windows | `tern-protocol/decode` | `shell-stream/envelope/allocations` "
            "| Allocations | 1,000 | 1,001 | +1 (+0.1%) |\n",
            body,
        )
        self.assertIn("\n| Windows | 1 **rose** | 1 within noise |", body)
        self.assertIn("\n| Linux | 1 the same | 1 within noise |", body)
        self.assertNotIn("no result", body.lower())

    def test_slower_times_and_more_memory_alone_are_none(self):
        memory = time(after=9_000, assessment="more", table="Memory", workload="idle/app")
        slow = time(after=3_000, assessment="slower")
        body = self.written(GitHub(self.everywhere(count(), slow, memory)))
        self.assertNotIn("WARNING", body)
        self.assertIn("No count that was compared rose on macOS, Linux and Windows.\n", body)
        top, folded = body.split("<details>", 1)
        self.assertNotIn("+200.0%", top)
        self.assertIn("| 1.00 us | 3.00 us | +2.00 us (+200.0%) | 1.5% | slower |", folded)

    def test_a_count_that_was_not_settled_does_not_pass_for_one_that_did_not_rise(self):
        unsure = count(after=1_001, assessment="needs a second run")
        body = self.written(GitHub(self.everywhere(unsure)))
        self.assertIn("rose on macOS, Linux and Windows. For 3 it cannot be told.", body)

    def test_a_system_without_a_runner_has_no_result_and_the_others_do(self):
        results = self.everywhere(count(), time())
        del results["benchmark-changes-macOS"], results["benchmark-changes-desktop-macOS"]
        # The desktop's second try got its runner, and failed.
        failed = tried("macOS", 2, "desktop", id=82, conclusion="failure", runner_id=9)
        jobs = [
            tried("macOS", 1), tried("macOS", 2), tried("macOS", 3),
            tried("macOS", 1, "desktop"), failed,
            tried("macOS", 3, "desktop", conclusion="skipped"),
        ]
        github = GitHub(results, "failure", jobs)
        said = COMMENT["missing_runner"].NOT_ACQUIRED
        github.annotations = [{"path": ".github", "annotation_level": "failure", "message": said}]
        body = self.written(github)
        self.assertIn(
            "\n| macOS | **no result**: GitHub had no runner for it "
            "| **no result**: GitHub had no runner for it "
            "| **no result**: nothing could be compared |\n",
            body,
        )
        self.assertIn("No count that was compared rose on Linux and Windows.\n", body)
        self.assertIn("**No result** does not say that nothing changed.", body)
        self.assertIn(f"`gh run rerun {RUN} --failed`", body)

    def test_a_run_dropped_from_the_line_says_that_it_measured_nothing(self):
        body = self.written(GitHub({}, "cancelled"))
        self.assertIn("**Nothing was measured, or nothing could be compared.**", body)
        self.assertEqual(body.count("**no result**: the run was cancelled before it ended"), 9)
        self.assertIn(f"`gh run rerun {RUN}`", body)
        self.assertNotIn("rose", body)

    def test_what_was_not_compared_is_named(self):
        results = self.everywhere(count())
        names = [f"tern/scrolling pages/{number}" for number in range(12)]
        results["benchmark-changes-desktop-Linux"] = packed(kept(time(), not_compared=names))
        body = self.written(GitHub(results))
        self.assertIn("\nNot compared on Linux: `tern/scrolling pages/0`, ", body)
        self.assertIn("`tern/scrolling pages/9` and 2 more. The run says why.\n", body)

    def test_many_counts_that_rose_are_cut_for_each_system(self):
        rows = [count(after=1_001, workload=f"w-{number}") for number in range(13)]
        body = self.written(GitHub(self.everywhere(*rows)))
        self.assertIn("> **39 counts rose**, on macOS, Linux and Windows.", body)
        self.assertEqual(body.count("| and 3 more |"), 3)

    def test_a_comment_too_long_for_github_leaves_the_times_to_the_run(self):
        rows = [time(workload=f"w-{number}") for number in range(300)]
        body = self.written(GitHub(self.everywhere(count(after=1_001), *rows)))
        self.assertLess(len(body), 65_536)
        self.assertIn("**3 counts rose**", body)
        self.assertNotIn("<details>", body)
        self.assertIn("The run has them.", body)

    def test_a_run_started_again_counts_what_it_handed_over_last(self):
        github = GitHub(self.everywhere(count()))
        name = "benchmark-changes-Linux"
        for number, content in ((90, kept(count(after=2_000))), (89, kept(count(after=5)))):
            github.packed[number] = packed(content)
            github.artifacts.append(
                {"id": number, "name": name, "expired": False, "size_in_bytes": 500}
            )
        self.assertIn("| 1,000 | 2,000 |", self.written(github))


class Refusals(Script):
    """What a pull request's own run may hand over instead of its numbers."""

    def refused(self, content, reason, **artifact):
        """Checks that Linux then counts as without a result, that nothing of the content is
        in the comment, and that the others are."""
        name = "benchmark-changes-Linux"
        github = GitHub(self.everywhere(count(), **{name: content}))
        github.artifacts[NAMES.index(name)].update(artifact)
        body = self.written(github)
        self.assertIn(f"\n| Linux | **no result**: {reason} |", body)
        self.assertIn("rose on macOS and Windows.\n", body)
        self.assertNotRegex(body, r"@|evil|<img|\[x\]")

    def test_text_that_is_no_name_is_refused(self):
        for text in (
            "@someone",
            "`x` evil",
            "[x](https://evil.example)",
            "<img src=x>",
            "a | b",
            "two\nlines",
            "",
            "x" * 200,
            7,
            None,
            ["x"],
        ):
            for field in ("benchmark", "workload"):
                with self.subTest(text, field=field):
                    self.refused(
                        packed(kept(count(**{field: text}))), "a name it handed over is none"
                    )
            with self.subTest(text, field="not_compared"):
                self.refused(
                    packed(kept(count(), not_compared=[text])), "a name it handed over is none"
                )

    def test_numbers_that_are_none_are_refused(self):
        for value in ("5", True, None, -1, 10**400, float("nan"), float("inf"), [1]):
            for field in ("reference", "candidate", "noise"):
                with self.subTest(value, field=field):
                    row = {**count(), field: value}
                    self.refused(packed(kept(row)), "a number it handed over is none")

    def test_rows_of_another_shape_are_refused(self):
        gone = count()
        del gone["noise"]
        for row in (gone, count(link="evil"), [], "evil", None):
            with self.subTest(row):
                self.refused(packed(kept(row)), "a row it handed over is none")
        self.refused(
            packed(kept(count(table="evil"))), "it handed over a table that does not exist"
        )
        for assessment in ("evil", "slower", "**more**", ["more"], {}):
            with self.subTest(assessment):
                self.refused(
                    packed(kept(count(assessment=assessment))),
                    "it handed over an assessment that does not exist",
                )

    def test_a_row_whose_words_and_numbers_differ_is_refused(self):
        said = "a row it handed over contradicts itself"
        self.refused(packed(kept(count(after=1_001, assessment="the same"))), said)
        self.refused(packed(kept(count(after=999, assessment="more"))), said)
        self.refused(packed(kept(time(after=1_001, assessment="faster"))), said)

    def test_a_document_of_another_shape_is_refused(self):
        for content in (b"", b"{", b"\xff", b"[" * 100_000):
            with self.subTest(content[:9]):
                self.refused(packed(content), "what it handed over is not JSON")
        for content in (b"[]", kept(count(), format=2)):
            with self.subTest(content[:9]):
                self.refused(packed(content), "what it handed over has another format")
        for content in (kept(), kept(count(), not_compared=None), b'{"format": 1}'):
            with self.subTest(content[:9]):
                self.refused(packed(content), "what it handed over has no numbers")

    def test_what_is_too_large_is_refused(self):
        said = "what it handed over is too large"
        self.refused(packed(kept(*[count()] * 1_001)), said)
        # It says that it is small, and is not once it is unpacked.
        self.refused(packed(b" " * (COMMENT["MOST_BYTES"] + 1)), said)
        # GitHub's own size, before anything is read, and the bytes that came.
        self.refused(b"", said, size_in_bytes=COMMENT["MOST_PACKED"] + 1)
        self.refused(b"x" * (COMMENT["MOST_PACKED"] + 1), said, size_in_bytes=5)

    def test_a_broken_archive_or_another_file_is_refused(self):
        whole = packed(kept(count()))
        for content in (b"", b"evil", whole[:40], whole.replace(b"\x50\x4b\x03\x04", b"evil")):
            with self.subTest(content[:9]):
                self.refused(content, "what it handed over cannot be unpacked")
        said = "what it handed over is not the one file it should be"
        self.refused(packed(kept(count()), name="../changes.json"), said)
        self.refused(packed(kept(count()), more="evil"), said)

    def test_every_table_and_word_of_a_report_is_known(self):
        report = COMMENT["benchmark_report"]
        benchmark = report.benchmark
        measures = {"bytes": (benchmark.ALLOCATED, benchmark.ANSWER, "physical footprint")}
        tables = {True: {}, False: {}}
        for unit in benchmark.UNITS:
            for measure in measures.get(unit, (None,)):
                work = {"unit": unit, "measure": measure}
                tables[benchmark.counted(work)][benchmark.title(work)] = unit
        self.assertEqual((tables[True], tables[False]), (COMMENT["COUNTS"], COMMENT["OTHERS"]))
        for unit in COMMENT["COUNTS"].values():
            self.assertEqual(report.CHANGES[unit][True], "**more**")


class Writing(Script):
    def comment(self, run, login="github-actions[bot]"):
        body = f"<!-- tern-benchmarks run={run} -->\n## Benchmarks\n"
        return {"id": 1000 + run, "body": body, "user": {"login": login}}

    def silent(self, github, said):
        code, printed = self.run_script(github)
        self.assertEqual((code, github.written), (0, []))
        self.assertIn(said, printed)

    def test_the_one_comment_is_updated(self):
        others = [{"id": number, "body": None, "user": None} for number in range(100)]
        for run in (RUN - 1, RUN):
            with self.subTest(run):
                github = GitHub(self.everywhere(count()), comments=[*others, self.comment(run)])
                self.assertEqual(self.run_script(github)[0], 0)
                [(method, path, body)] = github.written
                self.assertEqual((method, path), ("PATCH", f"issues/comments/{1000 + run}"))
                self.assertTrue(body.startswith(f"<!-- tern-benchmarks run={RUN} -->\n"))

    def test_a_comment_of_anyone_else_is_left_alone(self):
        github = GitHub(self.everywhere(count()), comments=[self.comment(RUN, "someone")])
        self.written(github)

    def test_a_newer_runs_comment_stays(self):
        github = GitHub(self.everywhere(count()), comments=[self.comment(RUN + 1)])
        self.silent(github, "already wrote the comment")

    def test_nothing_is_said_once_the_label_is_off(self):
        github = GitHub({}, "cancelled")
        github.pull["labels"] = [{"name": "another"}]
        self.silent(github, "no longer has the label")

    def test_nothing_is_said_of_a_run_that_a_newer_one_replaced(self):
        pushed = GitHub({}, "cancelled")
        pushed.pull["head"]["sha"] = "d" * 40
        self.silent(pushed, "replaced this one")
        again = GitHub({}, "cancelled")
        again.runs.append({**again.run, "id": RUN + 1, "conclusion": None})
        self.silent(again, "replaced this one")
        # Another label starts a run that is skipped, which replaces nothing. Nor does the
        # run of another pull request at the same commit.
        for other in (
            {"conclusion": "skipped"},
            {"conclusion": None, "head_branch": "feat/same"},
            {"conclusion": None, "head_repository": {"id": 4}},
        ):
            with self.subTest(other):
                again = GitHub({}, "cancelled")
                again.runs.append({**again.run, "id": RUN + 1, **other})
                self.written(again)

    def test_a_run_that_ended_as_a_push_came_still_reports(self):
        github = GitHub(self.everywhere(count()))
        github.pull["head"]["sha"] = "d" * 40
        self.assertIn(f"{HEAD} merged into `main`", self.written(github))

    def test_a_fork_that_is_gone_gets_no_comment(self):
        github = GitHub({})
        github.run["head_repository"] = None
        self.silent(github, "No pull request into main")

    def test_an_answer_github_refuses_fails_with_what_to_do(self):
        github = GitHub(self.everywhere(count()))
        refused = HTTPError(API, 502, "Bad Gateway", None, None)
        github.answer = mock.Mock(side_effect=refused)
        code, printed = self.run_script(github)
        self.assertEqual(code, 1)
        self.assertRegex(printed, r"(?m)^::error .*Bad Gateway.*Start this job again")
        self.assertEqual(self.slept.mock_calls, [mock.call(10), mock.call(60)])

    def test_a_failure_that_passes_leaves_one_comment(self):
        # GitHub writes the comment, and its answer is lost.
        github = GitHub(self.everywhere(count()))
        answer = github.answer

        def once(request, timeout):
            said = answer(request, timeout)
            if request.get_method() == "POST":
                github.comments.append(self.comment(RUN))
                raise HTTPError(API, 502, "Bad Gateway", None, None)
            return said

        github.answer = once
        self.assertEqual(self.run_script(github)[0], 0)
        self.assertEqual([method for method, _, _ in github.written], ["POST", "PATCH"])

    def test_the_token_stays_with_github_when_an_artifact_is_elsewhere(self):
        seen = []

        def answer(request, timeout):
            seen.append(request)
            return contextlib.nullcontext(io.BytesIO(b"packed"))

        with mock.patch("urllib.request.urlopen", side_effect=answer):
            COMMENT["GitHub"]("example/tern", "a-token").download({"id": 1, "size_in_bytes": 6})
        [request] = seen
        self.assertEqual(request.get_header("Authorization"), "Bearer a-token")
        elsewhere = HTTPRedirectHandler().redirect_request(
            request, None, 302, "Found", {}, "https://store.example/1"
        )
        self.assertFalse(elsewhere.has_header("Authorization"))


class Workflow(unittest.TestCase):
    FOLDER = SCRIPTS.parent / ".github" / "workflows"
    TEXT = (FOLDER / "repo-benchmark-comment.yml").read_text(encoding="utf-8")

    def test_it_starts_when_the_labels_benchmarks_ended(self):
        name = re.search(r'^    workflows: \["(.*)"\]$', self.TEXT, flags=re.MULTILINE)[1]
        label = (self.FOLDER / COMMENT["WORKFLOW"]).read_text(encoding="utf-8")
        self.assertIn(f'name: "{name}"\n', label)
        self.assertIn("    types: [completed]\n", self.TEXT)

    def test_it_runs_the_code_of_main_alone(self):
        steps = self.TEXT.split("    steps:\n")[1]
        self.assertEqual(re.findall(r"uses: (\S+)@", steps), ["actions/checkout"])
        self.assertNotIn("ref:", steps)
        self.assertIn("persist-credentials: false", steps)
        self.assertEqual(
            re.findall(r"run: (.*)", steps), ["python3 -I scripts/ci-benchmarks-comment.py"]
        )
        # The branch's name is the pull request's own text, and no step may hold it.
        self.assertNotIn("github.event", steps)

    def test_commenting_is_all_it_can_write(self):
        self.assertEqual(re.findall(r"^ +([\w-]+): write$", self.TEXT, re.MULTILINE), ["pull-requests"])
        self.assertIn("\npermissions: {}\n", self.TEXT)


if __name__ == "__main__":
    unittest.main()
