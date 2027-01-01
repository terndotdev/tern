"""Tests for scripts/check-left-out-tests.py: when a `cfg` leaves a test out of
macOS, Linux or Windows, which line it then needs, how the modules of a crate are
followed, what else may leave something out of a system, and the counts in the
summary of a run.

usage: python3 -B -m unittest discover -s scripts -p 'test_*.py'
"""

import contextlib
import importlib.util
import io
import json
import re
import tempfile
import textwrap
import unittest
from pathlib import Path
from unittest import mock

SCRIPT = Path(__file__).with_name("check-left-out-tests.py")
spec = importlib.util.spec_from_file_location("check_left_out_tests", SCRIPT)
check = importlib.util.module_from_spec(spec)
spec.loader.exec_module(check)


def crate(**texts):
    """The tests of the crate `crates/a` with `texts`, by path with `__` for `/`."""
    files = {f"crates/a/{name.replace('__', '/')}.rs": text for name, text in texts.items()}
    return check.Tests(files)


def problems(**texts):
    """What is wrong in the crate, by `file:line`."""
    found = crate(**texts).problems
    return {f"{path.removeprefix('crates/a/')}:{line}": text for (path, line), text in found.items()}


def tests(body, attributes="#[cfg(test)]"):
    """A library whose module of tests holds `body`, which starts on line 3."""
    return f"{attributes}\nmod tests {{\n{body}\n}}\n"


class Reasons(unittest.TestCase):
    def left_out(self, condition, above="", test="#[test]\nfn a() {}"):
        """The line the check asks for above a test with this `cfg`, or None when it passes."""
        found = problems(src__lib=tests(f"{above}#[cfg({condition})]\n{test}"))
        if not found:
            return None
        self.assertEqual(len(found), 1, found)
        return next(iter(found.values())).rsplit("\n", 1)[1].strip()

    def test_the_line_names_the_systems_the_cfg_cannot_hold_on(self):
        for condition, systems in {
            "unix": "Windows",
            "windows": "macOS, Linux",
            'target_os = "macos"': "Linux, Windows",
            'not(target_os = "macos")': "macOS",
            'any(target_os = "linux", windows)': "macOS",
            'not(any(target_os = "linux", windows))': "Linux, Windows",
            'all(unix, not(target_os = "macos"))': "macOS, Windows",
            'all(test, any(target_os = "macos", all(unix, not(target_os = "linux"))))': "Linux, Windows",
            'target_family = "windows"': "macOS, Linux",
            'target_vendor = "apple"': "Linux, Windows",
            'target_os = "freebsd"': "macOS, Linux, Windows",
            "false": "macOS, Linux, Windows",
            # Over several lines and with a comment, as rustfmt leaves it.
            'any(\n    windows, // not a "reason"\n    target_os = "linux",\n)': "macOS",
        }.items():
            with self.subTest(condition):
                self.assertEqual(self.left_out(condition), f"// Not on {systems}: <why>")
                self.assertIsNone(self.left_out(condition, f"// Not on {systems}: it has none.\n"))

    def test_a_cfg_that_can_hold_on_all_three_needs_no_line(self):
        for condition in (
            "test",
            "any(unix, windows)",
            'any(target_os = "macos", target_os = "linux", target_os = "windows")',
            # No system: whether these hold is the same question on each.
            'feature = "testing"',
            'not(feature = "testing")',
            'target_arch = "x86_64"',
            "debug_assertions",
            'any(windows, feature = "testing")',
        ):
            with self.subTest(condition):
                self.assertIsNone(self.left_out(condition))

    def test_beside_a_feature_or_an_architecture_only_the_system_counts(self):
        for other in ('feature = "testing"', 'target_arch = "x86_64"', 'not(target_arch = "aarch64")'):
            with self.subTest(other):
                self.assertEqual(self.left_out(f"all(windows, {other})"), "// Not on macOS, Linux: <why>")

    def test_a_line_that_names_other_systems_fails_and_its_reason_is_kept(self):
        for said in ("Linux", "Linux, macOS", "macOS and Linux", "macOS, Linux, Windows", "macos, linux", ""):
            with self.subTest(said):
                asked = self.left_out("windows", f"// Not on {said}: they run no `.cmd`.\n")
                self.assertEqual(asked, "// Not on macOS, Linux: they run no `.cmd`.")

    def test_a_line_without_a_reason_fails(self):
        for why in ("", ":", ": ", ": <why>"):
            with self.subTest(why):
                self.assertEqual(self.left_out("unix", f"// Not on Windows{why}\n"), "// Not on Windows: <why>")

    def test_the_line_stands_right_above_the_cfg(self):
        line = "// Not on Windows: it has no login shell.\n"
        self.assertIsNotNone(self.left_out("unix", line + "\n"))
        self.assertEqual(problems(src__lib=tests(f"#[test]\n{line}#[cfg(unix)]\nfn a() {{}}")), {})
        found = problems(src__lib=tests(f"{line}#[test]\n#[cfg(unix)]\nfn a() {{}}"))
        self.assertEqual(sorted(found), ["src/lib.rs:3", "src/lib.rs:5"])

    def test_a_line_that_no_cfg_needs_any_more_fails(self):
        for attributes in ("#[test]", "#[cfg(any(unix, windows))]\n#[test]"):
            with self.subTest(attributes):
                found = problems(src__lib=tests(f"// Not on Windows: why.\n{attributes}\nfn a() {{}}"))
                self.assertEqual(list(found), ["src/lib.rs:3"])
                self.assertIn("Delete the line", found["src/lib.rs:3"])

    def test_each_cfg_has_a_line_of_its_own(self):
        two = (
            "// Not on Windows: one.\n#[cfg(not(windows))]\n"
            '// Not on macOS: two.\n#[cfg(not(target_os = "macos"))]\n#[test]\nfn a() {}'
        )
        self.assertEqual(problems(src__lib=tests(two)), {})
        found = problems(src__lib=tests(two.replace("// Not on macOS: two.\n", "")))
        self.assertEqual(list(found), ["src/lib.rs:5"])

    def test_every_kind_of_test_counts_and_other_code_does_not(self):
        for attribute in (
            "test",
            "tokio::test",
            'tokio::test(flavor = "multi_thread")',
            "gpui_kit::test",
            "::core::prelude::v1::test",
        ):
            with self.subTest(attribute):
                self.assertIsNotNone(self.left_out("unix", test=f"#[{attribute}]\nasync fn a() {{}}"))
        for code in ("fn a() {}", "use a::b;", "#[derive(Debug)]\nstruct A;", "const A: u8 = 1;"):
            with self.subTest(code):
                self.assertIsNone(self.left_out("unix", test=code))

    def test_a_test_that_one_system_ignores_is_left_out(self):
        found = problems(src__lib=tests('#[test]\n#[cfg_attr(windows, ignore = "slow, (so)")]\nfn a() {}'))
        self.assertIn("// Not on Windows: <why>", found["src/lib.rs:4"])
        self.assertEqual(problems(src__lib=tests('#[test]\n#[ignore = "by hand"]\nfn a() {}')), {})
        found = problems(src__lib=tests("#[cfg_attr(unix, tokio::test, allow(unused))]\nfn a() {}"))
        self.assertIn("// Not on Windows: <why>", found["src/lib.rs:3"])

    def test_a_cfg_that_does_not_read_as_one_is_named(self):
        self.assertIn("cannot read", problems(src__lib=tests("#[cfg(some(unix))]\n#[test]\nfn a() {}"))["src/lib.rs:3"])

    def test_what_looks_like_code_in_a_text_or_a_comment_is_none(self):
        body = 'const A: &str = r#"\n#[cfg(unix)]\n#[test]\nfn a() {}"#;\n/* #[cfg(unix)]\n#[test]\nfn b() {} */'
        self.assertEqual(problems(src__lib=tests(body)), {})


class Modules(unittest.TestCase):
    TEST = "#[test]\nfn a() {}\n"

    def test_a_module_of_tests_needs_a_line_and_its_tests_none(self):
        body = f'#[cfg(unix)]\nuse a::b;\n{self.TEST}'
        found = problems(src__lib=tests(body, "#[cfg(all(test, unix))]"))
        self.assertEqual(list(found), ["src/lib.rs:1"])
        self.assertIn("the module of tests `tests`", found["src/lib.rs:1"])
        reason = "// Not on Windows: why.\n#[cfg(all(test, unix))]"
        self.assertEqual(problems(src__lib=tests(body, reason)), {})

    def test_a_module_for_tests_that_holds_none_needs_no_line(self):
        self.assertEqual(problems(src__lib="#[cfg(all(test, unix))]\nmod fakes {\n    fn a() {}\n}\n"), {})

    def test_a_module_of_the_product_for_one_system_needs_none_nor_do_its_tests(self):
        linux = f'#[cfg(target_os = "linux")]\n{self.TEST}{tests(self.TEST)}'
        self.assertEqual(problems(src__lib='#[cfg(target_os = "linux")]\nmod linux;\n', src__linux=linux), {})

    def test_a_module_of_the_product_that_tests_build_everywhere_needs_none(self):
        lib = '#[cfg(any(windows, test))]\nmod png;\n#[cfg(any(windows, test))]\n#[path = "b/c.rs"]\nmod d;\n'
        found = crate(src__lib=lib, src__png=self.TEST, src__b__c=self.TEST)
        self.assertEqual(found.problems, {})
        self.assertEqual(found.counts(), dict.fromkeys(check.SYSTEMS, (2, 0)))

    def test_a_test_in_it_for_one_system_does(self):
        found = problems(src__lib="#[cfg(any(windows, test))]\nmod png;\n", src__png=f"#[cfg(windows)]\n{self.TEST}")
        self.assertEqual(list(found), ["src/png.rs:1"])

    def test_a_cfg_inside_another_counts_only_where_the_other_holds(self):
        inner = f'mod inner {{\n    #[cfg(target_os = "linux")]\n    {self.TEST}}}'
        found = problems(src__lib=tests(inner, "// Not on Windows: why.\n#[cfg(all(test, unix))]"))
        # It names every system its own `cfg` leaves out, as it is read beside that alone.
        self.assertIn("// Not on macOS, Windows: <why>", found["src/lib.rs:5"])
        same = f"#[cfg(unix)]\n{self.TEST}"
        self.assertEqual(problems(src__lib=tests(same, "// Not on Windows: why.\n#[cfg(all(test, unix))]")), {})

    def test_a_file_of_tests_for_one_system_has_its_line_at_its_own_cfg(self):
        for name in ("tests__unix", "tests__it__main"):
            with self.subTest(name):
                text = f"//! What it is.\n#![cfg(unix)]\n\n{self.TEST}"
                found = problems(**{name: text})
                self.assertEqual(list(found), [f"{name.replace('__', '/')}.rs:2"])
                reason = text.replace("#!", "// Not on Windows: why.\n#!")
                self.assertEqual(problems(**{name: reason}), {})
        found = problems(src__lib="#[cfg(test)]\nmod tests;\n", src__tests=f"#![cfg(unix)]\n{self.TEST}")
        self.assertEqual(list(found), ["src/tests.rs:1"])
        found = problems(src__lib=tests(f"#![cfg(unix)]\n{self.TEST}"))
        self.assertEqual(list(found), ["src/lib.rs:3"])

    def test_a_module_of_an_integration_test_needs_a_line(self):
        found = problems(tests__it__main="#[cfg(unix)]\nmod reads;\n#[cfg(unix)]\nmod common;\n",
                         tests__it__reads=self.TEST, tests__it__common="fn a() {}\n")
        self.assertEqual(list(found), ["tests/it/main.rs:1"])

    def test_every_module_of_a_file_that_runs_its_own_tests_needs_a_line(self):
        text = '#[cfg(target_os = "macos")]\nfn main() {}\n#[cfg(not(target_os = "macos"))]\nfn main() {}\n'
        text += '#[cfg(target_os = "macos")]\nmod mac {\n    pub fn a() {}\n}\n'
        found = problems(tests__web_view=text)
        self.assertEqual(list(found), ["tests/web_view.rs:5"])
        self.assertIn("// Not on Linux, Windows: <why>", found["tests/web_view.rs:5"])

    def test_modules_are_found_where_rustc_looks(self):
        one = f"#[cfg(unix)]\n{self.TEST}"
        for name, texts in {
            "src/a/b.rs": {"src__lib": "mod a;", "src__a": "mod b;"},
            "src/a/mod.rs": {"src__lib": "mod a;"},
            "src/a/b/c.rs": {"src__lib": "mod a { pub(crate) mod b { mod c; } }"},
            "src/x/y.rs": {"src__main": 'mod a;', "src__a": '#[path = "x/y.rs"]\nmod b;'},
            "src/x/z.rs": {"src__bin__p": '#[path = "../x/y.rs"]\nmod b;', "src__x__y": "mod z;"},
            "src/a/b/q.rs": {"src__lib": "mod a;", "src__a": 'mod b { #[path = "q.rs"] mod c; }'},
            "tests/it/r#x.rs".replace("r#", ""): {"tests__it__main": "mod r#x;"},
        }.items():
            with self.subTest(name):
                found = problems(**texts, **{name.removesuffix(".rs").replace("/", "__"): one})
                self.assertEqual(list(found), [f"{name}:1"])

    def test_a_path_for_each_system_is_followed_on_that_system(self):
        lib = ('#[cfg_attr(windows, path = "w.rs")]\n#[cfg_attr(target_os = "linux", path = "l.rs")]\nmod a;\n')
        found = crate(src__lib=lib, src__w=self.TEST, src__l=self.TEST * 2, src__a=f"#[cfg(unix)]\n{self.TEST}")
        self.assertEqual(found.problems, {})
        self.assertEqual({name: has for name, (has, _) in found.counts().items()},
                         {"macos": 1, "linux": 2, "windows": 1})

    def test_a_module_without_a_file_is_named(self):
        self.assertIn("found no file", problems(src__lib="fn a() {}\nmod gone;\n")["src/lib.rs:2"])
        # It is for none of the three, so nothing of theirs is missed.
        self.assertEqual(problems(src__lib='#[cfg(target_os = "ios")]\nmod ios;\n'), {})

    def test_a_file_two_crates_build_is_looked_at_once(self):
        found = check.Tests({
            "crates/a/src/lib.rs": f"#[cfg(unix)]\n{self.TEST}",
            "crates/b/src/main.rs": '#[cfg(not(feature = "split"))]\n#[path = "../../a/src/lib.rs"]\nmod a;\n',
        })
        self.assertEqual(len(found.problems), 1)
        self.assertEqual(found.counts(), {"macos": (1, 0), "linux": (1, 0), "windows": (0, 1)})


class Counts(unittest.TestCase):
    def test_a_test_counts_as_left_out_but_not_one_of_code_a_system_does_not_have(self):
        found = crate(src__lib='mod a;\n#[cfg(windows)]\nmod w;\n', src__w=Modules.TEST,
                      src__a=f"// Not on Windows: why.\n#[cfg(all(test, unix))]\nmod tests {{\n{Modules.TEST}"
                             f'// Not on macOS, Windows: why.\n#[cfg(target_os = "linux")]\n{Modules.TEST}}}\n')
        self.assertEqual(found.problems, {})
        self.assertEqual(found.counts(), {"macos": (1, 1), "linux": (2, 0), "windows": (1, 2)})

    def test_they_are_printed_beside_the_ones_the_change_started_from(self):
        now = crate(src__lib=Modules.TEST * 2)
        for before, change in ((3, "**-1** ⚠️"), (2, "+0"), (1, "+1"), (None, "")):
            files = {"crates/a/src/lib.rs": Modules.TEST * (before or 0)}
            with (
                self.subTest(before),
                mock.patch.object(check.base_commit, "find", return_value=before and "abc"),
                mock.patch.object(check, "committed", return_value=files),
            ):
                name, value = check.count(now).split("=", 1)
                self.assertEqual(name, "tests")
                expected = dict.fromkeys(check.SYSTEMS.values(), f"2 | {change} | 0")
                self.assertEqual(json.loads(value), expected)


class Summary(unittest.TestCase):
    """What `check` in ci.yml writes, from the outputs of the jobs before it."""

    COUNTS = json.dumps({"macOS": "7,000 | +0 | 43", "Linux": "7,100 | +0 | 48", "Windows": "6,900 | **-9** ⚠️ | 72"})
    JOBS = ("macos", "macos-retry", "linux-client-test", "linux-server", "windows-client-test", "windows-server-test")

    def rows(self, client="-p tern", tests=COUNTS, **jobs):
        """The table's last cells by system, or None without a table. `jobs` are the ones that ran,
        by name with `_` for `-`, each with its outputs."""
        workflow = (SCRIPT.parents[1] / ".github/workflows/ci.yml").read_text(encoding="utf-8")
        code = workflow.split("        shell: python3 {0}\n        run: |\n")[1].split("\n      - ")[0]
        needs = {name: {"result": "skipped", "outputs": {}} for name in self.JOBS}
        needs["changes"] = {"result": "success", "outputs": {"client": client, "node": "false"}}
        needs["common-lint"] = {"result": "success", "outputs": {"tests": tests} if tests else {}}
        for name, outputs in jobs.items():
            needs[name.replace("_", "-")] = {"result": "success", "outputs": outputs}
        with tempfile.TemporaryDirectory() as scratch:
            summary = Path(scratch, "summary")
            env = {"RESULTS": json.dumps(needs), "GITHUB_STEP_SUMMARY": str(summary)}
            with mock.patch.dict(check.os.environ, env):
                exec(textwrap.dedent(code), {})
            if not summary.exists():
                return None
            self.text = summary.read_text(encoding="utf-8")
        rows = [line.strip("| ").split(" | ") for line in self.text.splitlines() if line.startswith("| ")]
        return {cells[0]: cells[-1] for cells in rows[2:]}

    def test_it_adds_up_the_jobs_of_each_system(self):
        self.assertEqual(
            self.rows(
                macos={"ran": "7144", "skipped": "434", "node-ran": "12"},
                linux_client_test={"ran": "3815", "skipped": "421"},
                linux_server={"ran": "3353", "skipped": "14", "node-ran": "12"},
                windows_client_test={"ran": "3795", "skipped": "419"},
            ),
            {"macOS": "7,156 ran, 422 skipped", "Linux": "7,180 ran, 423 skipped", "Windows": "3,795 ran, 419 skipped"},
        )
        self.assertIn("| Windows | 6,900 | **-9** ⚠️ | 72 | 3,795 ran", self.text)

    def test_a_system_that_did_not_run_says_why(self):
        linux = {"linux_client_test": {"ran": "10", "skipped": "0"}}
        self.assertEqual(self.rows(**linux)["macOS"], "not run: the push to `main` runs them")
        self.assertEqual(self.rows(**linux)["Windows"], "none needed")
        self.assertEqual(self.rows(client="")["macOS"], "none needed")

    def test_a_job_that_stopped_before_its_tests_is_named(self):
        rows = self.rows(linux_client_test={"ran": "10", "skipped": "0"}, linux_server={}, windows_client_test={})
        self.assertEqual(rows["Linux"], "10 ran, 0 skipped; no count from linux-server, which did not get through its tests")
        self.assertEqual(rows["Windows"], "no count from windows-client-test, which did not get through its tests")

    def test_a_retry_of_macos_counts_in_its_place(self):
        self.assertEqual(self.rows(macos={}, macos_retry={"ran": "5", "skipped": "1"})["macOS"], "5 ran, 1 skipped")

    def test_without_the_codes_counts_the_run_still_shows(self):
        self.assertEqual(self.rows(tests=None, macos={"ran": "5"})["macOS"], "5 ran, 0 skipped")
        self.assertIn("| macOS | ? | ? | ? | 5 ran", self.text)

    def test_a_change_that_needs_no_job_has_no_table(self):
        self.assertIsNone(self.rows(client="", tests=None))


class WindowsSkips(unittest.TestCase):
    HEADER = "# What the list is\n# and how to use it.\n"

    def lines(self, text):
        return [line for _, line in check.check_windows_skips(text)]

    def test_a_group_starts_with_a_reason(self):
        self.assertEqual(self.lines(self.HEADER), [])
        self.assertEqual(self.lines(f"{self.HEADER}\n# Why. (#1)\nbinary_id(a)\nbinary_id(b)\n"), [])
        self.assertEqual(self.lines(f"{self.HEADER}\n# Why. (#1)\nbinary_id(a)\n\nbinary_id(b)\n"), [7])

    def test_what_the_file_says_of_itself_is_no_reason(self):
        self.assertEqual(self.lines(f"{self.HEADER}binary_id(a)\n"), [3])


class Scenario(unittest.TestCase):
    def test_a_step_may_name_the_system_only_in_a_message(self):
        text = (
            "// process.platform would tell.\n"
            "/** system.name too. */\n"
            "say(`${system.name}: passed`);\n"
            "await system.install(file);\n"
        )
        self.assertEqual(check.check_scenario("a.mjs", text), {})
        for code in (
            'if (process.platform === "win32") return;',
            "if (os.platform() !== x) return;",
            'if (this.system.name === "Linux") return;',
            "await this.system.install?.(file);",
        ):
            with self.subTest(code):
                self.assertEqual(list(check.check_scenario("a.mjs", text + code)), [("a.mjs", 5)])


class Tree(unittest.TestCase):
    """The check on this repository's own code."""

    @classmethod
    def setUpClass(cls):
        cls.files = check.working_tree()
        cls.tests = check.Tests(cls.files)

    def run_main(self, files):
        with (
            mock.patch.object(check, "working_tree", return_value=files),
            mock.patch.object(check.sys, "argv", ["check"]),
            contextlib.redirect_stderr(io.StringIO()) as errors,
            contextlib.redirect_stdout(io.StringIO()),
        ):
            return check.main(), errors.getvalue()

    def test_no_file_with_tests_is_missed(self):
        attribute = re.compile(r"^\s*#\[[\w:]*\btest\b", re.MULTILINE)
        missed = [path for path, text in self.files.items()
                  if path not in self.tests.read and attribute.search(text)]
        self.assertEqual(missed, [], "no crate declares these files as modules, so their tests never run")

    def test_it_fails_once_a_reason_is_taken_out(self):
        self.assertEqual(self.run_main(self.files)[0], 0)
        reason = re.compile(r"^ *// Not on Windows: .*\n(?= *#\[cfg\(unix\)\])", re.MULTILINE)
        path = next(path for path in sorted(self.tests.read) if reason.search(self.files[path]))
        code, said = self.run_main({**self.files, path: reason.sub("", self.files[path], count=1)})
        self.assertEqual(code, 1)
        self.assertIn(f"  {path}:", said)
        self.assertIn("      // Not on Windows: <why>\n", said)


if __name__ == "__main__":
    unittest.main()
