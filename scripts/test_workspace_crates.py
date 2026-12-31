"""Tests for scripts/workspace_crates.py: which crate a file belongs to, and
which crates a change to one affects.

usage: python3 -B -m unittest discover -s scripts -p 'test_*.py'
"""

import json
import ntpath
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

import workspace_crates


def crate(folder, uses=(), tests_use=(), lib=True):
    return {"folder": folder, "lib": lib, "uses": list(uses), "tests_use": list(tests_use)}


# protocol <- core <- app; fakes uses core and only core's tests use fakes;
# leaf stands alone.
CRATES = {
    "tern-protocol": crate("crates/protocol"),
    "tern-core": crate("crates/core", ["tern-protocol"], ["tern-fakes"]),
    "tern-fakes": crate("crates/fakes", ["tern-core"]),
    "tern-widget": crate("crates/widget", tests_use=["tern-protocol"]),
    "tern": crate("crates/app", ["tern-core"], lib=False),
    "tern-leaf": crate("crates/leaf"),
}


class ReadCrates(unittest.TestCase):
    def test_dependencies_in_the_workspace_count_by_what_builds_with_them(self):
        def dependency(name, kind=None, path="/w/crates/x"):
            return {"name": name, "kind": kind, "path": path}

        def package(name, folder, dependencies=(), kinds=("lib",)):
            return {
                "name": name,
                "manifest_path": f"/w/crates/{folder}/Cargo.toml",
                "dependencies": list(dependencies),
                "targets": [{"kind": list(kinds)}],
            }

        uses = [
            dependency("tern-protocol"),
            dependency("tern-fakes", "dev"),
            dependency("tern-codegen", "build"),
            dependency("serde", path=None),
        ]
        crates = workspace_crates.read_crates(
            {
                "workspace_root": "/w",
                "packages": [
                    package("tern", "app", uses, kinds=("bin", "custom-build")),
                    package("tern-protocol", "protocol"),
                    package("tern-fakes", "fakes"),
                    package("tern-codegen", "codegen", kinds=("proc-macro",)),
                ],
            }
        )
        self.assertEqual(
            crates["tern"],
            {
                "folder": "crates/app",
                "lib": False,
                "uses": ["tern-codegen", "tern-protocol"],
                "tests_use": ["tern-fakes"],
            },
        )
        self.assertTrue(crates["tern-codegen"]["lib"])

    def test_windows_paths_give_the_folders_git_names(self):
        # With `crates\l10n`, no changed file had a crate on Windows, and scripts/verify
        # passed there without checking anything.
        root = "C:\\Users\\Jo\\tern"
        packages = [
            {
                "name": name,
                "manifest_path": f"{root}\\crates\\{folder}\\Cargo.toml",
                "dependencies": [],
                "targets": [],
            }
            for name, folder in (("tern-l10n", "l10n"), ("tern-server", "server"))
        ]
        crates = workspace_crates.read_crates(
            {"workspace_root": root, "packages": packages}, ntpath
        )
        self.assertEqual(crates["tern-l10n"]["folder"], "crates/l10n")
        self.assertEqual(workspace_crates.owner("crates/l10n/src/lib.rs", crates), "tern-l10n")
        self.assertIsNone(workspace_crates.owner("crates/server-vcs/src/lib.rs", crates))

    def test_cargo_is_read_as_utf_8_on_every_system(self):
        # Read in a Korean Windows' own encoding, a repository under a folder with a Korean
        # name stopped scripts/verify with a UnicodeDecodeError.
        answer = {"workspace_root": "/김 조/tern"}
        with tempfile.TemporaryDirectory() as root:
            # Python stands in for cargo, and runs the file its first argument names.
            text = json.dumps(answer, ensure_ascii=False)
            stand_in = f"import sys\nsys.stdout.buffer.write({text!r}.encode())\n"
            Path(root, "metadata").write_text(stand_in, encoding="utf-8")
            with mock.patch.object(
                workspace_crates.subprocess, "run", wraps=subprocess.run
            ) as run:
                self.assertEqual(workspace_crates.metadata(root, sys.executable), answer)
        self.assertEqual(run.call_args.kwargs["encoding"], "utf-8")


class Graph(unittest.TestCase):
    def test_a_file_belongs_to_the_crate_whose_folder_holds_it(self):
        crates = {**CRATES, "tern-server": crate("crates/server")}
        self.assertEqual(workspace_crates.owner("crates/server/src/lib.rs", crates), "tern-server")
        self.assertIsNone(workspace_crates.owner("crates/server-vcs/src/lib.rs", crates))
        self.assertIsNone(workspace_crates.owner("scripts/verify", crates))

    def test_users_include_those_through_another_crate(self):
        self.assertEqual(
            workspace_crates.users_of(["tern-protocol"], CRATES), ["tern", "tern-core", "tern-fakes"]
        )
        self.assertEqual(workspace_crates.users_of(["tern-leaf"], CRATES), [])

    def test_a_change_affects_the_crates_whose_tests_use_it_but_not_their_users(self):
        self.assertEqual(
            workspace_crates.affected(["tern-protocol"], CRATES),
            ["tern", "tern-core", "tern-fakes", "tern-protocol", "tern-widget"],
        )
        # Only tern-core's tests use the fakes, so tern, which uses tern-core, is untouched.
        self.assertEqual(workspace_crates.affected(["tern-fakes"], CRATES), ["tern-core", "tern-fakes"])
        self.assertEqual(workspace_crates.affected(["tern-leaf"], CRATES), ["tern-leaf"])


if __name__ == "__main__":
    unittest.main()
