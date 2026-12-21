"""Exercise the macOS curl installer against local release files in a scratch folder.

Only the network, the process check, the machine's architecture and the code
signature check are replaced: SHA-256, ditto, plutil, PlistBuddy and, where it
is installed, GnuPG are the real tools the published installer runs.
"""

import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import unittest


SCRIPTS = Path(__file__).resolve().parent
VERSION = "1.20261226.0"
OLD_VERSION = "1.20261219.0"
TAG = f"v{VERSION}"
TEAM = "TESTTEAM01"
ARCHIVE = "tern-macos-arm64.zip"
RELEASES = "https://github.com/terndotdev/tern/releases"
GPG = shutil.which("gpg")
SYSTEM_PATH = "/usr/bin:/bin:/usr/sbin:/sbin"


def write_app(folder, version, marker):
    """A stand-in tern.app: the Info.plist the installer reads and a file to tell it apart."""
    contents = folder / "tern.app" / "Contents"
    (contents / "MacOS").mkdir(parents=True)
    (contents / "MacOS" / "tern").write_text(marker)
    (contents / "Info.plist").write_text(
        '<?xml version="1.0" encoding="UTF-8"?>\n'
        '<plist version="1.0"><dict>'
        f"<key>CFBundleShortVersionString</key><string>{version}</string>"
        f"<key>CFBundleVersion</key><string>{version}</string>"
        "</dict></plist>\n"
    )
    return folder / "tern.app"


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


@unittest.skipUnless(sys.platform == "darwin" and os.geteuid() != 0, "requires an unprivileged macOS user")
class MacInstallerTest(unittest.TestCase):
    def setUp(self):
        # A short name: gpg-agent's socket path must fit in 104 bytes.
        temp = tempfile.TemporaryDirectory(prefix="tern-mi-")
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.assets = self.root / "assets"
        self.assets.mkdir()
        self.applications = self.root / "Applications"
        self.applications.mkdir()
        self.bin = self.root / "bin"
        self.bin.mkdir()
        self.fingerprint = "0" * 40
        self.env = {
            "HOME": str(self.root),
            "PATH": f"{self.bin}:{SYSTEM_PATH}",
            "LC_ALL": "C",
            "TMPDIR": str(self.root),
            "TERN_KEYCHAIN": "off",
            "TERN_INSTALL_DIR": str(self.applications),
            "TEST_ROOT": str(self.root),
        }
        self.publish(VERSION)
        self.fake("uname", 'case "$1" in -s) echo Darwin;; -m) echo "${TEST_ARCH:-arm64}";; esac')
        # Serves the release files; only the latest manifest comes from the
        # latest release, everything else from the tag.
        self.fake(
            "curl",
            'for arg do previous="${last:-}"; last="$arg"; done\n'
            'case "$last" in\n'
            f'  {RELEASES}/latest/download/latest-macos.json) ;;\n'
            f'  {RELEASES}/download/$TEST_TAG/*) ;;\n'
            '  *) exit 10;;\n'
            'esac\n'
            'printf "%s\\n" "${last#*/releases/}" >> "$TEST_ROOT/downloads"\n'
            '[ -f "$TEST_ROOT/assets/${last##*/}" ] || exit 22\n'
            'cp "$TEST_ROOT/assets/${last##*/}" "$previous"',
        )
        self.env["TEST_TAG"] = TAG
        self.fake(
            "pgrep",
            'if [ "${TEST_RUNNING:-}" = always ]; then exit 0; fi\n'
            f'if [ "${{TEST_RUNNING:-}}" = after-download ] && grep -q {ARCHIVE} "$TEST_ROOT/downloads" 2>/dev/null; '
            'then exit 0; fi\n'
            'exit "${TEST_PGREP_STATUS:-1}"',
        )
        # Records the requirement the installer asks for and answers as a
        # Developer ID signature would, or as a wrong one does.
        self.fake(
            "codesign",
            'printf "%s\\n" "$@" > "$TEST_ROOT/codesign"\n'
            'exit "${TEST_CODESIGN_STATUS:-0}"',
        )

    def fake(self, name, script):
        path = self.bin / name
        path.write_text(f"#!/bin/sh\nset -eu\n{script}\n")
        path.chmod(0o755)

    def publish(self, version, app_version=None, extra=None):
        """Writes the release files the installer downloads, as release-macos packs them."""
        for path in self.assets.iterdir():
            path.unlink()
        with tempfile.TemporaryDirectory(dir=self.root) as scratch:
            app = write_app(Path(scratch), app_version or version, f"tern {version}")
            if extra:
                (Path(scratch) / extra).write_text("extra")
                subprocess.run(["ditto", "-c", "-k", scratch, str(self.assets / ARCHIVE)], check=True)
            else:
                subprocess.run(["ditto", "-c", "-k", "--sequesterRsrc", "--keepParent", str(app),
                                str(self.assets / ARCHIVE)], check=True)
        archive = self.assets / ARCHIVE
        manifest = {"schema": 1, "version": version, "archive": ARCHIVE, "sha256": digest(archive),
                    "size": archive.stat().st_size}
        (self.assets / "latest-macos.json").write_text(json.dumps(manifest, indent=2) + "\n")
        (self.assets / "install-macos.sh").write_bytes((SCRIPTS / "install-macos.sh").read_bytes())
        (self.assets / "tern-release.asc").write_text("stand-in key\n")
        self.write_sums()

    def write_sums(self):
        names = sorted(p.name for p in self.assets.iterdir() if not p.name.startswith("SHA256SUMS"))
        (self.assets / "SHA256SUMS-macos").write_text(
            "".join(f"{digest(self.assets / name)}  {name}\n" for name in names)
        )

    def installer(self):
        """The published installer with the test's Team ID and release key pinned in place of tern's."""
        text = (SCRIPTS / "install-macos.sh").read_text()
        text, teams = re.subn(r"(?m)^team_id=.*$", f"team_id={TEAM}", text)
        text, keys = re.subn(r"(?m)^release_fingerprint=.*$", f"release_fingerprint={self.fingerprint}", text)
        self.assertEqual((teams, keys), (1, 1))
        path = self.root / "install-macos.sh"
        path.write_text(text)
        path.chmod(0o755)
        return path

    def install(self, *args):
        return subprocess.run([self.installer(), *args], env=self.env, capture_output=True, text=True,
                              timeout=60)

    def downloads(self):
        path = self.root / "downloads"
        return path.read_text().splitlines() if path.exists() else []

    def installed_marker(self):
        return (self.applications / "tern.app/Contents/MacOS/tern").read_text()

    def assert_rejected(self, message, *args):
        result = self.install(*args)
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn(message, result.stderr)
        self.assertEqual([p.name for p in self.applications.iterdir() if p.name != "tern.app"], [])
        return result

    def test_installs_the_latest_release_from_its_tag(self):
        result = self.install()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(f"Installed tern {VERSION}", result.stdout)
        self.assertEqual(self.downloads(), [
            "latest/download/latest-macos.json",
            f"download/{TAG}/SHA256SUMS-macos",
            f"download/{TAG}/latest-macos.json",
            f"download/{TAG}/{ARCHIVE}",
        ])
        self.assertEqual(self.installed_marker(), f"tern {VERSION}")
        # Nothing is left beside the app, and it carries no quarantine.
        self.assertEqual([p.name for p in self.applications.iterdir()], ["tern.app"])
        xattrs = subprocess.run(["xattr", "-r", str(self.applications / "tern.app")], capture_output=True,
                                text=True).stdout
        self.assertNotIn("com.apple.quarantine", xattrs)
        requirement = (self.root / "codesign").read_text().splitlines()
        self.assertEqual(requirement[:4], ["--verify", "--deep", "--strict", "-R"])
        self.assertEqual(requirement[4], f'=identifier "io.github.opficdev.tern" and anchor apple generic and '
                                         f'certificate leaf[subject.OU] = "{TEAM}"')

    def test_a_named_tag_skips_the_latest_manifest(self):
        result = self.install(TAG)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertNotIn("latest/download/latest-macos.json", self.downloads())

    def test_replaces_an_installed_app_in_place(self):
        write_app(self.applications, OLD_VERSION, "old tern")
        result = self.install(TAG)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.installed_marker(), f"tern {VERSION}")
        self.assertEqual([p.name for p in self.applications.iterdir()], ["tern.app"])

    def test_refuses_before_downloading_when_running_or_unsupported(self):
        for env, message in [
            ({"TEST_RUNNING": "always"}, "Quit tern"),
            ({"TEST_PGREP_STATUS": "2"}, "Could not check whether tern is running"),
            ({"TEST_ARCH": "x86_64"}, "Apple Silicon Macs only"),
        ]:
            with self.subTest(env=env):
                saved = dict(self.env)
                self.env.update(env)
                self.assert_rejected(message, TAG)
                self.env = saved
        self.assert_rejected("versioned release tag", "v1.2.3/../../latest")
        self.assertEqual(self.downloads(), [])

    def test_rechecks_that_tern_is_closed_before_replacing_it(self):
        write_app(self.applications, OLD_VERSION, "old tern")
        self.env["TEST_RUNNING"] = "after-download"
        self.assert_rejected("Quit tern", TAG)
        self.assertEqual(self.installed_marker(), "old tern")

    def test_an_unwritable_folder_names_another_place(self):
        self.applications.chmod(0o555)
        self.addCleanup(self.applications.chmod, 0o755)
        self.assert_rejected("TERN_INSTALL_DIR", TAG)
        self.assertEqual(self.downloads(), [])

    def test_a_tampered_archive_installs_nothing(self):
        write_app(self.applications, OLD_VERSION, "old tern")
        with (self.assets / ARCHIVE).open("ab") as archive:
            archive.write(b"tampered")
        self.assert_rejected(f"{ARCHIVE} failed SHA-256 verification", TAG)
        self.assertEqual(self.installed_marker(), "old tern")

    def test_a_manifest_the_checksums_do_not_list_is_refused(self):
        manifest = json.loads((self.assets / "latest-macos.json").read_text())
        manifest["sha256"] = "0" * 64
        (self.assets / "latest-macos.json").write_text(json.dumps(manifest))
        self.assert_rejected("latest-macos.json failed SHA-256 verification", TAG)
        # Listed, but naming another archive digest than the checksums do.
        self.write_sums()
        self.assert_rejected("disagree about the archive", TAG)
        self.assertNotIn(f"download/{TAG}/{ARCHIVE}", self.downloads())

    def test_a_manifest_for_another_version_is_refused(self):
        self.publish(OLD_VERSION)
        self.assert_rejected("names another version", TAG)

    def test_an_app_of_another_version_is_refused(self):
        self.publish(VERSION, app_version=OLD_VERSION)
        self.assert_rejected(f"is version '{OLD_VERSION}', not {VERSION}", TAG)

    def test_an_archive_with_more_than_the_app_is_refused(self):
        self.publish(VERSION, extra="payload.txt")
        self.assert_rejected("does not hold tern.app alone", TAG)

    def test_an_app_not_signed_by_tern_installs_nothing(self):
        write_app(self.applications, OLD_VERSION, "old tern")
        self.env["TEST_CODESIGN_STATUS"] = "3"
        self.assert_rejected(f"not signed by tern's Developer ID ({TEAM})", TAG)
        self.assertEqual(self.installed_marker(), "old tern")

    def test_a_missing_file_fails_closed(self):
        (self.assets / ARCHIVE).unlink()
        self.assert_rejected(f"Could not download {ARCHIVE} for {TAG}", TAG)


@unittest.skipUnless(sys.platform == "darwin" and os.geteuid() != 0 and GPG and shutil.which("gpgconf"),
                     "requires an unprivileged macOS user and GnuPG")
class MacInstallerSignatureTest(MacInstallerTest):
    """With GnuPG installed, the checksum list must carry the pinned release key's signature."""

    def setUp(self):
        super().setUp()
        tools = self.root / "gnupg-bin"
        tools.mkdir()
        for tool in ("gpg", "gpgconf", "gpg-agent"):
            found = shutil.which(tool)
            if found:
                (tools / tool).symlink_to(found)
        self.env["PATH"] = f"{self.bin}:{tools}:{SYSTEM_PATH}"
        self.keyring = self.root / "keys"
        self.keyring.mkdir(mode=0o700)
        self.addCleanup(subprocess.run, ["gpgconf", "--homedir", str(self.keyring), "--kill", "all"],
                        capture_output=True, env=self.env, timeout=10)
        self.gpg = ["gpg", "--no-options", "--homedir", str(self.keyring), "--batch",
                    "--pinentry-mode", "loopback", "--passphrase", ""]
        self.fingerprint = self.make_key("Release Test")
        self.run_gpg("--quick-add-key", self.fingerprint, "ed25519", "sign", "1d")
        self.other = self.make_key("Wrong Test")
        self.run_gpg("--quick-add-key", self.other, "ed25519", "sign", "1d")
        self.sign(self.fingerprint)

    def run_gpg(self, *args):
        return subprocess.run([*self.gpg, *args], env=self.env, capture_output=True, text=True,
                              check=True, timeout=30).stdout

    def make_key(self, name):
        self.run_gpg("--quick-generate-key", f"{name} <test@example.invalid>", "ed25519", "cert", "1d")
        listing = self.run_gpg("--with-colons", "--list-keys", name)
        return next(line.split(":")[9] for line in listing.splitlines() if line.startswith("fpr:"))

    def sign(self, fingerprint):
        (self.assets / "tern-release.asc").write_text(self.run_gpg("--armor", "--export", fingerprint))
        self.write_sums()
        signature = self.assets / "SHA256SUMS-macos.sig"
        signature.unlink(missing_ok=True)
        self.run_gpg("--local-user", fingerprint, "--detach-sign", "--output", str(signature),
                     str(self.assets / "SHA256SUMS-macos"))

    def publish(self, version, app_version=None, extra=None):
        super().publish(version, app_version, extra)
        if hasattr(self, "gpg"):
            self.sign(self.fingerprint)

    def test_installs_the_latest_release_from_its_tag(self):
        result = self.install()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("Verified the release checksums with GnuPG.", result.stdout)
        self.assertEqual(self.downloads(), [
            "latest/download/latest-macos.json",
            f"download/{TAG}/SHA256SUMS-macos",
            f"download/{TAG}/SHA256SUMS-macos.sig",
            f"download/{TAG}/tern-release.asc",
            f"download/{TAG}/latest-macos.json",
            f"download/{TAG}/{ARCHIVE}",
        ])

    def test_a_manifest_the_checksums_do_not_list_is_refused(self):
        # A changed list fails its signature before the manifest is read.
        manifest = json.loads((self.assets / "latest-macos.json").read_text())
        manifest["sha256"] = "0" * 64
        (self.assets / "latest-macos.json").write_text(json.dumps(manifest))
        self.write_sums()
        self.assert_rejected("checksum signature is invalid", TAG)

    def test_a_signature_by_another_key_is_refused(self):
        self.sign(self.other)
        self.assert_rejected("not signed by the pinned release key", TAG)
        self.assertNotIn(f"download/{TAG}/{ARCHIVE}", self.downloads())

    def test_a_missing_signature_fails_closed(self):
        (self.assets / "SHA256SUMS-macos.sig").unlink()
        self.assert_rejected("Could not download SHA256SUMS-macos.sig", TAG)


if __name__ == "__main__":
    unittest.main()
