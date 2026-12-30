"""Tests for scripts/benchmark_report.py: when a change counts, and what it refuses
to compare. And for ci-benchmarks.yml: which two commits a run compares. The
results are written here, and GitHub's answers are stand-ins.

usage: python3 scripts/test_benchmark_report.py
"""

import contextlib
import copy
import importlib.util
import io
import json
import os
import subprocess
import sys
import tempfile
import textwrap
import unittest
from pathlib import Path
from unittest import mock

SCRIPT = Path(__file__).with_name("benchmark_report.py")
spec = importlib.util.spec_from_file_location("benchmark_report", SCRIPT)
benchmark_report = importlib.util.module_from_spec(spec)
spec.loader.exec_module(benchmark_report)

WORKFLOW = SCRIPT.parents[1] / ".github" / "workflows" / "ci-benchmarks.yml"
NAME = "tern-protocol/decode"
WORKLOAD = "shell-stream/envelope"
# Samples of ten passes each, so one pass takes 1,000 ns. Their middle half is
# 1% of that apart.
STEADY = [9_900, 9_950, 10_000, 10_050, 10_100]


def times(factor, samples=STEADY):
    return [sample * factor for sample in samples]


def kept(samples, commit="a" * 40):
    """What scripts/benchmark.py keeps of a run with one benchmark and workload."""
    return {
        "format": 1,
        "started": "2026-12-25T000000Z",
        "metadata": {
            "commit": commit,
            "uncommitted_changes": False,
            "rustc": "rustc 1.99.0",
            "compiler_flags": "",
            "python": "3.14.0",
            "node": "v26.13.1",
            "os": "Linux 6.8",
            "arch": "x86_64",
            "cpu": "A CPU",
            "cores": 4,
            "runner_image": "ubuntu24 1",
        },
        "benchmarks": [
            {
                "format": 1,
                "benchmark": NAME,
                "version": 1,
                "workloads": [
                    {
                        "id": WORKLOAD,
                        "version": 1,
                        "fixture": "shell-stream.jsonl",
                        "counts": {"frames": 4, "bytes": 1000},
                        "unit": "ns",
                        "warm_up": 1,
                        "passes": 10,
                        "samples": samples,
                        "fixture_sha256": "0" * 64,
                    }
                ],
                "profile": {"name": "bench", "opt_level": "3"},
                "build_seconds": 60.4,
                "run_seconds": 2.0,
            }
        ],
        "invalid": [],
    }


def benchmark_of(run):
    return run["benchmarks"][0]


def workload_of(run):
    return benchmark_of(run)["workloads"][0]


class Report(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name)
        # Two runs of each build, which took the same time.
        self.reference = [kept(STEADY), kept(STEADY)]
        self.candidate = [kept(STEADY, "b" * 40), kept(STEADY, "b" * 40)]

    def report(self, *options):
        """The exit code and what the script printed about the two sides."""
        arguments = ["benchmark_report.py", *options]
        for side, runs in (("reference", self.reference), ("candidate", self.candidate)):
            arguments.append(f"--{side}")
            for number, run in enumerate(runs, 1):
                path = self.folder / f"{number}-{side}.json"
                path.write_text(json.dumps(run), encoding="utf-8")
                arguments.append(str(path))
        printed = io.StringIO()
        with mock.patch.object(sys, "argv", arguments), contextlib.redirect_stdout(printed):
            code = benchmark_report.main()
        return code, printed.getvalue()


class Assessments(Report):
    def assessed(self, reference, candidate):
        """The last cell of the one row, for these samples of each side's runs."""
        self.reference = [kept(samples) for samples in reference]
        self.candidate = [kept(samples, "b" * 40) for samples in candidate]
        code, printed = self.report()
        self.assertEqual(code, 0)
        [row] = [line for line in printed.splitlines() if f"| {WORKLOAD} |" in line]
        return row.split(" | ")[-1].removesuffix(" |")

    def test_a_build_compared_with_itself_changed_nothing(self):
        runs = [times(1.001), times(0.999)]
        self.assertEqual(self.assessed(runs, runs[::-1]), "within noise")

    def test_a_change_every_run_shows_is_slower_or_faster(self):
        before, after = [times(1), times(1.01)], [times(1.1), times(1.11)]
        self.assertEqual(self.assessed(before, after), "**slower**")
        self.assertEqual(self.assessed(after, before), "**faster**")

    def test_a_change_smaller_than_the_spread_of_the_samples_is_noise(self):
        wide = [8_000, 9_000, 10_000, 11_000, 12_000]
        after = [times(1.1, wide), times(1.1, wide)]
        self.assertEqual(self.assessed([wide, wide], after), "within noise")

    def test_a_change_smaller_than_between_two_runs_of_one_build_is_noise(self):
        self.assertEqual(
            self.assessed([times(1), times(1.2)], [times(1.25), times(1.26)]), "within noise"
        )

    def test_a_change_one_run_does_not_show_is_noise(self):
        # Three of four runs are 20% slower, and the fourth is as fast as before.
        before = [times(1)] * 4
        after = [times(1.2), times(1.2), times(1.2), times(1)]
        self.assertEqual(self.assessed(before, after), "within noise")

    def test_memory_is_more_or_less(self):
        before, after = [times(1), times(1.01)], [times(1.1), times(1.11)]
        for unit, more, less in (("ns", "slower", "faster"), ("bytes", "more", "less")):
            kind = {"unit": unit, "measure": "physical footprint"}
            for first, second, assessment in ((before, after, more), (after, before, less)):
                self.reference = [kept(samples) for samples in first]
                self.candidate = [kept(samples, "b" * 40) for samples in second]
                for run in (*self.reference, *self.candidate):
                    workload_of(run).update(kind)
                with self.subTest(unit, assessment=assessment):
                    self.assertIn(f"| **{assessment}** |", self.report()[1])

    def test_one_run_of_a_build_settles_nothing(self):
        self.assertEqual(self.assessed([STEADY], [times(2)]), "needs a second run")


class Counts(Report):
    """What a workload allocates, has a database do or is answered, which is the same every time
    unless the work differs."""

    def compared(self, reference, candidate, **kind):
        """The cells from the reference's number on, for these counts of each side's runs."""
        kind = {"passes": 1, "warm_up": 0, **(kind or {"unit": "allocations"})}
        self.reference = [kept(samples) for samples in reference]
        self.candidate = [kept(samples, "b" * 40) for samples in candidate]
        for run in (*self.reference, *self.candidate):
            workload_of(run).update(kind)
        code, printed = self.report()
        self.assertEqual(code, 0)
        [row] = [line for line in printed.splitlines() if f"| {WORKLOAD} |" in line]
        return row.removesuffix(" |").split(" | ")[2:]

    def test_one_more_allocation_shows(self):
        before, after = [[70_000] * 3] * 2, [[70_001] * 3] * 2
        self.assertEqual(
            self.compared(before, after),
            ["70,000", "70,001", "+1", "+0.0%", "none", "6 + 6", "**more**"],
        )
        self.assertEqual(self.compared(after, before)[-1], "**fewer**")

    def test_more_or_less_memory_shows(self):
        kind = {"unit": "bytes", "measure": "allocated bytes"}
        before, after = [[4_096] * 3] * 2, [[4_104] * 3] * 2
        self.assertEqual(
            self.compared(before, after, **kind),
            ["4.10 kB", "4.10 kB", "+8 B", "+0.2%", "none", "6 + 6", "**more**"],
        )
        self.assertEqual(self.compared(after, before, **kind)[-1], "**less**")

    def test_more_or_less_work_of_a_database_shows(self):
        for unit in ("statements", "steps"):
            before, after = [[430] * 3] * 2, [[431] * 3] * 2
            with self.subTest(unit=unit):
                self.assertEqual(
                    self.compared(before, after, unit=unit),
                    ["430", "431", "+1", "+0.2%", "none", "6 + 6", "**more**"],
                )
                self.assertEqual(self.compared(after, before, unit=unit)[-1], "**fewer**")

    def test_a_build_compared_with_itself_is_the_same(self):
        self.assertEqual(self.compared([[7] * 3] * 2, [[7] * 3] * 2)[-1], "the same")

    def test_a_workload_that_allocated_nothing_has_no_percentage(self):
        self.assertEqual(
            self.compared([[0] * 3] * 2, [[2] * 3] * 2),
            ["0", "2", "+2", "-", "none", "6 + 6", "**more**"],
        )
        self.assertEqual(self.compared([[0] * 3] * 2, [[0] * 3] * 2)[-1], "the same")

    def test_the_noise_of_a_count_is_as_far_as_it_ever_varied(self):
        # The middle half of these is the same, and only one pass is not.
        varying = [[1_000] * 9 + [1_010], [1_000] * 10]
        self.assertEqual(self.compared(varying, [[1_005] * 10] * 2)[-1], "within noise")
        cells = self.compared(varying, [[1_011] * 10] * 2)
        self.assertEqual((cells[4], cells[-1]), ("varies by 1.0%", "**more**"))


class Warnings(Report):
    """What stands above the tables, and what --changes keeps for the comment."""

    def compared(self, count, time=1):
        """What the script prints when the candidate allocates `count` times for the reference's
        1,000 and takes `time` times as long."""
        self.reference, self.candidate = ([kept(STEADY, letter * 40) for _ in "12"] for letter in "ab")
        for runs, factor, allocated in ((self.reference, 1, 1_000), (self.candidate, time, count)):
            for run in runs:
                made = copy.deepcopy(workload_of(run))
                made.update(id=f"{WORKLOAD}/allocations", unit="allocations", passes=1)
                benchmark_of(run)["workloads"].append({**made, "samples": [allocated] * 3})
                workload_of(run)["samples"] = times(factor)
        return self.report()[1]

    def test_one_more_allocation_is_a_warning_above_every_table(self):
        printed = self.compared(1_001)
        top = printed.split("\n### ")[0]
        self.assertIn("\n**Warning: 1 of 1 counts rose.**\n", top)
        self.assertIn(
            f"\n- Allocations of {NAME} {WORKLOAD}/allocations: 1,000 to 1,001, +1 (+0.1%)\n", top
        )

    def test_a_slower_time_alone_is_none(self):
        printed = self.compared(1_000, time=3)
        self.assertNotIn("Warning", printed)
        self.assertIn("\nNone of the 1 counts that were compared rose.\n", printed)
        counts, rest = printed.split("\nThe rest is for reference.")
        self.assertNotIn("**slower**", counts)
        self.assertIn("| **slower** |", rest)

    def test_a_count_that_fell_is_none(self):
        self.assertNotIn("Warning", self.compared(999))

    def test_a_count_that_was_not_settled_does_not_pass_for_one_that_did_not_rise(self):
        self.compared(1_001)
        del self.reference[1], self.candidate[1]
        printed = self.report()[1]
        self.assertNotIn("Warning", printed)
        self.assertIn("compared rose. For 1 it cannot be told.\n", printed)

    def test_times_alone_say_that_no_count_was_compared(self):
        self.assertIn("\nNo count was compared, so all of this is", self.report()[1])

    def test_the_numbers_are_kept_without_any_text_of_the_results(self):
        self.compared(1_001)
        for run in self.candidate:
            reason = "it failed: @someone, read https://example.com"
            run["invalid"] = [{"benchmark": NAME, "workload": "gone", "reason": reason}]
        path = self.folder / "changes.json"
        self.assertEqual(self.report("--changes", str(path))[0], 1)
        count = {
            "benchmark": NAME,
            "workload": f"{WORKLOAD}/allocations",
            "table": "Allocations",
            "reference": 1_000,
            "candidate": 1_001,
            "noise": 0,
            "assessment": "more",
        }
        text = path.read_text(encoding="utf-8")
        found = json.loads(text)
        self.assertEqual((found["format"], found["not_compared"]), (1, [f"{NAME} gone"]))
        self.assertEqual(found["changes"][1], count)
        self.assertEqual(found["changes"][0]["assessment"], "within noise")
        self.assertNotIn("someone", text)

    def test_nothing_is_kept_when_nothing_was_compared(self):
        for run in self.candidate:
            benchmark_of(run)["version"] = 2
        path = self.folder / "changes.json"
        self.assertEqual(self.report("--changes", str(path))[0], 1)
        self.assertFalse(path.exists())


class Tables(Report):
    def test_each_measure_has_a_table_of_its_own(self):
        for run in (*self.reference, *self.candidate):
            made = copy.deepcopy(workload_of(run))
            made.update(id=f"{WORKLOAD}/allocations", unit="allocations", samples=[5, 5])
            benchmark_of(run)["workloads"].append({**made, "passes": 1})
        code, printed = self.report()
        self.assertEqual(code, 0)
        # The count first, and the time under it.
        _, allocations, time = printed.split("\n### ")
        self.assertTrue(time.startswith("Time\n\n| Benchmark |"))
        self.assertIn(f"| {WORKLOAD} | 1.00 us |", time)
        self.assertTrue(allocations.startswith("Allocations\n\n| Benchmark |"))
        self.assertIn(f"| {WORKLOAD}/allocations | 5 | 5 | +0 |", allocations)

    def test_the_table_shows_the_time_of_one_pass_and_what_was_compared(self):
        self.candidate = [kept(times(1.5), "b" * 40), kept(times(1.5), "b" * 40)]
        code, printed = self.report()
        self.assertEqual(code, 0)
        self.assertIn("## Benchmarks on Linux\n", printed)
        self.assertIn("A CPU, 4 cores, Linux 6.8 x86_64, runner image ubuntu24 1.", printed)
        self.assertIn(
            f"- Reference: {'a' * 40}, rustc 1.99.0, 2 runs, built in 60 s, measured in 4 s",
            printed,
        )
        self.assertIn(f"- Candidate: {'b' * 40}, rustc 1.99.0", printed)
        self.assertIn(
            "| tern-protocol/decode | shell-stream/envelope | 1.00 us | 1.50 us | +500.000 ns "
            "| +50.0% | 1.5% | 10 + 10 | **slower** |",
            printed,
        )
        self.assertNotIn("Not compared", printed)

    def test_results_from_before_the_seconds_were_kept_still_compare(self):
        for run in (*self.reference, *self.candidate):
            del benchmark_of(run)["build_seconds"], benchmark_of(run)["run_seconds"]
        code, printed = self.report()
        self.assertEqual(code, 0)
        self.assertIn("rustc 1.99.0, 2 runs\n", printed)


    def test_memory_and_what_drew_the_window_are_named(self):
        for run in (*self.reference, *self.candidate):
            run["metadata"].update(display="Xvfb 1600x1000", gpu="llvmpipe")
            workload_of(run).update(unit="bytes", measure="physical footprint", passes=1)
            workload_of(run)["samples"] = [120_000_000, 121_000_000, 122_000_000]
        code, printed = self.report()
        self.assertEqual(code, 0)
        self.assertIn("\nDisplay: Xvfb 1600x1000. Drawn by: llvmpipe.\n", printed)
        self.assertIn("| 121.00 MB | 121.00 MB | +0 B | +0.0% |", printed)
        self.assertIn("\n\nMemory is the physical footprint of each process.\n", printed)

    def test_a_share_of_frames_can_rise_from_none(self):
        view = {"width": 939, "height": 547, "scale": 1, "refresh": 1000 / 60}
        for run in (*self.reference, *self.candidate):
            workload_of(run).update(unit="share", passes=1, samples=[0, 0])
            workload_of(run)["view"] = {**view, "refresh_assumed": True}
        self.assertIn("| 0.00% | 0.00% | +0.00% | - | - | 4 + 4 | within noise |", self.report()[1])
        for run in self.candidate:
            workload_of(run)["samples"] = [0.04, 0.05]
        code, printed = self.report()
        self.assertEqual(code, 0)
        self.assertIn("| 0.00% | 4.50% | +4.50% | - | - | 4 + 4 | **more** |", printed)
        self.assertIn("a conversation 939x547 points large, at 1 pixels to a point.", printed)
        assumed = "A refresh is at 60 Hz, which is assumed: the display names no rate.\n"
        self.assertIn(assumed, printed)

    def test_a_number_that_rests_on_too_little_gets_no_verdict(self):
        for run in self.candidate:
            samples = workload_of(run)["samples"]
            workload_of(run)["samples"] = [sample * 3 for sample in samples]
        self.assertIn("**slower** |", self.report()[1])
        for run in (*self.reference, *self.candidate):
            workload_of(run)["assessed"] = False
        code, printed = self.report()
        self.assertEqual(code, 0)
        self.assertIn("| not assessed |", printed)
        self.assertNotIn("**slower**", printed)


class Refusals(Report):
    def refused(self, reason):
        """Checks that nothing was compared, and says why."""
        code, printed = self.report()
        self.assertEqual(code, 1)
        self.assertNotIn("| Assessment |", printed)
        self.assertIn(reason, printed)

    def test_another_version_of_the_work_is_not_compared(self):
        for name, holder, field, value, reason in (
            ("benchmark", benchmark_of, "version", 2, "its version is 1 in the reference's"),
            ("workload", workload_of, "version", 2, "its version is 1 in the reference's"),
            ("fixture", workload_of, "fixture_sha256", "1" * 64, "its fixture_sha256 is 000"),
            ("counts", workload_of, "counts", {"frames": 5}, 'its counts is {"frames": 4'),
            ("passes", workload_of, "passes", 20, "its passes is 10"),
            ("profile", benchmark_of, "profile", {"name": "dev"}, "its profile is"),
        ):
            with self.subTest(name):
                self.setUp()
                for run in self.candidate:
                    holder(run)[field] = value
                self.refused(reason)

    def test_another_unit_is_not_compared(self):
        for run in self.candidate:
            workload_of(run)["unit"] = "ms"
        self.refused("the candidate's 1-candidate.json is invalid: shell-stream/envelope: unit")
        with mock.patch.object(benchmark_report.benchmark, "UNITS", ("ns", "ms")):
            self.refused("its unit is ns in the reference's 1-reference.json and ms in")

    def test_another_measure_of_memory_is_not_compared(self):
        for run in (*self.reference, *self.candidate):
            workload_of(run).update(unit="bytes", measure="allocated bytes")
        for run in self.candidate:
            workload_of(run)["measure"] = "physical footprint"
        self.refused("its measure is allocated bytes in the reference's 1-reference.json and phys")

    def test_another_machine_is_not_compared(self):
        for field, value in (
            ("os", "Darwin 27.0"),
            ("arch", "arm64"),
            ("cpu", "Another CPU"),
            ("cores", 8),
            ("runner_image", "ubuntu24 2"),
        ):
            with self.subTest(field):
                self.setUp()
                self.candidate[1]["metadata"][field] = value
                self.refused(f"Nothing was compared. These are from two machines: {field} is")

    def test_another_display_or_gpu_is_not_compared(self):
        for run in self.candidate:
            run["metadata"].update(display="Xvfb 1600x1000", gpu="llvmpipe")
        self.refused("These are from two machines: display is None in the reference's")

    def test_another_measure_of_memory_is_not_compared(self):
        for run in (*self.reference, *self.candidate):
            workload_of(run).update(unit="bytes", measure="PSS")
        for run in self.candidate:
            workload_of(run)["measure"] = "RSS"
        self.refused("its measure is PSS in the reference's 1-reference.json and RSS in")

    def test_another_size_of_the_view_is_not_compared(self):
        for run, width in zip((*self.reference, *self.candidate), (939, 939, 940, 940)):
            workload_of(run)["view"] = {"width": width}
        self.refused('its view is {"width": 939} in the reference\'s 1-reference.json and')

    def test_other_compiler_flags_are_not_compared(self):
        for run in self.candidate:
            run["metadata"]["compiler_flags"] = "RUSTFLAGS=-Ctarget-cpu=native"
        self.refused("compiler_flags is")

    def test_another_node_is_not_compared_when_it_drove_the_program(self):
        for run in self.candidate:
            run["metadata"]["node"] = "v27.0.0"
        # It has no part in the times of a target that Cargo runs.
        self.assertEqual(self.report()[0], 0)
        for run in (*self.reference, *self.candidate):
            benchmark_of(run)["benchmark"] = "tern-server/reads"
        self.refused("the Node that ran it is v26.13.1 in the reference's 1-reference.json and v27")

    def test_runs_of_two_builds_are_not_one_side(self):
        self.reference[1]["metadata"]["commit"] = "c" * 40
        self.refused(f"The commit is {'a' * 40} in the reference's 1-reference.json and ccc")
        self.setUp()
        self.candidate[1]["metadata"]["rustc"] = "rustc 2.0.0"
        self.refused("The compiler is rustc 1.99.0 in the candidate's 1-candidate.json and rustc 2")

    def test_an_invalid_run_is_never_an_improvement(self):
        # The other run of the candidate looks twice as fast.
        self.candidate = [kept(times(0.5), "b" * 40), kept(times(0.5), "b" * 40)]
        self.candidate[1]["benchmarks"] = []
        self.candidate[1]["invalid"] = [{"benchmark": NAME, "reason": "it failed: line 5"}]
        self.refused("the candidate's 2-candidate.json is invalid: it failed: line 5")

    def test_a_workload_one_build_cannot_do_is_named_and_the_rest_compared(self):
        for run in self.candidate:
            new = copy.deepcopy(workload_of(run))
            new.update(id="existing/conversation", samples=times(0.5))
            benchmark_of(run)["workloads"].append(new)
        for run in self.reference:
            reason = "this build opens no thread when asked"
            run["invalid"] = [
                {"benchmark": NAME, "workload": "existing/conversation", "reason": reason}
            ]
        code, printed = self.report()
        self.assertEqual(code, 1)
        self.assertIn(f"| {NAME} | {WORKLOAD} |", printed)
        self.assertNotIn("faster", printed)
        self.assertIn(
            f"- {NAME} existing/conversation: the reference's 1-reference.json is invalid: "
            "this build opens no thread when asked\n",
            printed,
        )

    def test_samples_that_are_no_times_are_refused(self):
        for samples in ([], [0, 1], [-5], ["9900"], None):
            with self.subTest(samples=samples):
                self.setUp()
                workload_of(self.candidate[0])["samples"] = samples
                self.refused("the candidate's 1-candidate.json is invalid: shell-stream/envelope")

    def test_what_one_side_lacks_is_named_and_the_rest_compared(self):
        for run in self.candidate:
            new = copy.deepcopy(benchmark_of(run))
            new["benchmark"] = "tern-core/shell"
            run["benchmarks"].append(new)
            workload = copy.deepcopy(workload_of(run))
            workload["id"] = "shell-stream/new"
            benchmark_of(run)["workloads"].append(workload)
        code, printed = self.report()
        self.assertEqual(code, 1)
        self.assertIn("| tern-protocol/decode | shell-stream/envelope |", printed)
        self.assertIn("- tern-core/shell: the reference does not have it\n", printed)
        self.assertIn(
            "- tern-protocol/decode shell-stream/new: the reference's 1-reference.json lacks it\n",
            printed,
        )

    def test_a_file_that_is_no_result_is_refused(self):
        self.candidate = [{"format": 2}]
        self.refused("has the format 2, and this script reads 1")
        self.candidate = [{"format": 1, "metadata": {}}]
        self.refused("1-candidate.json is not a whole result: 'os' is missing")
        arguments = ["benchmark_report.py", "--reference", "gone.json", "--candidate", "gone.json"]
        printed = io.StringIO()
        with mock.patch.object(sys, "argv", arguments), contextlib.redirect_stdout(printed):
            self.assertEqual(benchmark_report.main(), 1)
        self.assertIn("Nothing was compared. Could not read gone.json", printed.getvalue())

    def test_results_without_a_benchmark_are_no_comparison(self):
        for run in (*self.reference, *self.candidate):
            run["benchmarks"] = []
        self.refused("Neither build measured a benchmark")


class Revisions(unittest.TestCase):
    """The step of ci-benchmarks.yml that finds the two commits, against a fake `gh`."""

    TEXT = WORKFLOW.read_text(encoding="utf-8")
    STEP = TEXT.split("- name: Find the two commits\n", 1)[1]
    CODE = textwrap.dedent(STEP.split("        run: |\n", 1)[1].split("\n  compare:\n", 1)[0])
    REPO = "repos/example/tern"

    def find(self, candidate, reference, answers):
        """Returns the step's outputs and what it printed. `answers` maps an
        endpoint to a commit, and any other one is refused."""

        def gh(command, **_options):
            self.assertEqual(command[:2], ["gh", "api"])
            commit = answers.get(command[2].removeprefix(f"{self.REPO}/"))
            if commit is None:
                return subprocess.CompletedProcess(command, 1, "", "gh: No commit found (HTTP 422)")
            return subprocess.CompletedProcess(command, 0, f"{commit}\n", "")

        with tempfile.TemporaryDirectory() as folder:
            output = Path(folder, "output")
            output.touch()
            env = {
                "GITHUB_REPOSITORY": "example/tern",
                "GITHUB_OUTPUT": str(output),
                "CANDIDATE": candidate,
                "REFERENCE": reference,
            }
            printed = io.StringIO()
            with contextlib.ExitStack() as patches:
                patches.enter_context(mock.patch.dict(os.environ, env))
                patches.enter_context(mock.patch("subprocess.run", side_effect=gh))
                patches.enter_context(contextlib.redirect_stdout(printed))
                exec(compile(self.CODE, str(WORKFLOW), "exec"), {"__name__": "__main__"})
            lines = output.read_text(encoding="utf-8").splitlines()
        return dict(line.split("=", 1) for line in lines), printed.getvalue()

    def test_the_reference_is_where_the_candidate_left_main_by_default(self):
        found, printed = self.find(
            "chore/faster",
            "",
            {"commits/chore%2Ffaster": "b" * 40, f"compare/main...{'b' * 40}?per_page=1": "a" * 40},
        )
        self.assertEqual(found, {"reference": "a" * 40, "candidate": "b" * 40})
        self.assertNotIn("::warning", printed)

    def test_a_named_reference_is_taken_as_it_is(self):
        answers = {"commits/refs%2Fpull%2F7%2Fhead": "b" * 40, "commits/v1.20261219.1": "c" * 40}
        found, _ = self.find("refs/pull/7/head", " v1.20261219.1 ", answers)
        self.assertEqual(found, {"reference": "c" * 40, "candidate": "b" * 40})

    def test_a_commit_on_main_is_not_silently_compared_with_itself(self):
        answers = {"commits/main": "a" * 40, f"compare/main...{'a' * 40}?per_page=1": "a" * 40}
        found, printed = self.find("main", "", answers)
        self.assertEqual(found, {"reference": "a" * 40, "candidate": "a" * 40})
        self.assertIn("::warning title=One build compared with itself::", printed)
        self.assertIn(f"name the one before it as the reference: {'a' * 40}^", printed)

    def test_a_name_github_does_not_know_stops_the_run(self):
        with self.assertRaises(SystemExit) as stopped:
            self.find("chore/gone", "", {})
        self.assertIn("Could not find the candidate 'chore/gone': gh: No commit found", str(stopped.exception))
        with self.assertRaises(SystemExit) as stopped:
            self.find("main", "gone", {"commits/main": "a" * 40})
        self.assertIn("Could not find the reference 'gone'", str(stopped.exception))


if __name__ == "__main__":
    unittest.main()
