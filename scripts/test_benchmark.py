"""Tests for scripts/benchmark.py: which results count, what a failed benchmark
leaves, what a benchmark can reach, the turns two checkouts take, and the table.
The benchmarks are stand-ins that Python runs, so nothing is built.

usage: python3 scripts/test_benchmark.py
"""

import contextlib
import importlib.util
import io
import json
import os
import subprocess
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

    def test_a_count_may_be_nothing_but_is_never_a_part(self):
        for kind in (
            {"unit": "allocations"},
            {"unit": "statements"},
            {"unit": "steps"},
            {"unit": "bytes", "measure": benchmark.ALLOCATED},
            {"unit": "bytes", "measure": benchmark.ANSWER},
        ):
            with self.subTest(**kind):
                nothing = result(workload(samples=[0, 0], **kind))
                self.assertEqual(benchmark.read(json.dumps(nothing), NAME), nothing)
                for sample in (-1, 2.5, True):
                    self.refused(
                        result(workload(samples=[0, sample], **kind)), f"a sample is {sample!r}"
                    )

    def test_memory_says_which_measure_of_it_the_bytes_are(self):
        self.refused(result(workload(unit="bytes")), "measure is None")
        self.refused(result(workload(unit="bytes", measure="")), "measure is ''")
        memory = result(workload(unit="bytes", measure="physical footprint"))
        self.assertEqual(benchmark.read(json.dumps(memory), NAME), memory)
        # A process always holds some.
        held = workload(unit="bytes", measure="physical footprint", samples=[0])
        self.refused(result(held), "a sample is 0")

    def test_a_share_can_be_none_or_all_of_it_and_a_time_not_nothing(self):
        shares = result(workload(unit="share", samples=[0, 0.5, 1]))
        self.assertEqual(benchmark.read(json.dumps(shares), NAME), shares)
        self.refused(result(workload(unit="share", samples=[1.2])), "not a share from 0 to 1")
        self.refused(result(workload(samples=[0])), "0, not a positive number")

    def test_a_workload_without_a_number_is_named_with_the_reason(self):
        named = result(invalid=[{"workload": "reads/steps", "reason": "it is too old"}])
        self.assertEqual(benchmark.read(json.dumps(named), NAME), named)
        for missing, reason in (
            ("reads/steps", "invalid is 'reads/steps', not a list"),
            (["reads/steps"], "names no workload without a number"),
            ([{"workload": "reads/steps"}], "or not the reason"),
            ([{"workload": "", "reason": "it is too old"}], "names no workload"),
            (
                [{"workload": "shell-stream/envelope", "reason": "it is too old"}],
                "shell-stream/envelope has a number and is invalid",
            ),
        ):
            with self.subTest(missing=missing):
                self.refused(result(invalid=missing), reason)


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
        target = benchmark.Target("tern-protocol", "decode")
        program, profile = benchmark.built("\n".join(lines), target)
        self.assertEqual(program, "/target/decode")
        self.assertEqual(profile, {"name": "bench", "opt_level": "3", "debug_assertions": False})
        with self.assertRaises(benchmark.Invalid):
            benchmark.built("\n".join(lines[:3]), target)

    def test_a_driven_program_is_the_binary_that_ships(self):
        artifact = {
            "reason": "compiler-artifact",
            "target": {"kind": ["bin"], "name": "tern-server"},
            "profile": {"opt_level": "3"},
            "executable": "/target/release/tern-server",
        }
        program, profile = benchmark.built(
            json.dumps(artifact), benchmark.DRIVEN["tern-server/reads"]
        )
        self.assertEqual(program, "/target/release/tern-server")
        self.assertEqual(profile, {"name": "release", "opt_level": "3"})

    def test_bench_targets_and_driven_programs_are_benchmarks(self):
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
        decode = {NAME: benchmark.Target("tern-protocol", "decode")}
        self.assertEqual(benchmark.targets({"packages": packages}), decode)
        # A build from before the script has the program too.
        server = [{"name": "it", "kind": ["test"]}, {"name": "tern-server", "kind": ["bin"]}]
        packages.append({"name": "tern-server", "targets": server})
        self.assertEqual(
            benchmark.targets({"packages": packages}), {**decode, **benchmark.DRIVEN}
        )

    def test_every_script_is_there(self):
        for target in benchmark.DRIVEN.values():
            self.assertTrue(SCRIPT.with_name(target.script[0]).is_file())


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
            for name in ("APPDATA", "LOCALAPPDATA", "TMPDIR", "XDG_CONFIG_HOME", "XDG_RUNTIME_DIR"):
                self.assertTrue(Path(env[name]).is_dir())
                self.assertIn(Path(scratch), Path(env[name]).parents)
            self.assertEqual(env["TERN_KEYCHAIN"], "off")
            self.assertEqual(env["CARGO_HOME"], os.path.join(private["HOME"], ".cargo"))


class Checkouts(unittest.TestCase):
    """Two checkouts of a small workspace, which cargo builds in one target folder."""

    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name).resolve()
        benchmark.cargo_path.ensure()

    def checkout(self, name):
        """A checkout whose benchmark prints `name`, which it has from another crate."""
        root = self.folder / name
        toolchain = Path(benchmark.ROOT, "rust-toolchain.toml").read_text(encoding="utf-8")
        package = '[package]\nname = "{}"\nversion = "1.0.0"\nedition = "2024"\n'
        bench = '[dependencies]\nlabel = { path = "../label" }\n[[bench]]\nname = "decode"\n'
        files = {
            "rust-toolchain.toml": toolchain,
            "Cargo.toml": '[workspace]\nmembers = ["label", "protocol"]\nresolver = "3"\n',
            "Cargo.lock": 'version = 4\n[[package]]\nname = "label"\nversion = "1.0.0"\n'
            '[[package]]\nname = "tern-protocol"\nversion = "1.0.0"\ndependencies = ["label"]\n',
            "label/Cargo.toml": package.format("label"),
            "label/src/lib.rs": f'pub const NAME: &str = "{name}";\n',
            "protocol/Cargo.toml": package.format("tern-protocol") + bench + "harness = false\n",
            "protocol/src/lib.rs": "",
            "protocol/benches/decode.rs": 'fn main() { println!("{}", label::NAME); }\n',
        }
        for path, text in files.items():
            file = root / path
            file.parent.mkdir(parents=True, exist_ok=True)
            file.write_text(text, encoding="utf-8")
        return str(root)

    def test_a_side_measures_its_checkout_where_another_one_was_built_before(self):
        # The source of both is older than any build, which is what cargo goes by.
        roots = [self.checkout(name) for name in ("one", "two")]
        said = []
        with (
            open(self.folder / "log", "w", encoding="utf-8") as log,
            mock.patch.dict(os.environ, {"CARGO_TARGET_DIR": str(self.folder / "target")}),
            mock.patch.object(benchmark, "describe", lambda root: {}),
            contextlib.redirect_stderr(log),
        ):
            for root in (*roots, roots[0]):
                side = benchmark.Checkout(root, "reference")
                side.build([NAME], {})
                program, _ = side.programs[NAME]
                said.append(subprocess.run([program], capture_output=True, text=True).stdout)
        self.assertEqual(said, ["one\n", "two\n", "one\n"])

    def test_a_folder_that_keeps_an_older_build_measures_nothing(self):
        (self.folder / "target" / "benchmark-ab" / "reference").mkdir(parents=True)
        with (
            mock.patch.dict(os.environ, {"CARGO_TARGET_DIR": str(self.folder / "target")}),
            mock.patch.object(benchmark, "describe", lambda root: {}),
            mock.patch.object(benchmark.seed_target, "finish", lambda *_, **__: (101, "", "")),
            contextlib.redirect_stderr(io.StringIO()),
        ):
            side = benchmark.Checkout(self.checkout("one"), "reference")
            side.build([NAME], {})
        self.assertIn("cargo did not remove what is left", str(side.programs[NAME]))


class Script(unittest.TestCase):
    """The whole script, with each benchmark's program a line of Python."""

    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name)
        self.output = self.folder / "kept" / "result"

    def main(self, checkouts, *arguments):
        """Runs the script where each folder in `checkouts` holds a checkout, given
        as the code of its benchmarks by their names, or None for one that does not
        build. `built` then lists each build's checkout and target folder."""
        self.built = []

        def metadata(root, _cargo):
            return {"root": root, "target_directory": str(self.folder / "target")}

        def targets(metadata):
            return {
                name: benchmark.DRIVEN.get(name) or benchmark.Target(*name.split("/"))
                for name in checkouts[metadata["root"]]
            }

        def build(target, env, root):
            self.built.append((root, env.get("CARGO_TARGET_DIR")))
            name = f"{target.package}/{target.script[1] if target.script else target.name}"
            program = checkouts[root][name]
            if program is None:
                raise benchmark.Invalid("it did not build")
            return program, {"name": "bench"}

        finish = benchmark.seed_target.finish

        def start(command, *rest, **options):
            if command[1:] == ["--bench"]:
                command = [sys.executable, "-c", command[0]]
                options["cwd"] = self.folder
            elif command[2:3] == [str(SCRIPT.with_name("benchmark-server.mjs"))]:
                # A driver's stand-in is told what its script would be.
                command = [sys.executable, "-c", *command[3:]]
            return finish(command, *rest, **options)

        printed, errors = io.StringIO(), io.StringIO()
        with contextlib.ExitStack() as patches:
            for holder, name, value in (
                (benchmark.workspace_crates, "metadata", metadata),
                (benchmark, "targets", targets),
                (benchmark, "forget", lambda root, env: None),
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
        return code, printed.getvalue()

    @staticmethod
    def describe(root):
        return {
            "commit": "abc123" if root == benchmark.ROOT else os.path.basename(root),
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


class OneCheckout(Script):
    def run_script(self, programs, *arguments):
        """Runs the script on `programs`, the code of each benchmark by its name."""
        code, printed = self.main({benchmark.ROOT: programs}, *arguments)
        return code, printed, json.loads(self.output.read_text(encoding="utf-8"))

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

    def test_a_workload_a_benchmark_has_no_number_for_does_not_take_the_others_along(self):
        lacking = {"workload": "shell-stream/steps", "reason": "it does not count"}
        code, printed, kept = self.run_script({NAME: self.printing(result(invalid=[lacking]))})
        self.assertEqual(code, 1)
        self.assertEqual(kept["invalid"], [{"benchmark": NAME, **lacking}])
        self.assertNotIn("invalid", kept["benchmarks"][0])
        self.assertIn("| shell-stream/envelope v1 |", printed)
        self.assertIn(f"- {NAME} shell-stream/steps: it does not count", printed)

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

    def test_a_driven_benchmark_needs_node(self):
        driven = {"tern-server/reads": self.printing({}), NAME: self.printing(result())}
        with mock.patch.object(benchmark, "node", lambda: None):
            code, _, kept = self.run_script(driven)
        self.assertEqual((code, len(kept["benchmarks"])), (1, 1))
        self.assertIn("it needs Node", kept["invalid"][0]["reason"])

    def test_only_the_named_benchmarks_run(self):
        programs = {"tern-core/shell": "raise SystemExit(1)", NAME: self.printing(result())}
        code, _, kept = self.run_script(programs, NAME)
        self.assertEqual((code, len(kept["benchmarks"]), kept["invalid"]), (0, 1, []))

    def test_an_unknown_name_lists_the_benchmarks(self):
        with self.assertRaises(SystemExit) as stopped:
            self.run_script({NAME: self.printing(result())}, "tern-protocol/decoding")
        self.assertIn("No benchmark is named tern-protocol/decoding", str(stopped.exception))
        self.assertIn(NAME, str(stopped.exception))


class TwoCheckouts(Script):
    """--ab, on two folders that stand in for the checkouts."""

    def run_ab(self, reference, candidate, *arguments):
        """Runs both and returns the exit code and each turn's result by its file."""
        self.folders = [str(self.folder / name) for name in ("reference", "candidate")]
        for folder in self.folders:
            fixture = Path(folder, FIXTURE)
            fixture.parent.mkdir(parents=True)
            fixture.write_text(folder, encoding="utf-8")
        checkouts = dict(zip(self.folders, (reference, candidate)))
        code, printed = self.main(checkouts, "--ab", *self.folders, *arguments)
        self.assertEqual(printed, "")
        return code, {
            path.name: json.loads(path.read_text(encoding="utf-8"))
            for path in sorted(self.output.iterdir())
        }

    def test_both_are_built_once_and_then_run_by_turns(self):
        programs = {NAME: self.printing(result())}
        code, kept = self.run_ab(programs, programs)
        self.assertEqual(code, 0)
        sides = ["reference", "candidate", "candidate", "reference"] * 2
        self.assertEqual(list(kept), [f"{turn}-{side}.json" for turn, side in enumerate(sides, 1)])
        self.assertEqual([turn["metadata"]["commit"] for turn in kept.values()], sides)
        # Not one target folder, where each build would replace the other's.
        self.assertEqual([root for root, _ in self.built], self.folders)
        self.assertEqual(len({target for _, target in self.built}), 2)

    def test_each_side_runs_in_its_own_checkout(self):
        programs = {NAME: self.printing(result())}
        _, kept = self.run_ab(programs, programs)
        digests = [
            turn["benchmarks"][0]["workloads"][0]["fixture_sha256"] for turn in kept.values()
        ]
        self.assertEqual(digests[0], digests[3])
        self.assertNotEqual(digests[0], digests[1])

    def test_a_driven_program_of_either_side_is_measured_on_the_same_data(self):
        name = "tern-server/reads"
        document = result(workload(fixture="README.md"), benchmark=name)
        # Neither checkout has the file, only the one the script is in.
        asked = "import sys; assert sys.argv[1:] == ['reads']; "
        programs = {name: asked + self.printing(document)}
        with mock.patch.object(benchmark, "node", lambda: "node"):
            code, kept = self.run_ab(programs, programs)
        self.assertEqual(code, 0)
        digests = {
            turn["benchmarks"][0]["workloads"][0]["fixture_sha256"] for turn in kept.values()
        }
        self.assertEqual(digests, {benchmark.digest("README.md", benchmark.ROOT)})

    def test_a_benchmark_one_side_lacks_or_cannot_build_does_not_stop_the_others(self):
        working = {NAME: self.printing(result())}
        code, kept = self.run_ab(working, {**working, "tern-core/new": None})
        self.assertEqual(code, 1)
        for name, turn in kept.items():
            self.assertEqual([found["benchmark"] for found in turn["benchmarks"]], [NAME])
            lacking = [{"benchmark": "tern-core/new", "reason": "it did not build"}]
            self.assertEqual(turn["invalid"], lacking if "candidate" in name else [])

    def test_results_that_are_there_already_are_not_mixed_with_new_ones(self):
        self.output.mkdir(parents=True)
        old = self.output / "1-reference.json"
        old.write_text("{}", encoding="utf-8")
        programs = {NAME: self.printing(result())}
        with self.assertRaises(SystemExit) as stopped:
            self.run_ab(programs, programs)
        self.assertIn("already holds files", str(stopped.exception))
        self.assertEqual((self.built, old.read_text(encoding="utf-8")), ([], "{}"))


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

    def test_memory_and_single_workloads_without_a_number_are_named(self):
        idle = workload(counts={"threads": 2}, unit="bytes", measure="footprint", passes=1)
        idle["samples"] = [120_000_000, 124_000_000]
        lacking = {"benchmark": NAME, "workload": "loaded/app", "reason": "it opens\n no thread"}
        on = {"commit": "a", "uncommitted_changes": False, "cpu": "A CPU", "os": "Linux"}
        on.update(arch="x86_64", runner_image=None, rustc="rustc 1.99.0")
        shown = benchmark.table(
            {"metadata": on, "benchmarks": [result(idle)], "invalid": [lacking]}
        )
        self.assertIn("| 2 threads | 122.00 MB | - | - |", shown)
        self.assertIn("\n\nMemory is the footprint of each process.\n", shown)
        self.assertIn(f"- {NAME} loaded/app: it opens no thread\n", shown)

    def test_counts_are_whole_and_memory_is_shown_in_the_unit_it_fits(self):
        for value, unit, text in (
            (0, "allocations", "0"),
            (12_345, "allocations", "12,345"),
            (0.1244, "allocations", "0.124"),
            (0, "bytes", "0 B"),
            (999, "bytes", "999 B"),
            (12_345, "bytes", "12.35 kB"),
            (121_000_000, "bytes", "121.00 MB"),
        ):
            with self.subTest(value=value, unit=unit):
                self.assertEqual(benchmark.amount(value, unit), text)

    def test_each_measure_has_a_table_of_its_own(self):
        made = {"warm_up": 0, "passes": 1}
        same = workload(id="a/allocations", unit="allocations", samples=[1000, 1000], **made)
        other = workload(id="b/allocations", unit="allocations", samples=[1000, 1010], **made)
        size = workload(
            id="a/allocated-bytes",
            unit="bytes",
            measure=benchmark.ALLOCATED,
            samples=[100_000, 100_001],
            **made,
        )
        on = {"commit": "a", "uncommitted_changes": False, "cpu": "A CPU", "os": "Linux"}
        on.update(arch="x86_64", runner_image=None, rustc="rustc 1.99.0")
        found = result(workload(id="a"), same, size, workload(id="b"), other)
        shown = benchmark.table({"metadata": on, "benchmarks": [found], "invalid": []})
        _, time, allocations, allocated = shown.split("\n### ")
        self.assertEqual((time.splitlines()[0], time.count("4.00 us")), ("Time", 2))
        self.assertEqual(allocations.splitlines()[0], "Allocations")
        self.assertIn("| a/allocations v1 |", allocations)
        self.assertIn("| 1,000 | 250 | 1 | none |\n", allocations)
        # One that does not allocate the same every time says so, however little it is.
        self.assertIn("| 1,005 | 251.250 | 1.005 | varies by 1.0% |", allocations)
        self.assertEqual(allocated.splitlines()[0], "Allocated bytes")
        self.assertIn("| 100.00 kB | 25.00 kB | 100.001 B | varies by less than 0.1% |", allocated)

    def test_what_a_database_did_and_the_size_of_an_answer_are_counts(self):
        for kind, title in (
            ({"unit": "statements"}, "Statements"),
            ({"unit": "steps"}, "Steps"),
            ({"unit": "bytes", "measure": benchmark.ANSWER}, "Answer bytes"),
        ):
            with self.subTest(title=title):
                found = workload(passes=1, samples=[430, 430], **kind)
                self.assertTrue(benchmark.counted(found))
                self.assertEqual(benchmark.title(found), title)
                self.assertEqual(benchmark.measured([found]), [])


if __name__ == "__main__":
    unittest.main()
