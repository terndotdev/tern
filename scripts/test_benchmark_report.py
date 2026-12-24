"""Tests for scripts/benchmark_report.py: when a change counts, and what it refuses
to compare. The results are written here.

usage: python3 scripts/test_benchmark_report.py
"""

import contextlib
import copy
import importlib.util
import io
import json
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

SCRIPT = Path(__file__).with_name("benchmark_report.py")
spec = importlib.util.spec_from_file_location("benchmark_report", SCRIPT)
benchmark_report = importlib.util.module_from_spec(spec)
spec.loader.exec_module(benchmark_report)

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

    def report(self):
        """The exit code and what the script printed about the two sides."""
        arguments = ["benchmark_report.py"]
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
        [row] = [line for line in printed.splitlines() if WORKLOAD in line]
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

    def test_one_run_of_a_build_settles_nothing(self):
        self.assertEqual(self.assessed([STEADY], [times(2)]), "needs a second run")


class Tables(Report):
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

    def test_other_compiler_flags_are_not_compared(self):
        for run in self.candidate:
            run["metadata"]["compiler_flags"] = "RUSTFLAGS=-Ctarget-cpu=native"
        self.refused("compiler_flags is")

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


if __name__ == "__main__":
    unittest.main()
