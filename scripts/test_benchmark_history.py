"""Tests for scripts/benchmark_history.py: what it measures when, what it keeps of the results,
and which count it opens an issue for. Each runs days of a small repository through `plan` and
`record`. The results are written here, and GitHub's answers are stand-ins. And for
ci-benchmark-history.yml, which runs it: what may write.

usage: python3 scripts/test_benchmark_history.py
"""

import contextlib
import io
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock
from urllib.error import HTTPError

SCRIPTS = Path(__file__).resolve().parent
sys.path.insert(0, str(SCRIPTS))

import benchmark_history as script  # noqa: E402
import benchmark_history_pages as pages  # noqa: E402
import benchmark_history_state as state  # noqa: E402
import missing_runner  # noqa: E402

BENCHMARK = "tern-protocol/decode"
TIME = f"{BENCHMARK} shell-stream/envelope"
COUNT = f"{TIME}/allocations"
APP = "tern/startup fresh/first-frame"
REPOSITORY = "example/tern"
EVERY = [(system, part) for system in state.SYSTEMS for part in state.PARTS]
IMAGES = {"macOS": "macos26 1.1", "Linux": "ubuntu24 1.1", "Windows": "win25 1.1"}


def workload(identity, samples, **fields):
    return {
        "id": identity,
        "version": 1,
        "fixture": "shell-stream.jsonl",
        "fixture_sha256": "0" * 64,
        "counts": {"frames": 4},
        "unit": "ns",
        "warm_up": 1,
        "passes": 1,
        "samples": samples,
        **fields,
    }


class Machine:
    """What a build measures on a runner, which the tests change for a commit or a system."""

    def __init__(self):
        self.count = {}  # By commit, or by system and commit. 100 otherwise.
        self.time = {}
        self.rustc = {}
        self.version = {}
        self.images = dict(IMAGES)
        self.without = set()  # Commits whose second turn has no count.

    def turn(self, system, part, commit, turn):
        known = self.count
        count = known.get((system, commit), known.get(commit, 100))
        time = self.time.get(commit, 1_000)
        steady = [time * 0.99, time, time * 1.01]
        if part == state.DESKTOP:
            name, workloads = "tern/startup", [workload("fresh/first-frame", steady)]
        else:
            name = BENCHMARK
            counted = workload(
                "shell-stream/envelope/allocations",
                [count] * 3 if type(count) is int else list(count),
                unit="allocations",
                version=self.version.get(commit, 1),
            )
            workloads = [workload("shell-stream/envelope", steady), counted]
        invalid = []
        if commit in self.without and turn == 2 and part == state.COMPARE:
            invalid = [{"benchmark": name, "workload": workloads.pop()["id"], "reason": "it broke"}]
        return {
            "format": 1,
            "metadata": {
                "commit": commit,
                "uncommitted_changes": False,
                "rustc": self.rustc.get(commit, "rustc 1.99.0"),
                "compiler_flags": "",
                "node": "v26.13.1",
                "os": f"{system} 1",
                "arch": "x86_64",
                "cpu": "A CPU",
                "cores": 4,
                "runner_image": self.images[system],
            },
            "benchmarks": [
                {
                    "format": 1,
                    "benchmark": name,
                    "version": 1,
                    "workloads": workloads,
                    "profile": {"name": "bench"},
                }
            ],
            "invalid": invalid,
        }


class GitHub:
    """The repository's releases, issues and the jobs of the run at hand."""

    def __init__(self):
        self.latest = "v1.20270101.0"
        self.releases = {self.latest}
        self.issues, self.jobs, self.sent = {}, [], []
        self.refuses = self.silent = False

    def get(self, path):
        if self.silent:
            raise OSError("no answer")
        if path == "releases/latest":
            return {"tag_name": self.latest}
        if path.startswith("releases/tags/"):
            if path.split("/")[-1] not in self.releases:
                raise HTTPError(path, 404, "Not Found", None, io.BytesIO())
            return {"tag_name": path.split("/")[-1]}
        if path.startswith("issues?creator=github-actions%5Bbot%5D&state=all"):
            return [{"number": number, "body": body} for number, (_, body) in self.issues.items()]
        if re.fullmatch(r"actions/runs/\d+/attempts/1/jobs\?per_page=100", path):
            return {"jobs": self.jobs}
        if re.fullmatch(r"check-runs/\d+/annotations\?per_page=100", path):
            said = missing_runner.NOT_ACQUIRED
            return [{"annotation_level": "failure", "path": ".github", "message": said}]
        raise AssertionError(f"nothing is asked of {path}")

    def send(self, method, path, body):
        if self.refuses:
            raise HTTPError(path, 403, "Forbidden", None, io.BytesIO())
        self.sent.append((method, path))
        if method == "POST":
            number = 500 + len(self.issues)
            self.issues[number] = (body["title"], body["body"])
            self.labels = body["labels"]
            return {"number": number}
        number = int(path.split("/")[1])
        self.issues[number] = (self.issues[number][0], body["body"])
        return {"number": number}


class Memory(script.Store):
    """The ref without git, which most tests are not about. Commits of `main` are git's."""

    def __init__(self, root):
        super().__init__(root)
        self.trees, self.at = {None: {}}, None

    def tip(self):
        return self.at

    def reader(self, tip):
        return self.trees[tip].get

    def push(self, tip, files, message):
        if tip != self.at:
            return None
        self.at = f"{len(self.trees):040}"
        self.trees[self.at] = {**self.trees[tip], **files}
        return self.at


def job(system, part, identity, ran):
    """The one try of a leg, which GitHub had no runner for unless it `ran`."""
    return {
        "id": identity,
        "name": f"measure / {part} ({system}) / try 3",
        "status": "completed",
        "conclusion": "failure" if ran else "cancelled",
        "runner_id": 5 if ran else 0,
        "runner_name": "a runner" if ran else "",
        "steps": [],
        "check_run_url": f"https://api.github.com/repos/{REPOSITORY}/check-runs/{identity}",
    }


class Days(unittest.TestCase):
    """A repository whose `main` starts at a release, and the days after it."""

    STORE = Memory

    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.scratch = Path(scratch.name)
        clean = {name: value for name, value in os.environ.items() if not name.startswith("GIT_")}
        clean.update(HOME=scratch.name, GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL=os.devnull)
        for role in ("AUTHOR", "COMMITTER"):
            clean[f"GIT_{role}_NAME"] = "Someone"
            clean[f"GIT_{role}_EMAIL"] = "someone@example.com"
        for patched in (
            mock.patch.dict(os.environ, clean, clear=True),
            mock.patch.object(script.time, "sleep"),
        ):
            patched.start()
            self.addCleanup(patched.stop)
        self.git("init", "--quiet", "--initial-branch=main", "work", at=self.scratch)
        self.store = self.STORE(root=str(self.scratch / "work"))
        self.machine, self.github = Machine(), GitHub()
        self.date, self.number = 1, 0
        self.release = self.commit()
        self.git("tag", "v1.20270101.0")

    def git(self, *args, at=None):
        done = subprocess.run(
            ["git", *args],
            cwd=at or self.scratch / "work",
            capture_output=True,
            text=True,
            check=True,
        )
        return done.stdout.strip()

    def commit(self, **measured):
        """A commit on `main`, and what it measures where that is not what every one does."""
        self.git("commit", "--quiet", "--allow-empty", "-m", "a change")
        made = self.git("rev-parse", "HEAD")
        for field, value in measured.items():
            getattr(self.machine, field)[made] = value
        return made

    # --- A run of the workflow ----------------------------------------------

    def env(self, **more):
        self.outputs = self.scratch / "outputs"
        return {
            "GITHUB_REPOSITORY": REPOSITORY,
            "GITHUB_RUN_ID": str(self.number),
            "GITHUB_RUN_ATTEMPT": "1",
            "GITHUB_OUTPUT": str(self.outputs),
            **more,
        }

    def plan(self, **more):
        """What `plan` hands to the jobs after it, by name."""
        self.number += 1
        env = self.env(**more)
        self.outputs.write_text("")
        with mock.patch.object(script, "today", return_value=f"2027-01-{self.date:02}"):
            self.said = script.make_plan(self.store, self.github.get, env)
        lines = self.outputs.read_text().splitlines()
        return {name: json.loads(value) for name, value in (x.split("=", 1) for x in lines)}

    def record(self, planned, lost=(), broken=(), turns=4):
        """Measures what was planned and records it. GitHub has no runner for the legs in
        `lost`, the job of those in `broken` leaves nothing, and the others end after so many
        turns."""
        results = self.scratch / "results"
        shutil.rmtree(results, ignore_errors=True)
        results.mkdir()
        self.github.jobs = []
        for number, leg in enumerate(planned["legs"], 1):
            about = (leg["system"], leg["part"])
            if about in lost or about in broken:
                self.github.jobs.append(job(*about, number, ran=about in broken))
                continue
            folder = results / (script.ARTIFACTS[leg["part"]] + leg["system"]) / "results"
            folder.mkdir(parents=True)
            sides = ("reference", "candidate", "candidate", "reference")[:turns]
            for turn, side in enumerate(sides, 1):
                commit = leg["commit"] if side == "candidate" else leg["reference"]
                kept = self.machine.turn(*about, commit, turn)
                (folder / f"{turn}-{side}.json").write_text(json.dumps(kept))
        env = self.env(PLAN=json.dumps(planned))
        with contextlib.redirect_stdout(io.StringIO()) as printed:
            try:
                self.said = script.make_record(
                    self.store, self.github.get, self.github.send, str(results), env
                )
            finally:
                self.printed = printed.getvalue()

    def run_now(self, **ends):
        """One run of the workflow. Returns the legs it had."""
        found = self.plan()
        if found["due"]:
            self.record(found["plan"], **ends)
        return [(leg["system"], leg["part"], leg["purpose"]) for leg in found["plan"]["legs"]]

    def day(self, **ends):
        """The first run of the next day."""
        self.date += 1
        return self.run_now(**ends)

    # --- What it kept -------------------------------------------------------

    @property
    def history(self):
        return state.History(self.store.reader(self.store.tip()))

    @property
    def page(self):
        return self.store.reader(self.store.tip())("README.md")

    def level(self, system="Linux"):
        return self.history.system(system)["workloads"][COUNT]["level"]

    def points(self, system="Linux", part=state.COMPARE):
        return [
            (point["day"][-2:], point["outcome"]) for point in self.history.recent(system, part)
        ]


class Planning(Days):
    def test_a_day_measures_everything_against_the_release_in_one_call(self):
        head = self.commit()
        found = self.plan()
        self.assertTrue(found["due"])
        same = {"candidate": head, "reference": self.release}
        self.assertEqual(found["calls"], [{"system": "all", "desktop": "with", **same}])
        self.assertEqual(len(found["plan"]["legs"]), 6)
        self.assertEqual(found["plan"]["baseline"]["release"], "v1.20270101.0")

    def test_nothing_is_measured_until_main_changes_and_once_a_day_at_most(self):
        self.commit()
        self.assertEqual(self.run_now(), [(*leg, "day") for leg in EVERY])
        self.commit()
        self.assertEqual(self.run_now(), [])
        self.assertEqual(len(self.day()), 6)
        self.date += 1
        found = self.plan()
        self.assertEqual((found["due"], found["calls"]), (False, []))

    def test_a_system_without_a_runner_is_tried_twice_more_that_day_and_alone(self):
        lost = [("macOS", "compare"), ("macOS", "desktop")]
        head = self.commit()
        self.run_now(lost=lost)
        self.commit()  # What comes meanwhile waits for the next day.
        for _ in range(2):
            found = self.plan()
            self.assertEqual(
                found["calls"],
                [
                    {
                        "system": "macOS",
                        "desktop": "with",
                        "candidate": head,
                        "reference": self.release,
                    }
                ],
            )
            self.record(found["plan"], lost=lost)
        self.assertEqual(self.run_now(), [])
        self.assertEqual(self.points("macOS"), [("01", "missed")])
        self.assertEqual(self.points("Linux"), [("01", "measured")])
        self.assertIn("2027-01-01: no result for the app, GitHub had no runner for it", self.page)

    def test_days_without_a_runner_stay_empty_and_change_nothing_for_the_others(self):
        self.commit()
        self.run_now()
        for _ in range(3):
            self.commit()
            self.day(lost=[("macOS", "compare")])
        self.assertEqual(self.points("macOS")[1:], [(f"0{day}", "missed") for day in (2, 3, 4)])
        self.assertEqual([outcome for _, outcome in self.points("Linux")], ["measured"] * 4)
        # It is measured as soon as there is a runner, also when main did not change since.
        self.assertEqual(self.day(), [("macOS", "compare", "day")])
        self.assertEqual(self.points("macOS")[-1], ("05", "measured"))
        self.assertEqual(self.github.sent, [])

    def test_a_retry_that_gets_a_runner_fills_the_day(self):
        self.commit()
        self.run_now(lost=[("macOS", "desktop")])
        self.assertEqual(self.run_now(), [("macOS", "desktop", "day")])
        self.assertEqual(self.points("macOS", "desktop"), [("01", "measured")])

    def test_a_job_that_failed_is_not_tried_again_for_that_commit(self):
        self.commit()
        self.run_now(broken=[("Windows", "compare")])
        self.assertEqual(self.points("Windows"), [("01", "failed")])
        self.assertEqual(self.run_now(), [])
        self.assertEqual(self.day(), [])
        self.commit()
        self.assertEqual(len(self.day()), 6)

    def test_a_leg_is_tried_again_when_github_does_not_say_what_became_of_it(self):
        self.commit()
        found = self.plan()["plan"]
        with mock.patch.object(self.github, "silent", True):
            self.record(found, lost=[("macOS", "desktop")])
        self.assertIn("GitHub does not answer", self.page)
        self.assertEqual(self.run_now(), [("macOS", "desktop", "day")])

    def test_systems_that_measure_other_commits_get_a_call_each(self):
        legs = [
            {"system": system, "part": part, "commit": commit, "reference": "r"}
            for system, part, commit in (
                ("macOS", "compare", "a"),
                ("macOS", "desktop", "b"),
                ("Linux", "compare", "a"),
            )
        ]
        fields = ("system", "candidate", "desktop")
        found = [tuple(call[field] for field in fields) for call in script.calls(legs)]
        self.assertEqual(
            found, [("macOS", "a", "without"), ("Linux", "a", "without"), ("macOS", "b", "only")]
        )


class Baselines(Days):
    def test_another_release_is_accepted_with_its_reason_and_once(self):
        self.commit()
        self.run_now()
        later = self.commit()
        self.git("tag", "v1.20270109.0")
        self.github.releases.add("v1.20270109.0")
        found = self.plan(BASELINE="v1.20270109.0", REASON="the fixtures | changed\n<!-- ")
        self.assertTrue(found["due"])
        self.record(found["plan"])
        self.record(found["plan"])  # The same run, started again.
        known = [(old["release"], old["reason"]) for old in self.history.state["baselines"]]
        self.assertEqual(
            known,
            [
                ("v1.20270101.0", "it was the latest release when the history began"),
                ("v1.20270109.0", "the fixtures changed !--"),
            ],
        )
        self.assertEqual(self.history.baseline["commit"], later)
        self.assertIn("## Releases it was compared with", self.page)
        self.commit()
        self.date += 1
        self.assertEqual(self.plan()["calls"][0]["reference"], later)

    def test_the_accepted_release_is_measured_at_once_beside_the_same_commit(self):
        self.commit(count=80, time=800)
        self.run_now()
        self.git("tag", "v1.20270109.0")
        self.github.releases.add("v1.20270109.0")
        self.assertIn(f"| `{COUNT}` | 100 | 80 | -20.0% |", self.page)
        found = self.plan(BASELINE="v1.20270109.0", REASON="it is faster")
        self.assertEqual(len(found["plan"]["legs"]), 6)
        self.record(found["plan"], lost=[("macOS", "compare")])
        self.assertEqual(self.page.count("beside v1.20270109.0"), 5)
        self.assertEqual(self.page.count("beside v1.20270101.0"), 1)
        self.assertEqual(self.page.count("No count that could be compared differs"), 2)
        self.assertEqual(self.run_now(), [("macOS", "compare", "day")])
        self.assertEqual((self.run_now(), self.level()["value"]), ([], 80))

    def test_an_older_approval_that_is_run_again_does_not_come_back(self):
        self.commit()
        self.run_now()
        for release in ("v1.20270108.0", "v1.20270109.0"):
            self.commit()
            self.git("tag", release)
            self.github.releases.add(release)
        old = self.plan(BASELINE="v1.20270108.0", REASON="first")
        self.record(self.plan(BASELINE="v1.20270109.0", REASON="second")["plan"])
        self.record(old["plan"])
        self.assertEqual(self.history.baseline["release"], "v1.20270109.0")

    def test_a_newer_release_changes_nothing_by_itself(self):
        self.commit()
        self.run_now()
        self.commit()
        self.git("tag", "v1.20270109.0")
        self.github.latest = "v1.20270109.0"
        self.date += 1
        found = self.plan()
        self.assertIsNone(found["plan"]["baseline"])
        self.assertEqual(found["calls"][0]["reference"], self.release)

    def test_what_is_no_release_of_main_is_refused(self):
        self.git("checkout", "--quiet", "-b", "aside")
        self.commit()
        self.git("tag", "v1.20270108.0")
        self.git("checkout", "--quiet", "main")
        self.github.releases.add("v1.20270108.0")
        for asked, reason, said in (
            ("main", "why not", "is no release of tern"),
            ("v1.20270101.0", " ", "Say why"),
            ("v1.20270108.0", "why not", "is not on main"),
            ("v1.20270107.0", "why not", "GitHub does not answer"),
        ):
            with self.subTest(asked), self.assertRaisesRegex(script.Problem, said):
                with contextlib.redirect_stdout(io.StringIO()):
                    self.plan(BASELINE=asked, REASON=reason)


class Rises(Days):
    """What becomes of a count that is higher than the day before."""

    def setUp(self):
        super().setUp()
        self.good = self.commit()
        self.run_now()

    def test_a_rise_is_measured_again_and_then_gets_one_issue_for_every_system(self):
        bad = self.commit(count=101)
        self.day()
        self.assertEqual((self.github.issues, self.level()["value"]), ({}, 100))
        self.assertIn("nothing is said of these yet", self.page)
        # Both commits, on one runner, without the app, which has no counts.
        found = self.plan()
        same = {"candidate": bad, "reference": self.good}
        self.assertEqual(found["calls"], [{"system": "all", "desktop": "without", **same}])
        self.record(found["plan"])
        (number, (title, body)), = self.github.issues.items()
        self.assertEqual(
            title, f"perf(protocol): {TIME} does more work since {bad[:9]}"
        )
        self.assertEqual(self.github.labels, ["foundation", "refactor"])
        self.assertEqual(len(re.findall(r"^\| (?:macOS|Linux|Windows) \|", body, re.MULTILINE)), 3)
        self.assertIn("| 100 | 101 | +1.0% |", body)
        self.assertIn(f"compare/{self.good}...{bad}", body)
        self.assertEqual(self.printed.count("::warning"), 3)
        self.assertIn(f"#{number}", self.page)
        # The days after it go on from there.
        self.commit(count=101)
        self.assertEqual(self.day(), [(*leg, "day") for leg in EVERY])
        self.assertEqual(self.run_now(), [])
        self.assertEqual(len(self.github.issues), 1)

    def sustained(self, count):
        """Every commit from now on counts this, unless it says otherwise."""
        real = self.commit
        self.commit = lambda **measured: real(**{"count": count, **measured})

    def test_a_rise_that_stays_is_reported_once_and_its_end_is_added(self):
        self.sustained(101)
        self.commit()
        self.day()
        self.run_now()
        for _ in range(2):
            self.commit()
            self.day()
            self.assertEqual(self.run_now(), [])
        self.assertEqual([method for method, _ in self.github.sent], ["POST"])
        self.assertEqual(self.level()["value"], 101)
        # The release still shows it.
        self.assertIn(f"| `{COUNT}` | 100 | 101 | +1.0% |", self.page)
        self.commit(count=100)
        self.day()
        self.assertEqual([method for method, _ in self.github.sent], ["POST", "PATCH"])
        (_, body), = self.github.issues.values()
        self.assertEqual(body.count("it is back where it was"), 3)
        self.assertEqual(self.level()["value"], 100)

    def test_a_second_rise_is_one_of_its_own(self):
        for count in (101, 102):
            self.sustained(count)
            self.commit()
            self.day()
            self.run_now()
        self.assertEqual(len(self.github.issues), 2)

    def test_a_blip_opens_nothing_and_moves_nothing(self):
        odd = self.commit(count=140)
        self.day()
        self.machine.count[odd] = 100
        self.assertEqual(len(self.run_now()), 3)
        self.assertEqual(self.github.issues, {})
        self.assertEqual((self.level()["value"], self.level()["commit"]), (100, self.good))
        self.assertEqual(self.run_now(), [])
        self.commit()
        self.day()
        self.assertEqual(self.run_now(), [])

    def test_a_level_that_was_the_odd_one_is_put_right(self):
        low = self.commit(count=60)
        self.day()
        self.assertEqual(self.level()["value"], 60)
        self.machine.count[low] = 100
        self.commit()
        self.day()
        self.run_now()
        self.assertEqual((self.level()["value"], self.github.issues), (100, {}))

    def test_a_rise_that_is_gone_before_it_was_measured_again_is_dropped(self):
        self.commit(count=140)
        self.day()
        self.commit()
        self.day()
        self.assertEqual(self.run_now(), [])
        self.assertEqual(self.github.issues, {})

    def test_a_check_waits_for_a_runner_and_the_level_with_it(self):
        self.sustained(101)
        self.commit()
        self.day()
        lost = [(system, "compare") for system in state.SYSTEMS]
        self.run_now(lost=lost)
        self.commit()
        # The day's own result comes first.
        self.assertEqual({purpose for *_, purpose in self.day()}, {"day"})
        self.assertEqual((self.level()["value"], self.github.issues), (100, {}))
        self.assertEqual({purpose for *_, purpose in self.run_now()}, {"check"})
        self.assertEqual(len(self.github.issues), 1)
        self.assertEqual(self.run_now(), [])

    def test_the_tries_of_a_day_go_before_a_check(self):
        self.commit(count=101)
        self.day()
        macos = [("macOS", "compare")]
        self.run_now(lost=macos)
        self.commit(count=101)
        self.day(lost=macos)
        for _ in range(2):
            self.assertEqual(self.run_now(lost=macos), [("macOS", "compare", "day")])
        self.assertEqual(self.run_now(), [("macOS", "compare", "check")])

    def test_a_check_that_was_cut_short_settles_nothing(self):
        self.commit(count=101)
        self.day()
        self.run_now(turns=3)
        self.assertIn("without a number when", self.said)
        self.assertNotIn("no higher", self.said)
        self.assertEqual((self.level()["value"], self.github.issues), (100, {}))
        self.commit(count=101)
        self.day()
        self.run_now()
        self.assertEqual(len(self.github.issues), 1)

    def test_what_another_attempt_of_the_run_measured_is_not_taken_for_a_check(self):
        self.commit(count=101)
        self.day()
        found = self.plan()["plan"]
        day = [{**leg, "commit": self.good, "reference": self.release} for leg in found["legs"]]
        with mock.patch.object(script, "gather", self.stale(day)):
            self.record(found)
        self.assertIn("is still to be checked", self.said)
        self.assertEqual({purpose for *_, purpose in self.run_now()}, {"check"})
        self.assertEqual(len(self.github.issues), 1)

    def stale(self, first):
        """`gather` for a run whose first attempt left the results of the legs in `first`, and
        whose second got no runner."""
        real = script.gather

        def gather(folder, legs, get, env):
            for path in Path(folder).glob("*/results/*.json"):
                system = path.parts[-3].split("-")[-1]
                side = "commit" if "candidate" in path.name else "reference"
                about = next(leg for leg in first if leg["system"] == system)
                path.write_text(json.dumps(self.machine.turn(system, "compare", about[side], 1)))
            self.github.jobs = [
                job(leg["system"], leg["part"], number, ran=False)
                for number, leg in enumerate(legs, 1)
            ]
            return real(folder, legs, get, env)

        return gather

    def test_a_low_blip_does_not_end_a_rise(self):
        self.sustained(110)
        self.commit()
        self.day()
        self.run_now()
        low = self.commit(count=100)
        self.day()
        (_, body), = self.github.issues.values()
        self.assertIn(state.BACK, body)
        self.machine.count[low] = 110
        self.commit()
        self.day()
        self.run_now()
        (_, body), = self.github.issues.values()
        self.assertNotIn(state.BACK, body)
        self.assertEqual((self.level()["value"], len(self.github.issues)), (110, 1))

    def test_a_release_whose_count_varied_hides_no_rise(self):
        self.machine.count[self.release] = [100, 150, 200]
        self.commit(count=140)
        self.day()
        self.assertEqual((self.level()["value"], len(self.run_now())), (100, 3))
        self.assertEqual(len(self.github.issues), 1)

    def test_a_check_that_fails_says_nothing_and_the_next_day_asks_again(self):
        self.sustained(101)
        self.commit()
        self.day()
        self.run_now(broken=[(system, "compare") for system in state.SYSTEMS])
        self.assertEqual((self.github.issues, self.run_now()), ({}, []))
        self.commit()
        self.day()
        self.run_now()
        self.assertEqual(len(self.github.issues), 1)

    def test_a_system_that_missed_the_day_joins_the_issue_of_the_others(self):
        self.sustained(101)
        self.commit()
        self.day(lost=[("macOS", "compare")])
        self.run_now()
        self.assertEqual(len(self.github.issues), 1)
        self.commit()
        self.day()
        self.assertEqual(self.run_now(), [("macOS", "compare", "check")])
        (_, body), = self.github.issues.values()
        self.assertIn("| macOS |", body)

    def test_a_system_that_missed_days_joins_the_last_of_two_issues(self):
        macos = [("macOS", "compare")]
        for count in (101, 100, 102):
            self.commit(count=count)
            self.day(lost=macos)
            self.run_now(lost=macos)
        self.assertEqual(len(self.github.issues), 2)
        self.commit(count=102)
        self.day()
        self.run_now()
        first, last = (body for _, body in self.github.issues.values())
        self.assertNotIn("| macOS |", first)
        self.assertIn("| macOS |", last)

    def test_a_rise_on_one_system_says_nothing_of_the_others(self):
        bad = self.commit()
        self.machine.count["Windows", bad] = 101
        self.day()
        self.assertEqual(self.run_now(), [("Windows", "compare", "check")])
        self.assertEqual(self.level("Windows")["value"], 101)
        self.assertEqual(self.level("Linux")["value"], 100)

    def test_a_slower_time_opens_no_issue_and_is_marked_after_days(self):
        self.machine.time.update({self.release: 1_000, self.good: 1_000})
        for days in (1, 2, 3):
            self.commit(time=1_500)
            self.assertEqual({purpose for *_, purpose in self.day()}, {"day"})
            self.assertEqual("Times and memory to look at" in self.page, days == 3)
        self.assertIn(f"| `{TIME}` | 2027-01-02,", self.page)
        self.commit()
        self.day()
        self.assertNotIn("Times and memory to look at", self.page)
        self.assertEqual(self.github.sent, [])

    def test_a_slow_drift_shows_against_the_release(self):
        for step in range(1, 7):
            self.commit(time=1_000 + 8 * step, count=[100, 100 + step, 100 + 2 * step])
            self.day()
            self.run_now()
        # No day stood out from the one before it.
        self.assertEqual(self.github.issues, {})
        self.assertIn("Times and memory to look at", self.page)
        self.assertIn("+0.8% +1.6% +2.4% +3.2% +4.0% +4.8%", self.page)
        self.assertIn(f"| `{COUNT}` | 100 | 106 | +6.0% |", self.page)

    def test_an_issue_that_could_not_be_kept_or_opened_is_made_up_for(self):
        self.sustained(101)
        self.commit()
        self.day()
        self.github.refuses = True
        found = self.plan()
        with self.assertRaises(HTTPError):
            self.record(found["plan"])
        self.assertEqual(self.level()["value"], 101)
        self.github.refuses = False
        found = self.plan()
        self.assertEqual((found["due"], found["calls"]), (True, []))
        self.record(found["plan"])
        self.assertEqual(len(self.github.issues), 1)
        self.assertFalse(self.plan()["due"])

    def test_an_issue_a_run_opened_and_did_not_keep_is_found_again(self):
        self.sustained(101)
        self.commit()
        self.day()
        found = self.plan()
        real, pushes = self.store.push, []

        def push(tip, files, message):
            pushes.append(message)
            if message.startswith("issues"):
                raise script.Problem("the runner went away")
            return real(tip, files, message)

        with mock.patch.object(self.store, "push", push):
            with self.assertRaises(script.Problem):
                self.record(found["plan"])
        self.run_now()
        self.assertEqual((len(pushes), len(self.github.issues)), (2, 1))
        self.assertEqual([rise["issue"] for rise in self.history.state["rises"]], [500] * 3)


class Series(Days):
    def setUp(self):
        super().setUp()
        self.commit()
        self.run_now()

    def since(self):
        return self.history.system("Linux")["workloads"][COUNT]["since"]["why"]

    def test_another_toolchain_or_workload_starts_anew_and_is_no_rise(self):
        for change, why in (
            ({"rustc": "rustc 2.0.0"}, "the toolchain went from rustc 1.99.0, Node v26.13.1 to"),
            ({"version": 2, "rustc": "rustc 2.0.0"}, "the workload changed"),
        ):
            with self.subTest(why):
                self.commit(count=150 + 50 * len(change), **change)
                self.day()
                self.assertIn(why, self.since())
                self.assertEqual(self.run_now(), [])
                self.assertIn("Series that started anew", self.page)
        # The release has no such workload, so it is beside nothing.
        self.assertIn(f"| `{COUNT}` | not compared |", self.page)
        self.assertEqual(self.github.issues, {})

    def test_a_new_version_of_one_benchmark_leaves_the_series_of_the_others(self):
        real, versions = self.machine.turn, {"tern/startup": 1, "tern/scrolling": 1}

        def turn(system, part, commit, number):
            kept = real(system, part, commit, number)
            if part == state.DESKTOP:
                [startup] = kept["benchmarks"]
                frames = [workload("work/frame-median", [990, 1_000, 1_010])]
                kept["benchmarks"].append(
                    {**startup, "benchmark": "tern/scrolling", "workloads": frames}
                )
                for found in kept["benchmarks"]:
                    # The scripts that measure are the run's, so both sides have the same.
                    found["version"] = versions[found["benchmark"]]
            return kept

        self.machine.turn = turn
        self.commit()
        self.day()
        versions["tern/scrolling"] = 2
        self.commit()
        self.day()
        tracks = self.history.system("Linux")["workloads"]
        since = {name: track["since"] for name, track in tracks.items()}
        scrolling = since["tern/scrolling work/frame-median"]
        anew = ("2027-01-03", "the workload changed")
        self.assertEqual((scrolling["day"], scrolling["why"]), anew)
        for name in ("tern/startup fresh/first-frame", COUNT):
            self.assertEqual((since[name]["day"], since[name]["why"]), ("2027-01-01", state.FIRST))
        # Beside the release it goes on, and so do its earlier days.
        row = "| `tern/scrolling work/frame-median` | within noise | +0.0% +0.0% |"
        self.assertIn(row, self.page)
        listed = self.page.split("### Series that started anew")[1].split("##")[0]
        self.assertIn("2027-01-03, since the workload changed: `tern/scrolling", listed)
        self.assertNotIn("tern/startup", listed)

    def test_another_runner_starts_anew_once_both_commits_were_measured_there(self):
        self.machine.images["Linux"] = "ubuntu26 1.1"
        for commit in (self.release, self.git("rev-parse", "HEAD")):
            self.machine.count["Linux", commit] = 120
        self.machine.count["Linux", self.commit()] = 121
        self.day()
        self.assertIn("the runner went from ubuntu24 x86_64 to ubuntu26 x86_64", self.since())
        self.assertEqual(self.run_now(), [("Linux", "compare", "check")])
        rise, = self.history.state["rises"]
        self.assertEqual((rise["system"], rise["before"], rise["after"]), ("Linux", 120, 121))
        self.assertEqual(self.level()["runner"], "ubuntu26 x86_64")

    def test_a_new_version_of_the_image_goes_on_with_the_series(self):
        self.machine.images["Linux"] = "ubuntu24 2.0"
        self.commit()
        self.day()
        self.assertEqual((self.since(), self.run_now()), (state.FIRST, []))

    def test_a_workload_without_a_number_waits_and_one_that_is_gone_is_forgotten(self):
        head = self.commit()
        self.machine.without.add(head)
        self.day()
        self.assertEqual(self.level()["value"], 100)
        self.assertIn("without a number", self.said)
        self.assertNotIn(COUNT, self.history.newest("Linux", "compare")["numbers"])
        real = self.machine.turn

        def renamed(*about):
            result = real(*about)
            for found in result["benchmarks"][0]["workloads"]:
                found["id"] = found["id"].replace("shell-stream", "shell")
            return result

        self.commit()
        with mock.patch.object(self.machine, "turn", renamed):
            self.day()
        self.assertNotIn(COUNT, self.history.system("Linux")["workloads"])
        self.assertIn(COUNT.replace("shell-stream", "shell"), self.page)

    def test_a_job_that_ended_before_its_second_turn_has_no_result(self):
        head = self.commit(count=200)
        real = self.machine.turn

        def turn(system, part, commit, number):
            return {**real(system, part, commit, number), **({"format": 0} if number == 3 else {})}

        with mock.patch.object(self.machine, "turn", turn):
            self.day()
        self.assertEqual(self.points()[-1], ("02", "failed"))
        self.assertEqual((self.level()["value"], self.run_now()), (100, []))
        self.assertNotEqual(self.level()["commit"], head)


class Keeping(Days):
    """The ref itself, in a remote."""

    STORE = script.Store

    def setUp(self):
        super().setUp()
        self.git("init", "--quiet", "--bare", "remote", at=self.scratch)
        self.git("remote", "add", "origin", str(self.scratch / "remote"))

    def test_what_is_recorded_twice_is_kept_once(self):
        self.commit()
        found = self.plan()
        self.record(found["plan"])
        before = self.store.tip()
        self.record(found["plan"])
        self.assertEqual(self.store.tip(), before)
        self.assertIn("is in the history already", self.said)

    def test_a_run_from_before_the_newest_result_changes_no_level(self):
        self.commit(count=90)
        old = self.plan()
        self.commit()
        self.run_now()
        self.record(old["plan"])
        self.assertEqual(self.level()["value"], 100)

    def test_two_runs_at_once_keep_both_results(self):
        self.commit()
        found = self.plan()["plan"]
        linux = {**found, "legs": [leg for leg in found["legs"] if leg["system"] == "Linux"]}
        others = {**found, "legs": [leg for leg in found["legs"] if leg["system"] != "Linux"]}
        real, moved = self.store.push, []

        def push(tip, files, message):
            if not moved:
                moved.append(True)
                self.record(linux)
            return real(tip, files, message)

        with mock.patch.object(self.store, "push", push):
            self.record(others)
        for system in state.SYSTEMS:
            self.assertEqual(self.points(system), [("01", "measured")])
        self.assertEqual(self.git("rev-list", "--count", self.store.tip()), "2")

    def test_a_ref_that_never_holds_still_is_a_problem(self):
        self.commit()
        found = self.plan()["plan"]
        with mock.patch.object(self.store, "push", return_value=None):
            with self.assertRaisesRegex(script.Problem, "moved each of the 5 times"):
                self.record(found)

    def test_a_push_the_remote_refuses_is_a_problem(self):
        hook = self.scratch / "remote" / "hooks" / "pre-receive"
        hook.parent.mkdir(exist_ok=True)
        hook.write_text("#!/bin/sh\necho not allowed >&2\nexit 1\n")
        hook.chmod(0o755)
        self.commit()
        with self.assertRaisesRegex(script.Problem, "not allowed"):
            self.run_now()

    def test_a_git_that_does_not_end_is_stopped_and_a_problem(self):
        folder = self.scratch / "stalled"
        folder.mkdir()
        (folder / "git").write_text("#!/bin/sh\nexec sleep 600\n")
        (folder / "git").chmod(0o755)
        path = f"{folder}{os.pathsep}{os.environ['PATH']}"
        with mock.patch.dict(os.environ, PATH=path), mock.patch.object(script, "GIT_SECONDS", 0.2):
            with self.assertRaisesRegex(script.Problem, "did not end within 0.2 seconds"):
                self.store.tip()

    def test_a_push_that_arrived_without_an_answer_is_kept_once(self):
        self.commit()
        found = self.plan()["plan"]
        hook = self.scratch / "remote" / "hooks" / "post-receive"
        hook.parent.mkdir(exist_ok=True)
        hook.write_text("#!/bin/sh\nexec sleep 600\n")
        hook.chmod(0o755)
        with mock.patch.object(script, "GIT_SECONDS", 5):
            self.record(found)
        self.assertEqual(self.points(), [("01", "measured")])
        self.assertEqual(self.git("rev-list", "--count", self.store.tip()), "1")

    def test_a_history_of_another_format_is_left_alone(self):
        for text in ('{"format": 2}', "[]", "not JSON"):
            with self.subTest(text), self.assertRaises(state.Unreadable):
                state.History({state.STATE: text}.get)


class Workflow(unittest.TestCase):
    TEXT = (SCRIPTS.parent / ".github/workflows/ci-benchmark-history.yml").read_text("utf-8")

    def job(self, name):
        return re.split(r"^  \w+:\n", self.TEXT.split(f"\n  {name}:\n", 1)[1], flags=re.M)[0]

    def test_only_the_last_job_writes_and_only_what_main_is(self):
        self.assertIn("\npermissions:\n  contents: read\n\n", self.TEXT)
        self.assertNotIn("pull_request", self.TEXT)
        self.assertNotIn("secrets", self.TEXT)
        self.assertNotIn("ref:", self.TEXT)
        self.assertIn("    if: github.ref == 'refs/heads/main'\n", self.job("plan"))
        written = re.findall(r"^      ([\w-]+): write$", self.job("record"), flags=re.M)
        self.assertEqual(written, ["contents", "issues"])
        for name in ("plan", "measure"):
            self.assertNotIn(": write", self.job(name))
        self.assertIn("needs: [plan, measure]", self.job("record"))

    def test_it_waits_in_the_line_of_every_benchmark(self):
        self.assertIn("uses: ./.github/workflows/ci-benchmarks.yml", self.job("measure"))
        self.assertIn("      max-parallel: 1\n", self.job("measure"))
        self.assertNotRegex(self.TEXT, r"group: ci-benchmarks\b(?!-)")
        crons = re.findall(r'cron: "(\d+) (\d+) \* \* \*"', self.TEXT)
        self.assertEqual(len(crons), script.RUNS_A_DAY)
        for minute, hour in crons:
            self.assertNotEqual(int(minute), 0)
            self.assertIn(int(hour) + 9, range(12, 18))

    def test_it_reads_the_artifacts_the_benchmarks_leave(self):
        tries = (SCRIPTS.parent / ".github/workflows/ci-benchmark-tries.yml").read_text("utf-8")
        self.assertIn("name: benchmarks-${{ inputs.desktop && 'desktop-' || '' }}${{", tries)
        self.assertIn("          pattern: benchmarks-*\n", self.job("record"))


if __name__ == "__main__":
    unittest.main()
