"""Tests for scripts/benchmark_results.py: that the published charts and tables are what
their samples say, what is kept of a run, and that a number that is missing or cannot be
compared shows as that. The results are written here.

usage: python3 scripts/test_benchmark_results.py
"""

import contextlib
import importlib.util
import io
import json
import sys
import tempfile
import unittest
import xml.etree.ElementTree as ElementTree
from pathlib import Path

SCRIPT = Path(__file__).with_name("benchmark_results.py")
spec = importlib.util.spec_from_file_location("benchmark_results", SCRIPT)
results = importlib.util.module_from_spec(spec)
spec.loader.exec_module(results)

SVG = "{http://www.w3.org/2000/svg}"
RUN = 7
TIME = "tern/scrolling work/frame-p95"
SHARE = "tern/scrolling work/frames-late"
READ = "tern-server/reads long-thread/bounded"
# The median of each turn, in milliseconds, by turns A B B A A B B A.
A, B = [10.0, 10.1, 10.2, 10.3], [5.0, 5.1, 5.2, 5.3]


def workload(name, samples, unit="ns"):
    return {
        "id": name.split(" ")[1],
        "version": 1,
        "counts": {"frames": 2},
        "unit": unit,
        "warm_up": 0,
        "passes": 1,
        "samples": samples,
        "frames": [[1, 2]],
    }


def turn(side, works, invalid=(), **metadata):
    """What a run of one side keeps, with a list of samples for each workload."""
    benchmarks = {}
    for name, samples in works.items():
        unit = "share" if name == SHARE else "ns"
        benchmarks.setdefault(name.split(" ")[0], []).append(workload(name, samples, unit))
    return {
        "format": 1,
        "started": "2026-12-31T000000Z",
        "metadata": {
            "commit": ("a" if side == "reference" else "b") * 40,
            "uncommitted_changes": False,
            "rustc": "rustc 1.99.1",
            "compiler_flags": "",
            "node": "v26.13.1",
            "os": "Linux 7.0",
            "arch": "x86_64",
            "cpu": "A CPU",
            "cores": 4,
            "runner_image": "ubuntu24 1",
            **metadata,
        },
        "benchmarks": [
            {"format": 1, "benchmark": name, "version": 1, "profile": "release", "workloads": found}
            for name, found in benchmarks.items()
        ],
        "invalid": list(invalid),
    }


def both(reference, candidate, name=TIME):
    """Four turns of each side, with two samples around each median, in milliseconds."""
    turns = {}
    for side, medians in (("reference", reference), ("candidate", candidate)):
        for number, median in enumerate(medians, 1):
            samples = [(median - 0.05) * 1e6, (median + 0.05) * 1e6]
            turns[f"{number}-{side}.json"] = turn(side, {name: samples})
    return turns


class Folder(unittest.TestCase):
    """A folder like docs/performance with one result, and one with the run's artifacts."""

    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name)
        self.folder, self.source = self.root / "performance", self.root / "run"
        self.result = {
            "name": "one",
            "title": "#1, a <change>",
            "reference": "before",
            "candidate": "after",
            "comparisons": [{"label": "1st run", "run": RUN}],
            "panels": [{"title": "Time to draw", "workloads": {TIME: "95th percentile"}}],
            "table_only": {},
        }

    def publish(self, turns, part="desktop-"):
        """Keeps the turns, the same of every system, and draws them."""
        self.folder.mkdir(exist_ok=True)
        self.configure()
        blocks = [
            f"<!-- result one {system} -->\nold\n<!-- end of result -->"
            for system in results.SYSTEMS
        ]
        page = "Said by a person.\n\n" + "\n\n".join(blocks) + "\n\nAnd this.\n"
        (self.folder / "results.md").write_text(page, encoding="utf-8", newline="\n")
        for system in results.SYSTEMS:
            kept = self.source / f"benchmarks-{part}{system}" / "results"
            kept.mkdir(parents=True, exist_ok=True)
            for name, content in turns.items():
                (kept / name).write_text(json.dumps(content), encoding="utf-8")
        results.keep(str(self.folder), RUN, str(self.source))
        self.assertEqual(self.draw()[0], 0)

    def configure(self):
        text = json.dumps({"format": 1, "results": [self.result]})
        (self.folder / "results.json").write_text(text, encoding="utf-8")

    def draw(self, check=False):
        said = io.StringIO()
        with contextlib.redirect_stdout(said):
            code = results.draw(str(self.folder), check)
        return code, said.getvalue()

    def page(self):
        return (self.folder / "results.md").read_text(encoding="utf-8")

    def chart(self, theme="light"):
        return ElementTree.parse(self.folder / f"charts/one-Linux-{theme}.svg").getroot()

    def words(self):
        return [found.text for found in self.chart().iter(f"{SVG}text")]

    def sample_file(self, part="desktop-"):
        return self.folder / f"samples/{RUN}/benchmarks-{part}Linux.json"


class Published(unittest.TestCase):
    def test_what_is_published_is_what_its_samples_say(self):
        said = io.StringIO()
        with contextlib.redirect_stdout(said):
            code = results.draw(results.FOLDER, check=True)
        self.assertEqual((code, said.getvalue()), (0, ""))

    def test_every_chart_is_svg_whose_text_is_inside_it(self):
        charts = sorted(Path(results.FOLDER, "charts").glob("*.svg"))
        self.assertTrue(charts)
        for path in charts:
            with self.subTest(path.name):
                root = ElementTree.parse(path).getroot()
                for said in root.iter(f"{SVG}text"):
                    # A letter of the widest usual font at 12 px is about 7 wide.
                    size = 9.5 if said.get("class") == "title" else 7
                    x, wide = float(said.get("x")), size * len(said.text)
                    before = {"end": wide, "middle": wide / 2}.get(said.get("text-anchor"), 0)
                    self.assertGreaterEqual(x - before, 0, said.text)
                    self.assertLessEqual(x - before + wide, results.WIDTH, said.text)


class Keep(Folder):
    def test_only_the_published_workloads_stay_with_all_their_samples(self):
        turns = both(A, B)
        other = workload("tern/scrolling messages/frame-p95", [1, 2])
        for kept in turns.values():
            kept["benchmarks"][0]["workloads"].append(other)
            kept["invalid"] = [
                {"benchmark": "tern/scrolling", "workload": "pages/frame-p95", "reason": "no"},
                {"benchmark": "tern/memory", "reason": "no"},
            ]
        self.publish(turns)
        kept = json.loads(self.sample_file().read_text(encoding="utf-8"))["turns"]
        self.assertEqual(list(kept), sorted(turns))
        first = kept["1-reference.json"]
        [work] = first["benchmarks"][0]["workloads"]
        wanted = turns["1-reference.json"]["benchmarks"][0]["workloads"][0]
        self.assertEqual(work, {k: v for k, v in wanted.items() if k != "frames"})
        self.assertEqual(first["metadata"], turns["1-reference.json"]["metadata"])
        self.assertEqual(first["invalid"], [])

    def test_a_run_nothing_names_and_an_artifact_that_is_not_there_are_refused(self):
        self.publish(both(A, B))
        with self.assertRaisesRegex(results.Problem, "names no run 8"):
            results.keep(str(self.folder), 8, str(self.source))
        with self.assertRaisesRegex(results.Problem, "no results in benchmarks-desktop-Linux"):
            results.keep(str(self.folder), RUN, str(self.root / "empty"))


class Draw(Folder):
    def test_the_numbers_come_from_the_samples(self):
        self.publish(both(A, B))
        row = "| 95th percentile (`tern/scrolling work/frame-p95`) | 1st run | 10.15 ms | 5.15 ms "
        self.assertIn(row + "| -49.3% | 3.0% | 8 + 8 | **faster** |", self.page())
        self.assertIn("10.15 ms → 5.15 ms", self.words())
        self.assertIn("-49.3%, faster", self.words())
        self.assertIn(f"actions/runs/{RUN}", self.page())
        self.assertIn("A CPU, 4 cores, ubuntu24 1", self.page())

    def test_marks_stand_where_the_axis_says(self):
        self.publish(both(A, B))
        # The axis goes from 0 to 15 ms.
        marks = [float(at.get("cx")) for at in self.chart().iter(f"{SVG}circle")][2:]
        wide = results.RIGHT - results.LEFT
        wanted = [round(results.LEFT + median / 15 * wide, 1) for median in (*A, *B)]
        self.assertEqual(marks, wanted)
        for tick in ("0", "5", "10", "15"):
            self.assertIn(tick, self.words())

    def test_a_chart_is_in_both_themes_and_its_text_is_escaped(self):
        self.publish(both(A, B))
        light, dark = (self.chart(theme) for theme in ("light", "dark"))
        words = [[found.text for found in chart.iter(f"{SVG}text")] for chart in (light, dark)]
        self.assertEqual(*words)
        self.assertIn("#1, a <change>, on Linux", words[0])
        colors = [chart.find(f"{SVG}rect").get("fill") for chart in (light, dark)]
        self.assertEqual(colors, ["#ffffff", "#0d1117"])

    def test_a_relative_panel_shows_the_change_against_the_reference(self):
        self.result["panels"][0]["relative"] = True
        self.publish(both(A, B))
        self.assertIn("change, %", self.words())
        self.assertIn("-60", self.words())
        self.assertIn("20", self.words())

    def test_two_units_do_not_share_an_axis(self):
        turns = both(A, B)
        for kept in turns.values():
            kept["benchmarks"][0]["workloads"].append(workload(SHARE, [0.1, 0.1], "share"))
        self.result["panels"][0]["workloads"][SHARE] = "Late"
        with self.assertRaisesRegex(results.Problem, "'Time to draw' has ns and share on one axis"):
            self.publish(turns)

    def test_an_invalid_workload_has_its_reason_and_no_number(self):
        turns = both(A, B)
        reason = "a page was <blank>"
        for name, kept in turns.items():
            samples = [1e6, 1e6]
            kept["benchmarks"].append(turn("reference", {READ: samples})["benchmarks"][0])
            if name == "2-candidate.json":
                kept["benchmarks"] = kept["benchmarks"][1:]
                failed = {"benchmark": "tern/scrolling", "workload": "work/frame-p95"}
                kept["invalid"] = [{**failed, "reason": reason}]
        self.result["table_only"] = {"tern/scrolling work/frame-median": "Median"}
        self.publish(turns)
        said = "the candidate's 2-candidate.json is invalid: a page was &lt;blank&gt;"
        self.assertIn(said, self.page())
        self.assertNotIn("10.15 ms", self.page())
        # Nothing of the panel has a number, so there is no chart either.
        self.assertFalse((self.folder / "charts").exists())
        self.assertNotIn("<picture>", self.page())

    def test_a_row_without_a_number_stays_in_the_chart(self):
        turns = both(A, B)
        for kept in turns.values():
            kept["invalid"] = [
                {"benchmark": "tern/scrolling", "workload": "work/frames-late", "reason": "why"}
            ]
        self.result["panels"][0]["workloads"][SHARE] = "Late"
        self.publish(turns)
        self.assertIn("no number, see the reason", self.words())
        self.assertIn(f"`{SHARE}`: the reference's 1-reference.json is invalid: why", self.page())

    def test_an_earlier_result_stays_beside_one_of_a_newer_version(self):
        self.publish(both(A, B))
        earlier = self.page()
        row = next(line for line in earlier.splitlines() if "| 1st run |" in line)
        newer = both(B, A)
        for kept in newer.values():
            kept["benchmarks"][0]["version"] = 2
        text = json.dumps({"format": 1, "turns": newer})
        for system in results.SYSTEMS:
            path = self.folder / f"samples/8/benchmarks-desktop-{system}.json"
            path.parent.mkdir(exist_ok=True)
            path.write_text(text, encoding="utf-8")
        self.result["comparisons"].append({"label": "2nd run", "run": 8})
        self.configure()
        self.draw()
        # Each run compares its own two builds, so the version of another changes nothing.
        self.assertIn(row, self.page())
        self.assertIn("| 2nd run | 5.15 ms | 10.15 ms | +97.1% |", self.page())
        self.assertIn("10.15 ms → 5.15 ms", self.words())
        self.assertIn("5.15 ms → 10.15 ms", self.words())

    def test_two_versions_in_one_comparison_give_no_number(self):
        turns = both(A, B)
        for name, kept in turns.items():
            kept["benchmarks"][0]["version"] = 2 if "candidate" in name else 1
        self.publish(turns)
        self.assertIn("its version is 1 in the reference's 1-reference.json and 2 in", self.page())
        self.assertNotIn("10.15 ms", self.page())

    def test_samples_of_two_machines_or_of_unsaved_code_are_refused(self):
        for about, message in (
            ({"cpu": "Another"}, "two machines"),
            ({"uncommitted_changes": True}, "uncommitted"),
        ):
            turns = both(A, B)
            turns["4-candidate.json"]["metadata"].update(about)
            with self.subTest(message), self.assertRaisesRegex(results.Problem, message):
                self.publish(turns)

    def test_drawing_keeps_what_a_person_wrote_and_changes_nothing_twice(self):
        self.publish(both(A, B))
        page = self.page()
        self.assertTrue(page.startswith("Said by a person.\n"))
        self.assertTrue(page.endswith("\n\nAnd this.\n"))
        self.assertNotIn("\nold\n", page)
        self.draw()
        self.assertEqual(self.page(), page)

    def test_the_page_and_the_results_have_to_name_the_same(self):
        self.publish(both(A, B))
        page = self.page().replace("result one Windows", "result two Windows")
        (self.folder / "results.md").write_text(page, encoding="utf-8")
        with self.assertRaisesRegex(results.Problem, "'one Windows', 'two Windows'"):
            self.draw()


class Check(Folder):
    def setUp(self):
        super().setUp()
        self.publish(both(A, B))

    def test_nothing_is_said_when_all_is_right(self):
        self.assertEqual(self.draw(check=True), (0, ""))

    def test_a_number_typed_in_is_found(self):
        page = self.page().replace("-49.3%", "-59.3%", 1)
        (self.folder / "results.md").write_text(page, encoding="utf-8", newline="\n")
        code, said = self.draw(check=True)
        self.assertEqual(code, 1)
        self.assertIn("results.md is not what the samples", said)
        self.assertEqual(self.page(), page)

    def test_a_changed_sample_shows_in_the_page_and_in_the_charts(self):
        text = self.sample_file().read_text(encoding="utf-8")
        self.sample_file().write_text(text.replace("5050000.0", "9050000.0"), encoding="utf-8")
        said = self.draw(check=True)[1]
        for name in ("results.md", "charts/one-Linux-light.svg", "charts/one-Linux-dark.svg"):
            self.assertIn(f"{name} is not", said)
        self.assertNotIn("one-macOS", said)

    def test_a_file_nothing_uses_is_named(self):
        (self.folder / "charts/old-Linux-light.svg").write_text("", encoding="utf-8")
        (self.folder / "samples/6").mkdir()
        (self.folder / "samples/6/benchmarks-Linux.json").write_text("", encoding="utf-8")
        code, said = self.draw(check=True)
        self.assertEqual(code, 1)
        self.assertIn("charts/old-Linux-light.svg", said)
        self.assertIn("samples/6/benchmarks-Linux.json", said)


class Axes(unittest.TestCase):
    def test_ticks_are_round_and_hold_every_value(self):
        for low, high, wanted in (
            (0, 11.8, [0, 5, 10, 15]),
            (-26, 31, [-40, -20, 0, 20, 40]),
            (0, 0, [0, 1]),
        ):
            with self.subTest((low, high)):
                self.assertEqual(results.Axis(low, high).ticks(), wanted)

    def test_a_value_beyond_the_axis_stands_at_its_end(self):
        axis = results.Axis(0, 10)
        self.assertEqual([axis.at(-5), axis.at(50)], [results.LEFT, results.RIGHT])


if __name__ == "__main__":
    sys.exit(unittest.main())
