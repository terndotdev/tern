"""Tests for scripts/benchmark.py: which results count, what a failed benchmark
leaves, what a benchmark can reach, and the table. The benchmarks are stand-ins
that Python runs, so nothing is built.

usage: python3 scripts/test_benchmark.py
"""

import contextlib
import importlib.util
import io
import json
import os
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

SCRIPT = Path(__file__).with_name("benchmark.py")
spec = importlib.util.spec_from_file_location("benchmark", SCRIPT)
benchmark = importlib.util.module_from_spec(spec)
spec.loader.exec_module(benchmark)

NAME = "tern-protocol/decode"
FIXTURE = "crates/protocol/tests/fixtures/shell-stream.jsonl"


def workload(**changes):
    return {
        "id": "shell-stream/envelope",
        "version": 1,
        "fixture": FIXTURE,
        "counts": {"frames": 4, "bytes": 1000, "items": 5},
        "unit": "ns",
        "warm_up": 1,
        "passes": 10,
        "samples": [40_000, 41_000, 39_000],
        **changes,
    }


def result(*workloads, **changes):
    return {
        "format": 1,
        "benchmark": NAME,
        "version": 1,
        "workloads": list(workloads) or [workload()],
        **changes,
    }


class Results(unittest.TestCase):
    def refused(self, printed, reason):
        text = printed if isinstance(printed, str) else json.dumps(printed)
        with self.assertRaises(benchmark.Invalid) as raised:
            benchmark.read(text, NAME)
        self.assertIn(reason, str(raised.exception))

    def test_a_valid_result_is_read_whole(self):
        self.assertEqual(benchmark.read(json.dumps(result()), NAME), result())
        generated = workload()
        del generated["fixture"]
        self.assertEqual(
            benchmark.read(json.dumps(result(generated)), NAME)["workloads"], [generated]
        )

    def test_output_that_is_no_json_document_is_refused(self):
        for printed in ("", "running 0 tests", json.dumps(result()) + "\ndone", '{"format": 1'):
            with self.subTest(printed=printed):
                self.refused(printed, "did not print its result as JSON")

    def test_a_document_of_another_shape_is_refused(self):
        self.refused([result()], "its format is None")
        self.refused(result(format=2), "its format is 2")
        self.refused(result(benchmark="tern-core/shell"), "calls itself 'tern-core/shell'")
        self.refused(result(version=0), "version is 0")
        self.refused(result(workloads=[]), "no workloads")
        self.refused(result(workloads=["shell-stream"]), "no id")
        self.refused(result(workload(id="")), "no id")
        self.refused(result(workload(), workload()), "two workloads are called shell-stream")

    def test_a_workload_without_samples_is_refused(self):
        self.refused(result(workload(samples=[])), "shell-stream/envelope: it has no samples")
        self.refused(result(workload(samples=None)), "it has no samples")

    def test_a_sample_that_is_no_time_is_refused(self):
        for sample in (0, -5, "40000", None, True):
            with self.subTest(sample=sample):
                self.refused(
                    result(workload(samples=[40_000, sample])), f"a sample is {sample!r}"
                )
        for constant in ("NaN", "Infinity"):
            with self.subTest(sample=constant):
                printed = json.dumps(result()).replace("41000", constant)
                self.refused(printed, f"{constant} is not a number")
        self.refused(json.dumps(result()).replace("41000", "1e999"), "a sample is inf")

    def test_a_workload_that_does_not_say_what_it_did_is_refused(self):
        self.refused(result(workload(version=None)), "version is None")
        self.refused(result(workload(passes=0)), "passes is 0")
        self.refused(result(workload(warm_up=-1)), "warm_up is -1")
        self.refused(result(workload(unit="ms")), "unit is 'ms'")
        self.refused(result(workload(fixture=7)), "fixture is 7")
        self.refused(result(workload(counts={})), "it counts no work")
        self.refused(result(workload(counts={"frames": 0})), "it counts no work")
        self.refused(result(workload(counts={"frames": 1, "items": 2.5})), "items is 2.5")


class Programs(unittest.TestCase):
    def test_the_program_is_the_one_cargo_built_for_the_target(self):
        def artifact(kind, name, program):
            return json.dumps(
                {
                    "reason": "compiler-artifact",
                    "target": {"kind": [kind], "name": name},
                    "profile": {"opt_level": "3", "debug_assertions": False},
                    "executable": program,
                }
            )

        lines = [
            "a build script's own words",
            artifact("lib", "decode", None),
            artifact("bench", "other", "/target/other"),
            artifact("bench", "decode", "/target/decode"),
            json.dumps({"reason": "build-finished", "success": True}),
        ]
        program, profile = benchmark.built("\n".join(lines), "decode")
        self.assertEqual(program, "/target/decode")
        self.assertEqual(profile, {"name": "bench", "opt_level": "3", "debug_assertions": False})
        with self.assertRaises(benchmark.Invalid):
            benchmark.built("\n".join(lines[:3]), "decode")

    def test_only_bench_targets_are_benchmarks(self):
        packages = [
            {
                "name": "tern-protocol",
                "targets": [
                    {"name": "tern_protocol", "kind": ["lib"]},
                    {"name": "shell_fixture", "kind": ["test"]},
                    {"name": "decode", "kind": ["bench"]},
                ],
            },
            {"name": "tern", "targets": [{"name": "tern", "kind": ["bin"]}]},
        ]
        self.assertEqual(
            benchmark.targets({"packages": packages}), {NAME: ("tern-protocol", "decode")}
        )


class Environment(unittest.TestCase):
    def test_nothing_leads_to_the_person(self):
        private = {
            "HOME": os.path.join(os.sep, "home", "person"),
            "USERPROFILE": os.path.join(os.sep, "home", "person"),
            "XDG_CONFIG_HOME": "/home/person/.config",
            "CLAUDE_CONFIG_DIR": "/home/person/.claude",
            "CODEX_HOME": "/home/person/.codex",
            "GH_TOKEN": "secret",
            "TERN_TOKEN": "secret",
        }
        with tempfile.TemporaryDirectory() as scratch, mock.patch.dict(os.environ, private):
            os.environ.pop("CARGO_HOME", None)
            env = benchmark.isolated(scratch)
            for name in ("CLAUDE_CONFIG_DIR", "CODEX_HOME", "GH_TOKEN", "TERN_TOKEN"):
                self.assertNotIn(name, env)
            self.assertEqual((env["HOME"], env["USERPROFILE"]), (scratch, scratch))
            for name in ("APPDATA", "LOCALAPPDATA", "XDG_CONFIG_HOME", "XDG_RUNTIME_DIR"):
                self.assertTrue(Path(env[name]).is_dir())
                self.assertIn(Path(scratch), Path(env[name]).parents)
            self.assertEqual(env["TERN_KEYCHAIN"], "off")
            self.assertEqual(env["CARGO_HOME"], os.path.join(private["HOME"], ".cargo"))


class Runs(unittest.TestCase):
    """The whole script, with each benchmark's program a line of Python."""

    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name)
        self.output = self.folder / "kept" / "result.json"

    def run_script(self, programs, *arguments):
        """Runs the script on `programs`, the code of each benchmark by its name."""
        found = {name: tuple(name.split("/")) for name in programs}

        def build(package, target, _env):
            return programs[f"{package}/{target}"], {"name": "bench"}

        finish = benchmark.seed_target.finish

        def start(command, *rest, **options):
            if command[1:] == ["--bench"]:
                command = [sys.executable, "-c", command[0]]
            return finish(command, *rest, **options)

        printed, errors = io.StringIO(), io.StringIO()
        with contextlib.ExitStack() as patches:
            for holder, name, value in (
                (benchmark.workspace_crates, "metadata", lambda *_: {"target_directory": self.folder}),
                (benchmark, "targets", lambda _: found),
                (benchmark, "build", build),
                (benchmark, "describe", self.describe),
                (benchmark.seed_target, "finish", start),
                (benchmark.cargo_path, "ensure", lambda: None),
                (benchmark.signal, "signal", lambda *_: None),
                (sys, "argv", ["benchmark.py", "--output", str(self.output), *arguments]),
            ):
                patches.enter_context(mock.patch.object(holder, name, value))
            patches.enter_context(mock.patch.dict(os.environ, {"TERN_CARGO_SLOTS": "0"}))
            patches.enter_context(contextlib.redirect_stdout(printed))
            patches.enter_context(contextlib.redirect_stderr(errors))
            code = benchmark.main()
        return code, printed.getvalue(), json.loads(self.output.read_text(encoding="utf-8"))

    @staticmethod
    def describe():
        return {
            "commit": "abc123",
            "uncommitted_changes": False,
            "rustc": "rustc 1.99.0",
            "os": "Linux 6.8",
            "arch": "x86_64",
            "cpu": "A CPU",
            "runner_image": "ubuntu24 1",
        }

    @staticmethod
    def printing(document):
        return f"print({json.dumps(document)!r})"

    def test_a_result_is_kept_with_its_samples_and_shown_per_frame_and_byte(self):
        code, printed, kept = self.run_script({NAME: self.printing(result())})
        self.assertEqual(code, 0)
        [measured] = kept["benchmarks"][0]["workloads"]
        self.assertEqual(measured["samples"], [40_000, 41_000, 39_000])
        self.assertRegex(measured["fixture_sha256"], "^[0-9a-f]{64}$")
        self.assertEqual(kept["benchmarks"][0]["profile"], {"name": "bench"})
        self.assertEqual((kept["format"], kept["metadata"]["commit"]), (1, "abc123"))
        self.assertIn(
            "| tern-protocol/decode v1 | shell-stream/envelope v1 | 4 frames, 1,000 bytes, 5 items "
            "| 4.00 us | 1.00 us | 4.000 ns | 2.5% |",
            printed,
        )
        self.assertIn("Commit abc123, A CPU, Linux 6.8 x86_64, runner image ubuntu24 1", printed)

    def test_a_failed_benchmark_has_no_numbers_and_the_others_still_run(self):
        damaged = "import sys; sys.exit('thread-stream.jsonl: line 5: not a frame')"
        code, printed, kept = self.run_script(
            {"tern-core/shell": damaged, NAME: self.printing(result())}
        )
        self.assertEqual(code, 1)
        self.assertEqual([found["benchmark"] for found in kept["benchmarks"]], [NAME])
        [failed] = kept["invalid"]
        self.assertEqual(failed["benchmark"], "tern-core/shell")
        self.assertIn("exit code 1: thread-stream.jsonl: line 5: not a frame", failed["reason"])
        self.assertIn("- tern-core/shell: it failed with exit code 1", printed)

    def test_a_result_without_samples_is_invalid_not_fast(self):
        code, printed, kept = self.run_script(
            {NAME: self.printing(result(workload(samples=[])))}
        )
        self.assertEqual((code, kept["benchmarks"]), (1, []))
        self.assertNotIn("| Workload |", printed)
        self.assertIn("- tern-protocol/decode: shell-stream/envelope: it has no samples", printed)

    def test_a_missing_fixture_is_invalid(self):
        gone = workload(fixture="crates/protocol/tests/fixtures/gone.jsonl")
        code, _, kept = self.run_script({NAME: self.printing(result(gone))})
        self.assertEqual(code, 1)
        self.assertIn("could not read its fixture", kept["invalid"][0]["reason"])

    def test_a_benchmark_that_does_not_end_is_stopped(self):
        with mock.patch.object(benchmark, "RUN_SECONDS", 0.5):
            code, _, kept = self.run_script({NAME: "import time; time.sleep(60)"})
        self.assertEqual(code, 1)
        self.assertIn("did not end within 0.5 seconds", kept["invalid"][0]["reason"])

    def test_only_the_named_benchmarks_run(self):
        programs = {"tern-core/shell": "raise SystemExit(1)", NAME: self.printing(result())}
        code, _, kept = self.run_script(programs, NAME)
        self.assertEqual((code, len(kept["benchmarks"]), kept["invalid"]), (0, 1, []))

    def test_an_unknown_name_lists_the_benchmarks(self):
        with self.assertRaises(SystemExit) as stopped:
            self.run_script({NAME: self.printing(result())}, "tern-protocol/decoding")
        self.assertIn("No benchmark is named tern-protocol/decoding", str(stopped.exception))
        self.assertIn(NAME, str(stopped.exception))


class Table(unittest.TestCase):
    def test_a_time_is_shown_in_the_unit_it_fits(self):
        shown = {0.0438: "0.044 ns", 999: "999.000 ns", 4_764: "4.76 us"}
        shown.update({5_430_000: "5.43 ms", 2_500_000_000: "2.50 s"})
        for nanoseconds, text in shown.items():
            self.assertEqual(benchmark.duration(nanoseconds), text)

    def test_what_a_workload_does_not_count_or_repeat_has_no_number(self):
        found = {"benchmark": NAME, "version": 2}
        shown = benchmark.row(found, workload(counts={"messages": 3}, samples=[40_000]))
        self.assertTrue(shown.startswith("| tern-protocol/decode v2 |"))
        self.assertTrue(shown.endswith("| 3 messages | 4.00 us | - | - | - |"))


if __name__ == "__main__":
    unittest.main()
