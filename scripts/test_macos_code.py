"""Tests for scripts/macos_code.py: which `cfg` conditions leave code to macOS,
which files are modules of such code, and what an outside dependency is.

usage: python3 -m unittest discover -s scripts -p 'test_*.py'
"""

import unittest

import macos_code


def files(**texts):
    """Reads the crate `crates/app` as `texts` has it, by path with `__` for `/`."""
    paths = {f"crates/app/{name.replace('__', '/')}.rs": text for name, text in texts.items()}
    return paths.get


class Conditions(unittest.TestCase):
    def test_a_condition_only_macos_meets_leaves_its_code_to_macos(self):
        for condition in (
            'target_os = "macos"',
            'all(target_os = "macos", test)',
            'all(unix, not(target_os = "linux"))',
            'not(any(target_os = "linux", windows))',
            'not(any(target_os = "linux", target_os = "windows",))',
            'target_vendor = "apple"',
            # Only the macOS job runs on arm64.
            'all(unix, target_arch = "aarch64")',
            'any(target_os = "macos", all(windows, unix))',
        ):
            with self.subTest(condition=condition):
                self.assertTrue(macos_code.holds(f"#[cfg({condition})]\nfn f() {{}}\n"))

    def test_a_condition_linux_or_windows_can_meet_does_not(self):
        for condition in (
            "unix",
            "windows",
            "test",
            'feature = "testing"',
            'not(target_os = "macos")',
            'not(target_os = "linux")',
            'any(target_os = "macos", target_os = "linux")',
            # Linux builds it for its tests.
            'any(target_os = "macos", test)',
            'all(unix, target_arch = "x86_64")',
        ):
            with self.subTest(condition=condition):
                self.assertFalse(macos_code.holds(f"#[cfg({condition})]\nfn f() {{}}\n"))

    def test_every_place_a_condition_stands_counts(self):
        for text in (
            '#![cfg(target_os = "macos")]\n',
            '#[cfg_attr(target_os = "macos", allow(dead_code))]\nfn f() {}\n',
            '#[cfg(\n    target_os = "macos"\n)]\nfn f() {}\n',
            '    #[cfg(unix)]\n    a();\n    #[cfg(target_os = "macos")]\n    b();\n',
            "[target.'cfg(target_os = \"macos\")'.dependencies]\nobjc2 = \"0.6\"\n",
            '[target.aarch64-apple-darwin.dependencies]\nobjc2 = "0.6"\n',
        ):
            with self.subTest(text=text):
                self.assertTrue(macos_code.holds(text))

    def test_a_cfg_expression_compiles_everywhere(self):
        self.assertFalse(macos_code.holds('const MAC: bool = cfg!(target_os = "macos");\n'))

    def test_a_condition_that_does_not_read_counts_as_macos(self):
        for condition in ('target_os = macos', 'all(unix', 'not(unix, test)', 'some(windows)', '"x"', ""):
            with self.subTest(condition=condition):
                self.assertTrue(macos_code.holds(f"#[cfg({condition}"))


class Modules(unittest.TestCase):
    def test_the_file_and_the_folder_of_a_macos_module_are_macos_code(self):
        read = files(
            src__host='#[cfg(target_os = "linux")]\nmod linux;\n#[cfg(target_os = "macos")]\nmod mac;\nmod shared;\n',
        )
        for path, macos in (
            ("src/host/mac.rs", True),
            ("src/host/mac/view.rs", True),
            ("src/host/mac/deep/page.js", True),
            ("src/host/linux.rs", False),
            ("src/host/shared.rs", False),
            ("src/mac.rs", False),
        ):
            with self.subTest(path=path):
                self.assertEqual(macos_code.touches(f"crates/app/{path}", read), macos)

    def test_a_module_is_found_in_any_file_that_can_declare_it(self):
        declared = '#[cfg(target_os = "macos")]\n#[allow(dead_code)] // for now\npub(crate) mod mac;\n'
        for parent, path in (
            ("src__lib", "src/mac.rs"),
            ("src__main", "src/mac.rs"),
            ("src__host", "src/host/mac.rs"),
            ("tests__it__main", "tests/it/mac.rs"),
        ):
            with self.subTest(parent=parent):
                self.assertTrue(macos_code.in_module(f"crates/app/{path}", files(**{parent: declared})))

    def test_an_inline_module_keeps_its_folder(self):
        read = files(src__lib='#[cfg(target_os = "macos")]\nmod mac {\n    mod view;\n}\n')
        self.assertTrue(macos_code.in_module("crates/app/src/mac/view.rs", read))

    def test_a_module_with_a_path_is_the_file_it_names(self):
        declared = '#[cfg(target_os = "macos")]\n#[path = "host/mac.rs"]\nmod platform;\n'
        for parent in ("src__lib", "src__host"):
            with self.subTest(parent=parent):
                read = files(**{parent: declared})
                self.assertTrue(macos_code.in_module("crates/app/src/host/mac.rs", read))
                self.assertFalse(macos_code.in_module("crates/app/src/host/platform.rs", read))
                self.assertFalse(macos_code.in_module("crates/app/src/platform.rs", read))

    def test_the_modules_of_a_file_left_to_macos_are_too(self):
        read = files(src__host='#![cfg(target_os = "macos")]\nmod view;\n')
        self.assertTrue(macos_code.in_module("crates/app/src/host/view.rs", read))
        # An attribute on the whole file only macOS gets leaves its code to all.
        read = files(src__host='#![cfg_attr(target_os = "macos", allow(dead_code))]\nmod view;\n')
        self.assertFalse(macos_code.in_module("crates/app/src/host/view.rs", read))


MANIFEST = """\
[workspace.dependencies]
# Ed25519 for the updater.
ring = "0.17"
tern-ui = { path = "crates/ui" }
"""
LOCK = """\
version = 4

[[package]]
name = "ring"
version = "0.17.8"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "c17fa4cb"

[[package]]
name = "tern-ui"
version = "1.20261219.1"
dependencies = [
 "ring",
]
"""


class Outside(unittest.TestCase):
    def changed(self, path, text, *replacement):
        return macos_code.outside(path, text) != macos_code.outside(path, text.replace(*replacement))

    def test_an_outside_dependency_and_how_it_builds_count(self):
        self.assertTrue(self.changed("Cargo.toml", MANIFEST, '"0.17"', '"0.18"'))
        self.assertTrue(self.changed("Cargo.toml", MANIFEST, "[workspace", "[profile.dev]\ndebug = 1\n[workspace"))
        self.assertTrue(self.changed("Cargo.lock", LOCK, "0.17.8", "0.17.9"))
        self.assertTrue(self.changed("Cargo.lock", LOCK, "c17fa4cb", "d17fa4cb"))

    def test_the_workspaces_own_crates_do_not(self):
        self.assertFalse(self.changed("Cargo.toml", MANIFEST, "tern-ui", "tern-git"))
        self.assertFalse(self.changed("Cargo.toml", MANIFEST, "Ed25519", "SHA-256"))
        self.assertFalse(self.changed("Cargo.lock", LOCK, ' "ring",\n', ""))
        self.assertFalse(self.changed("Cargo.lock", LOCK, "tern-ui", "tern-git"))


if __name__ == "__main__":
    unittest.main()
