"""Tests for scripts/check-layers.py: which lines count as non-test, when a
crate is over its budget, that a crate's integration tests stay one binary, what
tern-state may use, which fields the window is made of, that no part of what the state
gives is left out, and that the list of crates allowed over their budget only shrinks.

usage: python3 -B -m unittest discover -s scripts -p 'test_*.py'
"""

import contextlib
import importlib.util
import io
import os
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest import mock

import crate_size

SCRIPT = Path(__file__).with_name("check-layers.py")
spec = importlib.util.spec_from_file_location("check_layers", SCRIPT)
check_layers = importlib.util.module_from_spec(spec)
spec.loader.exec_module(check_layers)


class NonTestLines(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.crate = Path(folder.name)

    def count(self, **files):
        for name, source in files.items():
            path = self.crate / "src" / (name.replace("__", "/") + ".rs")
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(source)
        return crate_size.non_test_lines(str(self.crate))

    def test_comments_and_blank_lines_count_and_test_modules_do_not(self):
        source = "//! Doc.\n\nfn a() {}\n\n#[cfg(test)]\nmod tests {\n    fn b() {}\n}\n"
        self.assertEqual(self.count(lib=source), 4)

    def test_only_src_counts(self):
        (self.crate / "tests").mkdir()
        (self.crate / "tests" / "all.rs").write_text("fn a() {}\n")
        self.assertEqual(self.count(lib="fn a() {}\n"), 1)

    def test_a_test_modules_files_do_not_count(self):
        self.assertEqual(
            self.count(
                lib="mod a;\n#[cfg(test)]\nmod tests;\n",
                tests="mod more;\n",
                tests__more="fn a() {}\n",
                a='#[cfg(test)]\n#[path = "a_checks.rs"]\nmod tests;\n#[cfg(test)]\nmod fakes;\n',
                a_checks="fn a() {}\n",
                a__fakes="fn a() {}\n",
                fakes="fn counted() {}\n",
            ),
            2,
        )

    def test_a_file_that_is_all_tests_does_not_count(self):
        self.assertEqual(self.count(lib="fn a() {}\n", a="#![cfg(test)]\nfn a() {}\n"), 1)

    def test_brackets_in_text_do_not_end_a_test_module(self):
        source = (
            "#[cfg(test)]\nmod tests {\n"
            "    const A: &str = \"}\";\n    const B: &str = r#\"}\"}\"#;\n"
            "    const C: char = '}'; // }\n    fn d<'a>(a: &'a str) {}\n}\nfn e() {}\n"
        )
        self.assertEqual(self.count(lib=source), 1)

    def test_a_field_ends_at_its_comma_and_a_function_does_not(self):
        source = (
            "struct A {\n    #[cfg(test)]\n    pub a: u8,\n    b: u8,\n}\n"
            "#[cfg(test)]\nfn c<A, B>(\n    a: A,\n    b: B,\n) {\n}\n"
        )
        self.assertEqual(self.count(lib=source), 3)

    def test_code_other_builds_compile_counts(self):
        for condition in (
            'any(test, feature = "testing")',
            "not(test)",
            'any(target_os = "macos", test)',
            'feature = "test"',
        ):
            with self.subTest(condition):
                self.assertEqual(self.count(lib=f"#[cfg({condition})]\nfn a() {{}}\n"), 2)
        self.assertEqual(self.count(lib="#[cfg(all(unix, test))]\nfn a() {}\n"), 0)


class Dependents(unittest.TestCase):
    def test_normal_and_build_dependencies_count_once_and_dev_ones_do_not(self):
        def package(name, *dependencies):
            return {
                "name": name,
                "dependencies": [{"name": on, "kind": kind} for on, kind in dependencies],
            }

        packages = [
            package("wire"),
            package("a", ("wire", None), ("wire", "build"), ("wire", "dev"), ("serde", None)),
            package("b", ("wire", "build")),
            package("c", ("wire", "dev")),
        ]
        self.assertEqual(
            check_layers.count_dependents(packages), {"wire": 2, "a": 0, "b": 0, "c": 0}
        )


class ServerEdges(unittest.TestCase):
    TAGS = {
        "tern-server": {"layer": "server", "tier": "app"},
        "tern-protocol": {"layer": "foundation"},
        "tern-process-memory": {"layer": "foundation"},
        "tern-ui": {"layer": "foundation"},
    }

    def why(self, source, target):
        return check_layers.broken_rule(source, target, self.TAGS, False)

    def test_the_server_uses_only_the_foundation_it_shares_with_the_app(self):
        self.assertIsNone(self.why("tern-server", "tern-protocol"))
        self.assertIsNone(self.why("tern-server", "tern-process-memory"))
        self.assertEqual(
            self.why("tern-server", "tern-ui"),
            "the server uses only its own crates, tern-protocol and tern-process-memory",
        )

    def test_what_they_share_does_not_use_the_server(self):
        self.assertIsNotNone(self.why("tern-process-memory", "tern-server"))


class State(unittest.TestCase):
    TAGS = {
        "tern": {"layer": "app"},
        "tern-state": {"layer": "app"},
        "tern-git": {"layer": "feature", "feature": "git", "part": "logic"},
        "tern-git-view": {"layer": "feature", "feature": "git", "part": "view"},
        "tern-sidebar-interface": {"layer": "feature", "feature": "sidebar", "part": "interface"},
        "tern-core": {"layer": "core"},
        "tern-backend": {"layer": "core"},
        "tern-l10n": {"layer": "foundation"},
        "tern-protocol": {"layer": "foundation"},
        "tern-ui": {"layer": "foundation"},
    }

    def why(self, source, target, dev=False):
        return check_layers.broken_rule(source, target, self.TAGS, dev)

    def test_the_state_uses_the_features_logic_and_the_crates_below_it_without_gpui(self):
        for target in ("tern-core", "tern-l10n", "tern-protocol", "tern-git"):
            with self.subTest(target):
                self.assertIsNone(self.why("tern-state", target))
        for target in ("tern-ui", "tern-git-view", "tern-sidebar-interface", "tern-backend", "tern"):
            for dev in (False, True):
                with self.subTest(target, dev=dev):
                    self.assertIn("tern-state uses only", self.why("tern-state", target, dev))

    def test_only_the_app_uses_the_state(self):
        self.assertIsNone(self.why("tern", "tern-state"))
        self.assertIsNotNone(self.why("tern-git-view", "tern-state"))
        self.assertIsNotNone(self.why("tern-core", "tern-state"))

    def test_the_state_takes_no_gpui_from_outside_the_workspace(self):
        def packages(state, app):
            def package(name, uses):
                return {"name": name, "dependencies": [{"name": on, "kind": None} for on in uses]}

            return [package("tern-state", state), package("tern", app)]

        self.assertEqual(check_layers.check_state(packages(["jiff"], ["gpui-kit"])), [])
        problems = check_layers.check_state(packages(["gpui-kit", "jiff"], ["gpui-kit"]))
        self.assertEqual(len(problems), 1, problems)
        self.assertIn("tern-state depends on gpui-kit", problems[0])


class Fields(unittest.TestCase):
    """The fields that the window is made of."""

    STRUCTS = {"Desk": ("desk.rs", {"state", "stage"})}

    def check(self, source):
        with tempfile.TemporaryDirectory() as folder:
            if source is not None:
                path = Path(folder, "src", "desk.rs")
                path.parent.mkdir()
                path.write_text(source)
            return check_layers.check_fields(folder, self.STRUCTS)

    def assertProblem(self, problems, text):
        self.assertEqual(len(problems), 1, problems)
        self.assertIn(text, problems[0])

    def test_the_fields_that_are_named_pass(self):
        self.assertEqual(self.check("struct Desk { state: State, stage: Stage }"), [])

    def test_another_field_fails_also_for_one_system(self):
        for field in ("selected: u8", "#[cfg(unix)] selected: u8"):
            with self.subTest(field):
                source = f"struct Desk {{ state: State, stage: Stage, {field} }}"
                self.assertProblem(self.check(source), "Desk.selected is a new field")

    def test_a_field_that_is_gone_is_to_be_taken_off_the_list(self):
        self.assertProblem(self.check("struct Desk { state: State }"), "Desk.stage is gone")

    def test_a_struct_or_a_file_that_is_gone_fails(self):
        for source in ("struct Window { state: State }", None):
            with self.subTest(source):
                self.assertProblem(self.check(source), "Say where it went in FIELDS")

    def test_every_field_of_a_struct_is_read(self):
        source = """
            struct Servers { other: u8 }
            /// struct Server { said: u8 }
            pub(crate) struct Server<T: Into<Vec<u8>>> {
                /// A doc, with a comma: and a colon.
                pub a: u8,
                #[cfg(all(unix, target_os = "macos"))]
                b: std::collections::HashMap<String, (T, fmt::Error)>,
                #[allow(dead_code)] // why: because, well
                pub(super) c: Rc<dyn Fn(A, B) -> Result<C, D>>,
                r#type: [Subscription; 2],
                _last: Option<(
                    Entity<View<T>>,
                    Subscription,
                )>
            }
            struct After { not: u8 }
        """
        self.assertEqual(
            check_layers.struct_fields(source, "Server"), ["a", "b", "c", "type", "_last"]
        )
        self.assertEqual(check_layers.struct_fields("struct Server {}", "Server"), [])
        for none in ("struct Servers { a: u8 }", "struct Server;", "struct Server(u8);"):
            with self.subTest(none):
                self.assertIsNone(check_layers.struct_fields(none, "Server"))
        with self.assertRaises(SystemExit):
            check_layers.struct_fields("struct Server { a: u8, fields!() }", "Server")


class TakenApart(unittest.TestCase):
    """What the state gives to be carried out, where it is taken apart."""

    def check(self, source, name="Open"):
        with tempfile.TemporaryDirectory() as folder:
            if source is not None:
                Path(folder, "queue.rs").write_text(source)
            return check_layers.check_taken_apart(folder, {name: "queue.rs"})

    def test_every_part_by_its_name_passes(self):
        for source in (
            "fn a() { let Open { panels, talks: [main, beside] } = state.open(); }",
            # Whatever is no pattern of it, and the same in a comment.
            "fn a() { let state::Open { panels } = b(0..1); let Other { .. } = c; } // Open { .. }",
            "fn a() { let Open { panels } = b; for _ in 0..=1 { d(&list[..]); } }",
        ):
            with self.subTest(source):
                self.assertEqual(self.check(source), [])

    def test_what_is_left_out_fails_with_its_line(self):
        for left in ("..", "panels: _", "panels : _,", "first: First { .. }"):
            with self.subTest(left):
                problems = self.check(f"fn a() {{\n    let Open {{\n talks, {left} }} = b;\n}}")
                self.assertEqual(len(problems), 1, problems)
                self.assertIn("queue.rs:3: `", problems[0])
                self.assertIn("leaves out a part of `Open`", problems[0])

    def test_self_counts_within_an_impl_of_the_type_alone(self):
        source = """
            impl Other { fn a(self) { let Self { .. } = self; } }
            impl Open { fn a(self) { let Self { PARTS } = self; } }
        """
        self.assertEqual(self.check(source.replace("PARTS", "panels")), [])
        self.assertEqual(len(self.check(source.replace("PARTS", "panels, .."))), 1)

    def test_a_name_with_an_underscore_is_used(self):
        self.assertEqual(self.check("fn a() { let Open { panels: _panels } = b; }"), [])

    def test_one_that_is_no_longer_taken_apart_fails(self):
        for source in ("fn a() { b(state.open().panels); }", "struct Open { panels: u8 }", None):
            with self.subTest(source):
                problems = self.check(source)
                self.assertEqual(len(problems), 1, problems)
                self.assertIn("no longer takes `Open` apart", problems[0])


class Globals(unittest.TestCase):
    ALLOWED = {"Prefs": "prefs.rs"}
    PREFS = "struct Prefs;\nimpl Global for Prefs {}\nfn a() { cx.set_global(Prefs) }\n"

    def check(self, **files):
        files = {"prefs": self.PREFS, **files}
        with tempfile.TemporaryDirectory() as folder:
            for name, source in files.items():
                path = Path(folder, "src", name.replace("__", "/") + ".rs")
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(source)
            return check_layers.check_globals(folder, self.ALLOWED)

    def test_the_ones_named_pass_and_so_does_what_is_no_code(self):
        said = '// impl Global for A {}\nfn a() { "cx.set_global(A)" }\n'
        self.assertEqual(self.check(window=said), [])

    def test_a_new_one_fails_wherever_it_is(self):
        for source in (
            "struct A;\n\nimpl Global for A {}\n",
            "struct A;\n\nimpl gpui_kit::Global for A {}\n",
            "struct A<T>(T);\n\nimpl<T: Any> Global for A<T> {}\n",
        ):
            with self.subTest(source):
                problems = self.check(workspace__links=source)
                self.assertEqual(len(problems), 1, problems)
                self.assertIn("src/workspace/links.rs:3: A is a new global", problems[0])
        problems = self.check(prefs=self.PREFS + "impl Global for A {}\n")
        self.assertEqual(len(problems), 1, problems)
        self.assertIn("src/prefs.rs:4: A is a new global", problems[0])

    def test_one_of_the_same_name_in_another_file_fails(self):
        problems = self.check(window="impl Global for Prefs {}\n")
        self.assertEqual(len(problems), 1, problems)
        self.assertIn("src/window.rs:1: Prefs is a new global", problems[0])

    def test_one_that_is_set_in_another_file_fails(self):
        for how in ("cx.set_global(Prefs)", "cx.default_global::<Prefs>().0 = 1"):
            with self.subTest(how):
                problems = self.check(window=f"fn a() {{\n    {how};\n}}\n")
                self.assertEqual(len(problems), 1, problems)
                self.assertIn("src/window.rs:2: a global is set here", problems[0])

    def test_tests_may_have_their_own(self):
        own = "struct A;\nimpl Global for A {}\nfn a() { cx.set_global(A) }\n"
        problems = self.check(
            window=f"#[cfg(test)]\nmod tests;\n#[cfg(test)]\nmod more {{ {own} }}\n",
            window__tests=own,
        )
        self.assertEqual(problems, [])

    def test_one_that_is_gone_is_to_be_taken_off_the_list(self):
        for gone in ("", "#[cfg(test)]\nimpl Global for Prefs {}\n"):
            with self.subTest(gone):
                problems = self.check(prefs=gone)
                self.assertEqual(len(problems), 1, problems)
                self.assertIn("Prefs is no global of crates/app/src/prefs.rs", problems[0])


class Pure(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)

    def package(self, name, *dependencies, code="fn a() {}\n", default=()):
        folder = self.root / name
        (folder / "src").mkdir(parents=True)
        (folder / "src" / "lib.rs").write_text(code)
        return {
            "name": name,
            "manifest_path": str(folder / "Cargo.toml"),
            "features": {"default": list(default)} if default else {},
            "dependencies": [
                {"name": on, "kind": kind, "features": list(features)}
                for on, kind, features in dependencies
            ],
        }

    def check(self, packages, pure=("model", "wire")):
        tags = {package["name"]: {"pure": package["name"] in pure} for package in packages}
        return check_layers.check_pure(packages, tags)

    def test_a_pure_crate_on_pure_crates_passes(self):
        packages = [
            self.package("wire"),
            self.package("model", ("wire", None, ()), ("serde_json", None, ())),
        ]
        self.assertEqual(self.check(packages), [])

    def test_a_pure_crate_takes_no_tokio_or_rusqlite(self):
        for on in ("tokio", "rusqlite", "tokio-util"):
            with self.subTest(on=on):
                name = f"model-{on}"
                problems = self.check([self.package(name, (on, None, ()))], (name,))
                self.assertEqual(len(problems), 1, problems)
                self.assertIn(f"depends on {on}", problems[0])

    def test_a_test_may_use_what_the_crate_does_not(self):
        self.assertEqual(self.check([self.package("model", ("tokio", "dev", ()))]), [])

    def test_a_pure_crate_uses_only_pure_crates_without_their_features(self):
        packages = [
            self.package("store"),
            self.package("wire", default=("http",)),
            self.package("model", ("store", None, ()), ("wire", None, ("http",))),
        ]
        problems = self.check(packages)
        self.assertEqual(len(problems), 2, problems)
        self.assertIn("depends on store, which is not", problems[0])
        self.assertIn("turns on features of wire", problems[1])

    def test_a_default_feature_counts_as_turned_on(self):
        packages = [
            self.package("wire", default=("http",)),
            self.package("model", ("wire", None, ())),
        ]
        problems = self.check(packages)
        self.assertEqual(len(problems), 1, problems)
        self.assertIn("turns on features of wire", problems[0])

    def test_code_that_names_io_fails_and_comments_and_text_do_not(self):
        code = (
            "// std::fs and tokio:: in a comment\n"
            "const A: &str = \"rusqlite::Connection\";\n"
            "fn a() { let _ = std::fs::read(\"a\"); }\n"
            "use tokio::sync::mpsc;\n"
        )
        problems = self.check([self.package("model", code=code)], ("model",))
        self.assertEqual(
            [problem.rsplit(" but ", 1)[1] for problem in problems],
            [
                "src/lib.rs:3 names std::fs, tokio or rusqlite",
                "src/lib.rs:4 names std::fs, tokio or rusqlite",
            ],
        )


class Budgets(unittest.TestCase):
    def check(self, lines, dependents=0, hubs=(), allowed=(), base=None, name="tern-a"):
        return check_layers.check_sizes(
            {name: lines},
            {name: dependents},
            set(hubs),
            dict.fromkeys(allowed, "#1"),
            None if base is None else dict.fromkeys(base, "#1"),
        )

    def assertProblem(self, result, text):
        problems, _ = result
        self.assertEqual(len(problems), 1, problems)
        self.assertIn(text, problems[0])

    def test_a_crate_warns_above_12k_and_fails_above_20k(self):
        self.assertEqual(self.check(12_000), ([], []))
        problems, warnings = self.check(12_001)
        self.assertEqual((problems, len(warnings)), ([], 1))
        self.assertEqual(self.check(20_000)[0], [])
        self.assertProblem(self.check(20_001), "over the budget of 20,000")

    def test_a_hub_fails_above_5k(self):
        self.assertEqual(self.check(5_000, 10, ["tern-a"]), ([], []))
        self.assertProblem(self.check(5_001, 10, ["tern-a"]), "over a hub's budget of 5,000")
        self.assertEqual(self.check(5_001, 9), ([], []))

    def test_the_design_system_is_a_hub_with_any_crates_budget(self):
        def check(lines, hubs=("tern-ui",)):
            return self.check(lines, 10, hubs, name="tern-ui")

        self.assertEqual(check(5_001), ([], []))
        problems, warnings = check(12_001)
        self.assertEqual((problems, len(warnings)), ([], 1))
        self.assertProblem(check(20_001), "over the budget of 20,000")
        self.assertProblem(check(1, hubs=()), "new hub")

    def test_the_hub_list_matches_the_hubs(self):
        self.assertProblem(self.check(1, 10), "new hub")
        self.assertProblem(self.check(1, 9, ["tern-a"]), "only 9 dependents")

    def test_an_allowed_crate_passes_until_it_fits(self):
        self.assertEqual(self.check(20_001, allowed=["tern-a"], base=["tern-a"]), ([], []))
        self.assertEqual(
            self.check(5_001, 10, ["tern-a"], allowed=["tern-a"], base=["tern-a"]), ([], [])
        )
        self.assertProblem(self.check(20_000, allowed=["tern-a"], base=["tern-a"]), "fit")

    def test_the_allowed_list_gains_no_crate(self):
        self.assertProblem(self.check(20_001, allowed=["tern-a"], base=[]), "only shrinks")

    def test_a_listed_name_is_a_crate(self):
        self.assertProblem(self.check(1, hubs=["tern-gone"]), "no crate")
        self.assertProblem(self.check(1, allowed=["tern-gone"]), "no crate")

    def test_an_allowed_crate_names_its_issue(self):
        parse = check_layers.parse_sizes_allowed
        self.assertEqual(parse("# Why.\n\ntern #462\n", "list"), {"tern": "#462"})
        for line in ("tern", "tern 462", "tern #soon", "tern #462 later"):
            with self.subTest(line), self.assertRaises(SystemExit):
                parse(line, "list")


class IntegrationTests(unittest.TestCase):
    def check(self, files):
        with tempfile.TemporaryDirectory() as folder:
            for name, source in files.items():
                path = Path(folder) / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(source)
            return check_layers.check_tests("tern-a", folder)

    def test_one_binary_passes(self):
        for files in (
            {"src/lib.rs": ""},
            {"tests/store.rs": "", "tests/fixtures/a.json": ""},
            {
                "tests/it/main.rs": "mod common;\nmod own;\n",
                "tests/it/common.rs": "",
                "tests/it/own.rs": "mod deep;\n",
                "tests/it/own/deep.rs": "",
            },
        ):
            with self.subTest(files):
                self.assertEqual(self.check(files), [])

    def test_a_second_binary_fails(self):
        for files in (
            {"tests/a.rs": "", "tests/b.rs": ""},
            {"tests/a.rs": "", "tests/it/main.rs": ""},
            {"tests/more/main.rs": "", "tests/it/main.rs": ""},
        ):
            with self.subTest(files):
                problems = self.check(files)
                self.assertEqual(len(problems), 1, problems)
                self.assertIn("a module of tests/it/main.rs", problems[0])

    def test_a_file_main_does_not_name_fails(self):
        problems = self.check({"tests/it/main.rs": "// mod own;\n", "tests/it/own.rs": ""})
        self.assertEqual(len(problems), 1, problems)
        self.assertIn("add `mod own;`", problems[0])


class Base(unittest.TestCase):
    """A list is compared with the commit the branch left, or the one a queue entry is built on."""

    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        # A git that calls this test, such as a rebase's, sets GIT_DIR.
        env = {k: v for k, v in os.environ.items() if not k.startswith(("GIT_", "GITHUB_"))}
        env.update(GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_NOSYSTEM="1")
        for patch in (
            mock.patch.dict(os.environ, env, clear=True),
            mock.patch.object(check_layers, "ROOT", folder.name),
        ):
            patch.start()
            self.addCleanup(patch.stop)
        self.git("init", "-q", "-b", "main")

    def git(self, *args):
        identity = ["-c", "user.name=ci", "-c", "user.email=ci@example.invalid"]
        return subprocess.run(
            ["git", *identity, *args], cwd=self.root, check=True, text=True, capture_output=True
        ).stdout.strip()

    def commit(self, text, path=check_layers.SIZES_ALLOWED):
        path = self.root / path
        path.parent.mkdir(exist_ok=True)
        path.write_text(text)
        self.git("add", ".")
        self.git("commit", "-q", "--allow-empty", "-m", "list")
        return self.git("rev-parse", "HEAD")

    def test_a_branch_is_compared_with_where_it_left_main(self):
        self.git("update-ref", "refs/remotes/origin/main", self.commit("tern #462\n"))
        self.commit("tern #462\ntern-a #1\n")
        self.assertEqual(check_layers.base_sizes_allowed(), {"tern": "#462"})

    def test_ci_compares_with_the_events_base(self):
        base = self.commit("tern #462\n")
        head = self.commit("tern #462\ntern-a #1\n")
        event = {"merge_group": {"base_sha": base, "head_sha": head}}
        previous = os.getcwd()
        os.chdir(self.root)
        self.addCleanup(os.chdir, previous)
        with mock.patch.object(check_layers.base_commit.ci_changes, "read_event", return_value=event):
            for name, expected in (
                ("pull_request", {"tern": "#462"}),
                ("merge_group", {"tern": "#462"}),
                ("push", None),
            ):
                with self.subTest(name), mock.patch.dict(os.environ, GITHUB_EVENT_NAME=name):
                    self.assertEqual(check_layers.base_sizes_allowed(), expected)

    def test_without_a_base_or_its_list_nothing_is_compared(self):
        self.git("commit", "-q", "--allow-empty", "-m", "before the list")
        message = io.StringIO()
        with contextlib.redirect_stderr(message):
            self.assertIsNone(check_layers.base_sizes_allowed())
        self.assertIn("git fetch origin main", message.getvalue())
        self.git("update-ref", "refs/remotes/origin/main", "HEAD")
        self.assertIsNone(check_layers.base_sizes_allowed())


if __name__ == "__main__":
    unittest.main()
