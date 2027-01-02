"""Cross-platform checks for the input to the Windows installer compiler."""

import hashlib
import os
import re
import runpy
import shutil
import struct
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

PACKAGER = runpy.run_path(str(Path(__file__).with_name("package-windows.py")))
validate_bundle = PACKAGER["validate_bundle"]
package = PACKAGER["package"]


def fake_pe(subsystem, machine=0x8664):
    executable = bytearray(158)
    executable[:2] = b"MZ"
    struct.pack_into("<I", executable, 60, 64)
    executable[64:68] = b"PE\0\0"
    struct.pack_into("<H", executable, 68, machine)
    struct.pack_into("<H", executable, 84, 240)
    struct.pack_into("<H", executable, 88, 0x20B)
    struct.pack_into("<H", executable, 156, subsystem)
    return executable


def make_bundle(bundle):
    bundle.mkdir()
    for name, subsystem in PACKAGER["PROGRAMS"].items():
        (bundle / name).write_bytes(fake_pe(subsystem))
    for name in (
        "bridge/bin.mjs",
        "bridge/package.json",
        "bridge/dist/bin.js",
        "bridge/LICENSE",
        "bridge/NOTICE",
        *(f"licenses/{name}" for name in PACKAGER["LICENSES"]),
        *(f"web/dist/{name}" for name in PACKAGER["WEB_FILES"]),
        "web/dist/assets/index-abcd1234.js",
    ):
        path = bundle / name
        path.parent.mkdir(exist_ok=True, parents=True)
        path.write_text("fixture\n", encoding="utf-8")


class PackageWindows(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory(prefix="tern package 김 ")
        self.addCleanup(temporary.cleanup)
        self.scratch = Path(temporary.name)
        self.bundle = self.scratch / "bundle"
        self.output = self.scratch / "output"
        make_bundle(self.bundle)

    def test_accepts_the_zip_layout(self):
        validate_bundle(self.bundle)

    def test_setup_uses_the_local_servers_node_minimum(self):
        scripts = Path(__file__).parent
        setup = (scripts / "windows-installer.iss").read_text(encoding="utf-8")
        node = (scripts.parent / "crates/connections/src/node.rs").read_text(encoding="utf-8")
        floor = re.search(r"const BRIDGE_FLOOR: Version = \((\d+), (\d+), (\d+)\);", node)
        self.assertIsNotNone(floor)
        major, minor, patch = floor.groups()
        self.assertIn(f"PackVersionComponents({major}, {minor}, {patch}, 0)", setup)
        version = f"{major}.{minor}" + (f".{patch}" if patch != "0" else "")
        self.assertIn(f"Node.js {version} or later", setup)

    def test_start_menu_shortcut_uses_the_shared_windows_app_id(self):
        scripts = Path(__file__).parent
        definition = (scripts / "windows-installer.iss").read_text(encoding="utf-8")
        smoke = runpy.run_path(str(scripts / "smoke-windows-installer.py"))
        app_id = re.search(r'^#define AppIdentifier "([^"]+)"$', definition, re.MULTILINE)
        self.assertIsNotNone(app_id)
        self.assertEqual(app_id[1], smoke["APP_ID"])
        self.assertEqual(app_id[1], "dev.tern.tern")
        icons = definition.split("[Icons]", 1)[1].split("[Code]", 1)[0]
        shortcut = next(line for line in icons.splitlines() if line.startswith('Name: "{tmp}\\tern";'))
        self.assertIn('AppUserModelID: "{#AppIdentifier}"', shortcut)
        self.assertIn('Flags: uninsneveruninstall', shortcut)
        self.assertNotIn('{userprograms}', icons)

    def test_installer_smoke_finds_a_missing_and_an_old_file_of_the_web_client(self):
        smoke = runpy.run_path(str(Path(__file__).with_name("smoke-windows-installer.py")))
        check = smoke["check_payload"]
        installed = self.scratch / "installed"
        shutil.copytree(self.bundle, installed)
        check(self.bundle, installed)
        old = installed / "web/dist/assets/index-00000000.js"
        old.write_bytes(b"script of an older build")
        with self.assertRaisesRegex(RuntimeError, "file of another build: .*index-00000000.js"):
            check(self.bundle, installed)
        old.unlink()
        (installed / "web/dist/index.html").unlink()
        with self.assertRaisesRegex(RuntimeError, "payload differs: .*index.html"):
            check(self.bundle, installed)

    def test_installer_smoke_detects_shortcut_changes(self):
        smoke = runpy.run_path(str(Path(__file__).with_name("smoke-windows-installer.py")))
        check = smoke["check_shortcut_contents"]
        shortcut = self.scratch / "tern.lnk"
        shortcut.write_bytes(b"user shortcut")
        check(shortcut, b"user shortcut")
        with self.assertRaisesRegex(RuntimeError, "changed the user's Start menu shortcut"):
            check(shortcut, b"different shortcut")

    def test_installer_smoke_requires_a_published_and_owned_shortcut(self):
        smoke = runpy.run_path(str(Path(__file__).with_name("smoke-windows-installer.py")))
        check = smoke["check_shortcut_ownership"]
        shortcut = self.scratch / "tern.lnk"
        digest = hashlib.sha256(b"installed shortcut").hexdigest().upper()
        account = {"LegacyShortcutLog": 0, "ShortcutHash": digest}
        with self.assertRaisesRegex(RuntimeError, "shortcut is missing"):
            check(shortcut, account)
        shortcut.write_bytes(b"installed shortcut")
        check(shortcut, account)
        for invalid in ({}, {"LegacyShortcutLog": 0}, account | {"LegacyShortcutLog": 1},
                        account | {"ShortcutHash": "0" * 64}):
            with self.subTest(invalid=invalid), self.assertRaisesRegex(RuntimeError, "ownership"):
                check(shortcut, invalid)

    def test_requires_the_adapter_the_web_client_and_all_licenses(self):
        for name in ("bridge/dist/bin.js", "licenses/LUCIDE.txt", "licenses/WEB-CLIENT.txt",
                     "web/dist/index.html", "web/dist/.vite/manifest.json"):
            with self.subTest(name=name):
                path = self.bundle / name
                original = path.read_bytes()
                path.unlink()
                with self.assertRaisesRegex(ValueError, name):
                    validate_bundle(self.bundle)
                path.write_bytes(original)

    def test_rejects_wrong_subsystems(self):
        for name, subsystem in (("tern.exe", 3), ("tern-server.exe", 2), ("tern-tailnet.exe", 2)):
            with self.subTest(name=name):
                path = self.bundle / name
                original = path.read_bytes()
                path.write_bytes(fake_pe(subsystem))
                with self.assertRaisesRegex(ValueError, name):
                    validate_bundle(self.bundle)
                path.write_bytes(original)

    def test_rejects_wrong_architecture(self):
        (self.bundle / "tern.exe").write_bytes(fake_pe(2, machine=0xAA64))
        with self.assertRaisesRegex(ValueError, "x86_64"):
            validate_bundle(self.bundle)

    def test_rejects_truncated_pe(self):
        (self.bundle / "tern.exe").write_bytes(b"MZ")
        with self.assertRaisesRegex(ValueError, "no PE header"):
            validate_bundle(self.bundle)

    @unittest.skipIf(os.name == "nt", "creating this link on Windows can require privileges")
    def test_rejects_a_link_outside_the_bundle(self):
        other = self.scratch / "elsewhere"
        other.write_text("outside", encoding="utf-8")
        (self.bundle / "bridge" / "escape.txt").symlink_to(other)
        with self.assertRaisesRegex(ValueError, "regular file or directory"):
            validate_bundle(self.bundle)

    def test_packages_only_the_bundle_and_writes_the_expected_asset(self):
        (self.bundle / "unrelated.txt").write_text("outside payload", encoding="utf-8")

        def compile_installer(command, *, check, timeout, env):
            self.assertTrue(check)
            self.assertEqual(timeout, 600)
            payload = Path(env["TERN_INSTALLER_BUNDLE"])
            self.assertNotEqual(payload, self.bundle)
            self.assertEqual(
                {path.name for path in payload.iterdir()},
                {"bridge", "licenses", "web", "tern.exe", "tern-server.exe", "tern-tailnet.exe"},
            )
            validate_bundle(payload)
            self.assertRegex(env["TERN_INSTALLER_VERSION"], r"^1\.\d{8}\.\d+$")
            (Path(command[1][2:]) / PACKAGER["ASSET"]).write_bytes(fake_pe(2))

        with patch.object(subprocess, "run", side_effect=compile_installer):
            result = package("ISCC.exe", self.bundle, self.output)
        self.assertEqual(result, self.output / "tern-windows-x86_64.exe")
        self.assertTrue(result.is_file())

    def test_failed_compiler_creates_no_output(self):
        with patch.object(subprocess, "run", side_effect=subprocess.CalledProcessError(1, "ISCC")):
            with self.assertRaises(subprocess.CalledProcessError):
                package("ISCC.exe", self.bundle, self.output)
        self.assertFalse(self.output.exists())

    def test_upgrade_baseline_changes_only_the_installer_version(self):
        def compile_installer(command, *, env, **_):
            self.assertEqual(env["TERN_INSTALLER_VERSION"], "0.0.0")
            staged = Path(env["TERN_INSTALLER_BUNDLE"])
            for name in PACKAGER["PROGRAMS"]:
                self.assertEqual((staged / name).read_bytes(), (self.bundle / name).read_bytes())
            (Path(command[1][2:]) / PACKAGER["ASSET"]).write_bytes(fake_pe(2))

        with patch.object(subprocess, "run", side_effect=compile_installer):
            package("ISCC.exe", self.bundle, self.output, test_baseline=True)

    def test_existing_output_is_rejected_before_compilation(self):
        self.output.mkdir()
        with patch.object(subprocess, "run") as compiler:
            with self.assertRaises(FileExistsError):
                package("ISCC.exe", self.bundle, self.output)
        compiler.assert_not_called()

    def test_failed_move_leaves_no_partial_installer(self):
        def compile_installer(command, **_):
            (Path(command[1][2:]) / PACKAGER["ASSET"]).write_bytes(fake_pe(2))

        with (
            patch.object(subprocess, "run", side_effect=compile_installer),
            patch.object(Path, "rename", side_effect=PermissionError),
        ):
            with self.assertRaises(PermissionError):
                package("ISCC.exe", self.bundle, self.output)
        self.assertFalse(self.output.exists())


if __name__ == "__main__":
    unittest.main()
