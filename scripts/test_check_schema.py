"""Tests for scripts/check-schema.py: what the wire schema says of Rust source,
which changes an older peer can follow, and what a version bump covers.

usage: python3 -B -m unittest discover -s scripts -p 'test_*.py'
"""

import contextlib
import importlib.util
import io
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

import wire_compat
import wire_schema

SCRIPT = Path(__file__).with_name("check-schema.py")
spec = importlib.util.spec_from_file_location("check_schema", SCRIPT)
check_schema = importlib.util.module_from_spec(spec)
spec.loader.exec_module(check_schema)

BOTH = "#[derive(Serialize, Deserialize)]\n"
READ = "#[derive(Debug, Deserialize)]\n"
WRITE = "#[derive(Debug, Serialize)]\n"


def schema(source, **modules):
    sources = {f"src/{name.replace('__', '/')}.rs": text for name, text in modules.items()}
    return wire_schema.read({"src/lib.rs": source, **sources})


def text(source, **modules):
    """The types' part of the snapshot."""
    return wire_schema.render(schema(source, **modules)).partition("# Types\n")[2].strip()


class Reading(unittest.TestCase):
    def test_a_struct_takes_its_names_from_serde(self):
        source = READ + (
            '#[serde(rename_all = "camelCase")]\npub struct A {\n'
            "    /// A comment, with { brackets.\n    pub thread_id: String,\n"
            '    #[serde(default, rename = "type")]\n    pub kind: u32,\n'
            "    pub r#ref: Option<Vec<(bool, serde_json::Value)>>,\n"
            "    #[serde(default, alias = \"old\", deserialize_with = \"crate::b::lenient\")]\n"
            "    pub map: BTreeMap<String, &'static str>,\n}"
        )
        self.assertEqual(
            text(source),
            "type A (read) = {\n  threadId: string\n  type?: u32\n"
            "  ref?: array<[bool, json]> | null\n"
            '  map?: map<string, string> (read by `lenient`) (or "old")\n}',
        )

    def test_each_direction_says_when_a_key_may_be_missing(self):
        source = BOTH + (
            'struct A {\n    #[serde(skip_serializing_if = "Option::is_none")]\n'
            "    a: Option<u8>,\n    b: Option<u8>,\n}"
        )
        self.assertEqual(
            text(source),
            "type A (read and written) = {\n  a?: u8 | null (as read)\n  a?: u8 (as written)\n"
            "  b?: u8 | null (as read)\n  b: u8 | null (as written)\n}",
        )

    def test_a_hand_read_option_without_a_default_is_required(self):
        source = READ + 'struct A {\n    #[serde(deserialize_with = "b")]\n    a: Option<u8>,\n}'
        self.assertIn("  a: u8 | null (read by `b`)", text(source))

    def test_an_enum_names_its_variants_and_how_they_are_told_apart(self):
        source = READ + (
            '#[serde(tag = "type", rename_all = "snake_case", rename_all_fields = "camelCase")]\n'
            "enum A {\n    ByHand { an_id: u8 },\n"
            '    #[serde(rename = "x.y", rename_all = "kebab-case")]\n    B { an_id: u8 },\n'
            "    C(Box<D>),\n    #[serde(other)]\n    Unknown,\n}\n"
        ) + (READ + "struct D;\n" + READ + "#[serde(untagged)]\nenum E { One(u8), Many(Vec<u8>) }")
        self.assertEqual(
            text(source),
            'type A (read) = one of tagged by "type" {\n  "by_hand" {\n    anId: u8\n  }\n'
            '  "x.y" {\n    an-id: u8\n  }\n  "c" D\n  "unknown" and any other\n}\n'
            "type D (read) = null\n"
            'type E (read) = one of untagged {\n  "One" u8\n  "Many" array<u8>\n}',
        )

    def test_names_resolve_across_modules(self):
        self.assertEqual(
            text(
                "pub mod a;",
                a="use crate::b::{self, C as D};\nuse c::Value;\nmod c;\n"
                + READ
                + "struct A { a: D, b: b::C, c: crate::b::C, d: c::Value, e: Value }",
                a__c=READ + "pub struct Value(u8);",
                b=READ + "pub struct C<'a>(&'a str);",
            ),
            "type a::A (read) = {\n  a: b::C\n  b: b::C\n  c: b::C\n  d: a::c::Value\n"
            "  e: a::c::Value\n}\ntype a::c::Value (read) = u8\ntype b::C (read) = string",
        )

    def test_hand_written_code_is_known_by_the_names_in_it(self):
        source = (
            "struct A { a: u8 }\nimpl<'de> Deserialize<'de> for A {\n"
            "    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {\n"
            '        match kind { "run.created" => 1, _ => fail("Not a sentence.") }\n    }\n}'
        )
        self.assertEqual(text(source), "type A (read)\n  read by hand, naming: run.created")

    def test_tests_and_types_that_stay_in_rust_are_left_out(self):
        source = (
            "#[cfg(test)]\nmod tests;\n#[derive(Debug)]\nstruct A;\n"
            "#[cfg(test)]\nmod more {\n" + READ + "struct B;\n}\n"
        )
        self.assertEqual(text(source, tests=READ + "struct C;"), "")

    def test_the_id_macro_defines_strings_and_another_macro_is_refused(self):
        macro = "macro_rules! {} {{ ($a:ident) => {{ #[derive(Serialize)] struct $a(String); }} }}"
        source = macro.format("string_id") + "\nstring_id!(\n    /// One.\n    A,\n    B,\n);"
        self.assertEqual(
            text(source), "type A (read and written) = string\ntype B (read and written) = string"
        )
        with self.assertRaisesRegex(wire_schema.Unreadable, "src/lib.rs:1: `other!`"):
            schema(macro.format("other"))

    def test_a_method_takes_and_gives_what_its_comment_links(self):
        found = schema(
            "/// Opens it. Takes an [`A`] and answers\n/// [`B`]s, or `null`.\n"
            'pub const OPEN: &str = "a.open";\npub const SUB: &str = "subscribeA";\n'
            'pub const REASON: &str = "too late";\npub const A_VERSION: u32 = 1_2;\n'
            'pub const MAX: u32 = 5;\nconst HIDDEN: &str = "hidden";\n'
            f"{WRITE}struct A;\n{READ}struct B;"
        )
        self.assertEqual(
            found.methods,
            {
                "a.open": wire_schema.Method(("A",), ("B",)),
                "subscribeA": wire_schema.Method((), ()),
            },
        )
        self.assertEqual((found.texts, found.versions), ({"too late"}, {"A_VERSION": 12}))

    def test_what_it_does_not_know_is_refused_with_its_place(self):
        for source, message in (
            ('#[serde(deny_unknown_fields)]\nstruct A { a: u8 }', "deny_unknown_fields"),
            ('#[serde(from = "B")]\nstruct A { a: u8 }', "`from`"),
            ("struct A { #[serde(skip)] a: u8 }", "`skip`"),
            ("struct A { a: Duration }", "`Duration`"),
            ("struct A<T> { a: T }", "generic"),
            ("#[cfg_attr(unix, serde(default))]\nstruct A { a: u8 }", "cfg_attr"),
            ('#[serde(tag = "a", content = "b")]\nenum A { B }', "`content`"),
            ("#[serde(rename(serialize = \"b\"))]\nstruct A;", "form"),
        ):
            with self.subTest(message), self.assertRaises(wire_schema.Unreadable) as raised:
                schema(READ + source)
            self.assertRegex(str(raised.exception), r"^src/lib\.rs:\d+: ")
            self.assertIn(message, str(raised.exception))

    def test_a_type_inside_a_function_is_named_after_it(self):
        function = "fn {}(a: [u8; 2]) -> bool {{\n" + READ + "struct A {{ a: u8 }}\n"
        source = "".join(
            function.format(name) + READ + "struct B { a: A }\n}\n" for name in ("one", "two")
        )
        self.assertEqual(
            text(source),
            "\n".join(
                f"type {name}::A (read) = {{\n  a: u8\n}}\n"
                f"type {name}::B (read) = {{\n  a: {name}::A\n}}"
                for name in ("one", "two")
            ),
        )
        with self.assertRaisesRegex(wire_schema.Unreadable, "second wire type"):
            schema(f"fn a() {{ {{ {READ} struct A; }} {{ {READ} struct A; }} }}")

    def test_a_tagged_struct_writes_its_own_name(self):
        self.assertEqual(
            text(WRITE + '#[serde(tag = "type", rename = "a.b")]\nstruct A { a: u8 }'),
            'type A (written) = {\n  type: one of {\n    "a.b"\n  }\n  a: u8\n}',
        )


class Compatibility(unittest.TestCase):
    def problems(self, old, new):
        found = wire_compat.Comparison(schema(old), schema(new)).types()
        return [f"{key}: {problem}" for key, problems in found.items() for problem in problems]

    def fields(self, derive, old, new, *expected):
        with self.subTest(derive=derive.strip(), old=old, new=new):
            self.assertEqual(
                self.problems(f"{derive}struct A {{ {old} }}", f"{derive}struct A {{ {new} }}"),
                [f"A: {problem}" for problem in expected],
            )

    def variants(self, derive, old, new, *expected):
        with self.subTest(derive=derive.strip(), old=old, new=new):
            self.assertEqual(
                self.problems(f"{derive}enum A {{ {old} }}", f"{derive}enum A {{ {new} }}"),
                [f"A: {problem}" for problem in expected],
            )

    def test_adding_an_optional_field_is_compatible(self):
        self.fields(READ, "a: u8", "a: u8, b: Option<u8>")
        self.fields(READ, "a: u8", "#[serde(default)] b: u8, a: u8")
        self.fields(WRITE, "a: u8", "a: u8, b: u8")

    def test_removing_or_renaming_a_field_is_not(self):
        self.fields(READ, "a: u8, b: Option<u8>", "a: u8", "`b` is no longer read")
        self.fields(WRITE, "a: u8, b: Option<u8>", "a: u8", "`b` is no longer written")
        self.fields(
            BOTH,
            "a: Option<u8>",
            "b: Option<u8>",
            "`a` is no longer read",
            "`a` is no longer written",
        )

    def test_a_renamed_field_may_keep_its_old_name_as_an_alias_when_read(self):
        renamed = '#[serde(alias = "a")] b: u8'
        self.fields(READ, "a: u8", renamed)
        self.fields(WRITE, "a: u8", renamed, "`a` is no longer written")
        self.fields(READ, renamed, "b: u8", "`a` is no longer read")

    def test_a_field_read_may_not_become_required(self):
        self.fields(READ, "a: u8", "a: u8, b: u8", "`b` is new and required")
        self.fields(READ, "#[serde(default)] a: u8", "a: u8", "`a` is now required")
        self.fields(
            READ, "a: Option<u8>", "a: u8", "`a` is now required", "`a` no longer takes null"
        )

    def test_a_field_written_may_not_become_optional_or_null(self):
        skipped = '#[serde(skip_serializing_if = "Option::is_none")] a: Option<u8>'
        self.fields(WRITE, "a: u8", skipped, "`a` may now be left out")
        self.fields(WRITE, "a: u8", "a: Option<u8>", "`a` may now be null")
        self.fields(WRITE, skipped, "a: u8")
        self.fields(WRITE, "a: Option<u8>", "a: u8")

    def test_changing_a_type_is_not_compatible(self):
        self.fields(READ, "a: String", "a: u8", "`a` changed from string to u8")
        self.fields(READ, "a: Vec<String>", "a: Vec<bool>", "`a[]` changed from string to bool")
        self.fields(
            READ,
            "a: BTreeMap<String, (u8, u8)>",
            "a: BTreeMap<String, (u8, bool)>",
            "`a{}[1]` changed from u8 to bool",
        )

    def test_a_number_may_widen_when_read_and_narrow_when_written(self):
        self.fields(READ, "a: u32", "a: u64")
        self.fields(READ, "a: u32", "a: f64")
        self.fields(READ, "a: u64", "a: i64", "`a` changed from u64 to i64")
        self.fields(WRITE, "a: u64", "a: u32")
        self.fields(WRITE, "a: u32", "a: u64", "`a` changed from u32 to u64")

    def test_losing_a_lenient_reader_is_not_compatible(self):
        lenient = '#[serde(deserialize_with = "any")] a: u8'
        self.fields(READ, "a: u8", lenient)
        (problem,) = self.problems(f"{READ}struct A {{ {lenient} }}", f"{READ}struct A {{ a: u8 }}")
        self.assertIn("no longer read by `any`", problem)

    def test_variants_may_be_added_but_not_removed_or_renamed(self):
        for derive, way in ((READ, "read"), (WRITE, "written")):
            self.variants(derive, "B", "B, C(u8)")
            self.variants(derive, "B, C", "B", f'variant "C" is no longer {way}')
            self.variants(
                derive, "B", '#[serde(rename = "b")] B', f'variant "B" is no longer {way}'
            )
            self.variants(derive, "B { a: u8 }", "B", '`"B"` no longer holds a value')
        self.variants(
            READ, "B, #[serde(other)] C", "B", "no longer takes a variant it does not know"
        )
        self.variants(READ, "#[serde(other)] C", "#[serde(other)] D")
        self.variants(
            BOTH,
            "B { a: u8, b: u8 }",
            "B { a: u8, #[serde(default)] b: bool }",
            '`"B".b` changed from u8 to bool',
        )

    def test_variants_of_one_name_are_matched_by_what_they_hold(self):
        tagged = WRITE + '#[serde(tag = "t")]\nenum A {{ {} }}'
        one, two = '#[serde(rename = "x")] B { b: u8 }', '#[serde(rename = "x")] C { c: u8 }'
        self.assertEqual(
            self.problems(tagged.format(f"{one}, {two}"), tagged.format(f"{two}, {one}")), []
        )
        self.assertEqual(
            self.problems(tagged.format(f"{one}, {two}"), tagged.format(one)),
            ['A: `"x".c` is no longer written'],
        )
        self.assertEqual(
            self.problems(tagged.format(one), tagged.format(one).replace('"t"', '"u"')),
            ["A: changed how its variants are told apart"],
        )

    def test_untagged_variants_have_no_name(self):
        untagged = READ + "#[serde(untagged)]\nenum A {{ {} }}"
        self.assertEqual(
            self.problems(untagged.format("B(u8)"), untagged.format("C(u8), D(bool)")), []
        )
        self.assertEqual(
            self.problems(untagged.format("B(u8), C(bool)"), untagged.format("B(u8)")),
            ["A: changed from bool to u8"],
        )

    def test_the_rust_name_of_a_type_is_not_on_the_wire(self):
        user = READ + "struct B {{ a: {} }}\n"
        self.assertEqual(
            self.problems(
                user.format("A") + READ + "struct A { a: u8, b: Option<A> }",
                user.format("C") + READ + "struct C { a: u8, b: Option<C> }",
            ),
            [],
        )
        # A new type in place of a plain one, with the same JSON.
        self.assertEqual(
            self.problems(user.format("String"), user.format("A") + READ + "struct A(String);"), []
        )
        # A type that only looks like the one removed does not stand in for it.
        self.assertEqual(
            self.problems(
                READ + "struct A { a: u8 }", READ + "struct B { a: u8, c: Option<u8> }"
            ),
            ["A: was removed"],
        )

    def test_a_type_that_holds_itself_under_a_new_name_is_followed_once(self):
        source = READ + "struct {0} {{ a: Vec<{0}>, b: {1} }}"
        self.assertEqual(self.problems(source.format("A", "u8"), source.format("B", "u8")), [])
        self.assertEqual(
            self.problems(source.format("A", "u8"), source.format("B", "bool")), ["A: was removed"]
        )

    def test_flattened_fields_are_the_types_own(self):
        flat = READ + "struct A {{ a: u8, #[serde(flatten)] b: B }}\n" + READ + "struct B {{ {} }}"
        whole = READ + "struct A { a: u8, c: u8 }\n" + READ + "struct B { c: u8 }"
        self.assertEqual(self.problems(whole, flat.format("c: u8")), [])
        self.assertEqual(self.problems(flat.format("c: u8"), whole), [])
        self.assertIn(
            "A: `c` changed from u8 to bool", self.problems(whole, flat.format("c: bool"))
        )

    def test_a_flattened_enum_stays(self):
        kind = READ + '#[serde(tag = "t")]\nenum B { C }\n' + READ
        flat = kind + "struct A { #[serde(flatten)] b: B }"
        self.assertEqual(self.problems(flat, kind + "struct A {}"), ["A: `...` no longer holds B"])
        self.assertEqual(
            self.problems(kind + "struct A {}", flat), ["A: `...` is new and required: B"]
        )

    def test_hand_written_names_may_not_go(self):
        source = 'struct A;\nimpl<\'de> Deserialize<\'de> for A {{ fn a() {{ {} }} }}'
        self.assertEqual(self.problems(source.format('"a"'), source.format('"a", "b"')), [])
        gone = ["A: `b` is gone from what is read by hand"]
        self.assertEqual(self.problems(source.format('"a", "b"'), source.format('"a"')), gone)
        self.assertEqual(
            self.problems(source.format('"a", "b"'), READ + "struct A { a: u8 }"), gone
        )

    def test_a_type_no_longer_written_is_gone_for_its_readers(self):
        self.assertEqual(
            self.problems(BOTH + "struct A;", READ + "struct A;"), ["A: is no longer written"]
        )

    def test_methods_keep_their_names_and_what_they_take(self):
        def method(doc, name="a.b"):
            return schema(
                f'/// {doc}\npub const A: &str = "{name}";\n{WRITE}struct A {{ a: u8 }}\n'
                f"{WRITE}struct B {{ a: u8, b: u8 }}\n{READ}struct C {{ a: u8 }}"
            )

        takes_a, takes_b = method("Takes an [`A`]."), method("Takes a [`B`].")
        for old, new, expected in (
            (takes_a, takes_b, {}),
            (takes_b, takes_a, {"a.b": ["takes A in place of B"]}),
            (takes_a, method("Takes an [`A`].", "a.c"), {"a.b": ["was removed"]}),
            (takes_a, method("Says nothing."), {}),
            (takes_a, method("Takes an [`A`] and returns a [`C`]."), {}),
        ):
            with self.subTest(expected):
                self.assertEqual(wire_compat.Comparison(old, new).methods(), expected)


class Versions(unittest.TestCase):
    LIB = "pub mod usage;\npub const ORCHESTRATION_PROTOCOL_VERSION: u32 = {};\n"
    USAGE = (
        "pub const CONTRACT_VERSION: u32 = {};\n"
        + READ
        + "struct UsageSummary {{ a: A, b: B }}\n"
        + READ
        + "struct A {{ {} }}\n"
        + READ
        + "struct B {{ {} }}\n"
        + READ
        + "struct Other {{ b: B }}\n"
    )

    def unbumped(self, orchestration, usage, a="a: u8", b="b: u8"):
        old = schema(self.LIB.format(2), usage=self.USAGE.format(6, "a: u8", "b: u8"))
        new = schema(self.LIB.format(orchestration), usage=self.USAGE.format(usage, a, b))
        return check_schema.unbumped([old], [new])

    def test_a_bump_covers_what_breaks(self):
        self.assertEqual(self.unbumped(2, 6), [])
        self.assertEqual(
            self.unbumped(2, 6, b=""),
            ["usage::B: `b` is no longer read (covered by ORCHESTRATION_PROTOCOL_VERSION)"],
        )
        self.assertEqual(self.unbumped(3, 6, a="", b=""), [])

    def test_the_usage_version_covers_only_what_the_summary_alone_holds(self):
        self.assertEqual(
            self.unbumped(2, 6, a=""),
            ["usage::A: `a` is no longer read (covered by usage::CONTRACT_VERSION)"],
        )
        self.assertEqual(self.unbumped(2, 7, a=""), [])
        self.assertEqual(len(self.unbumped(2, 7, b="")), 1)

    def test_a_version_never_goes_down(self):
        self.assertIn("went down from 2 to 1", self.unbumped(1, 6)[0])


class Command(unittest.TestCase):
    """The whole check, on a repository of its own."""

    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        # A git that calls this test, such as a rebase's, sets GIT_DIR.
        env = {k: v for k, v in os.environ.items() if not k.startswith(("GIT_", "GITHUB_"))}
        env.update(GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_NOSYSTEM="1")
        for patch in (
            mock.patch.dict(os.environ, env, clear=True),
            mock.patch.object(check_schema, "ROOT", folder.name),
        ):
            patch.start()
            self.addCleanup(patch.stop)
        self.git("init", "-q", "-b", "main")
        self.write("server-wire", f"{WRITE}struct Frame {{ a: u8 }}")
        self.write("protocol", self.protocol("a: u8, b: Option<u8>"))
        self.assertEqual(self.run_check("--write")[0], 0)
        self.git("add", ".")
        self.git("commit", "-q", "-m", "base")
        self.git("update-ref", "refs/remotes/origin/main", "HEAD")

    def git(self, *args):
        identity = ["-c", "user.name=ci", "-c", "user.email=ci@example.invalid"]
        subprocess.run(["git", *identity, *args], cwd=self.root, check=True, capture_output=True)

    def write(self, crate, source):
        path = self.root / "crates" / crate / "src" / "lib.rs"
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(source)

    @staticmethod
    def protocol(fields, version=2):
        return (
            f"pub const ORCHESTRATION_PROTOCOL_VERSION: u32 = {version};\n"
            f"{READ}struct A {{ {fields} }}"
        )

    def run_check(self, *args):
        output = io.StringIO()
        with contextlib.redirect_stdout(output), contextlib.redirect_stderr(output):
            with mock.patch.object(sys, "argv", ["check-schema.py", *args]):
                code = check_schema.main()
        return code, output.getvalue()

    def test_an_added_optional_field_needs_only_a_new_snapshot(self):
        self.write("protocol", self.protocol("a: u8, b: Option<u8>, c: Option<u8>"))
        code, output = self.run_check()
        self.assertEqual(code, 1)
        self.assertIn("+  c?: u8 | null", output)
        self.assertIn("check-schema.py --write", output)
        self.assertEqual(self.run_check("--write")[0], 0)
        self.assertEqual(self.run_check()[0], 0)

    def test_a_removed_field_needs_a_version_bump(self):
        self.write("protocol", self.protocol("a: u8"))
        code, output = self.run_check("--write")
        self.assertEqual(code, 1)
        self.assertIn("A: `b` is no longer read", output)
        self.write("protocol", self.protocol("a: u8", version=3))
        self.assertEqual(self.run_check("--write")[0], 0)

    def test_the_version_covers_the_servers_crate_too(self):
        self.write("server-wire", f"{WRITE}struct Frame {{}}")
        self.assertIn("Frame: `a` is no longer written", self.run_check("--write")[1])
        self.write("protocol", self.protocol("a: u8, b: Option<u8>", version=3))
        self.assertEqual(self.run_check("--write")[0], 0)

    def test_a_missing_snapshot_is_stale_and_an_unknown_base_compares_nothing(self):
        (self.root / check_schema.snapshot_path("crates/protocol")).unlink()
        self.assertEqual(self.run_check()[0], 1)
        self.git("update-ref", "-d", "refs/remotes/origin/main")
        self.write("protocol", self.protocol("a: u8"))
        code, output = self.run_check("--write")
        self.assertEqual(code, 0)
        self.assertIn("git fetch origin main", output)


if __name__ == "__main__":
    unittest.main()
