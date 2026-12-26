"""Exercise release signing and the installer with disposable keys and local files."""

import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest


SCRIPTS = Path(__file__).resolve().parent
VERSION = "1.20261212.0"
TAG = f"v{VERSION}"
DEB = f"tern-desktop_{VERSION}_amd64.deb"
ARCH = f"tern-desktop-{VERSION}-1-x86_64.pkg.tar.zst"
# The names each release keeps, and the package each is a copy of.
COPIES = {"tern-linux-amd64.deb": DEB, "tern-linux-x86_64.pkg.tar.zst": ARCH}


@unittest.skipUnless(
    sys.platform == "linux"
    and os.geteuid() != 0
    and all(shutil.which(tool) for tool in ("gpg", "gpgconf")),
    "requires an unprivileged Linux user and GnuPG",
)
class LinuxInstallerTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        temp = tempfile.TemporaryDirectory(prefix="tern-sign-test-")
        cls.addClassCleanup(temp.cleanup)
        cls.root = Path(temp.name)
        cls.keyring = cls.root / "keys"
        cls.keyring.mkdir(mode=0o700)
        cls.env = {"HOME": str(cls.root), "PATH": os.defpath, "LC_ALL": "C", "TERN_KEYCHAIN": "off"}
        cls.addClassCleanup(
            subprocess.run,
            ["gpgconf", "--homedir", str(cls.keyring), "--kill", "gpg-agent"],
            capture_output=True,
            env=cls.env,
            timeout=10,
        )
        cls.gpg = [
            "gpg", "--no-options", "--homedir", str(cls.keyring),
            "--batch", "--pinentry-mode", "loopback", "--passphrase", "",
        ]
        cls.fingerprint = cls.make_key("Release Test")
        cls.run_gpg("--quick-add-key", cls.fingerprint, "ed25519", "sign", "1d")
        cls.other_fingerprint = cls.make_key("Wrong Test")
        cls.secret = cls.run_gpg("--armor", "--export-secret-subkeys", cls.fingerprint)

        packages = cls.root / "packages"
        for kind, name in (("deb", DEB), ("arch", ARCH)):
            (packages / kind).mkdir(parents=True)
            (packages / kind / name).write_text(f"Synthetic {kind} package\n")
        cls.packages = packages
        cls.stage = cls.root / "stage"
        signed = cls.sign(cls.stage, cls.fingerprint, cls.secret)
        if signed.returncode:
            raise RuntimeError(signed.stderr)

    @classmethod
    def run_gpg(cls, *args):
        return subprocess.run(
            [*cls.gpg, *args], env=cls.env, capture_output=True, text=True, check=True, timeout=20
        ).stdout

    @classmethod
    def make_key(cls, name):
        cls.run_gpg("--quick-generate-key", f"{name} <test@example.invalid>", "ed25519", "cert", "1d")
        listing = cls.run_gpg("--with-colons", "--list-keys", name)
        return next(line.split(":")[9] for line in listing.splitlines() if line.startswith("fpr:"))

    @classmethod
    def sign(cls, stage, fingerprint, key):
        table = json.loads((SCRIPTS.parent / ".github/release-platforms.json").read_text())
        table["release-key"]["fingerprint"] = fingerprint
        platforms = cls.root / "platforms.json"
        platforms.write_text(json.dumps(table))
        return subprocess.run(
            [SCRIPTS / "sign-linux-release.sh", cls.packages, stage, VERSION],
            env={**cls.env, "TERN_RELEASE_PLATFORMS": str(platforms), "RELEASE_SIGNING_PRIVATE_KEY": key},
            capture_output=True, text=True, timeout=20,
        )

    def setUp(self):
        temp = tempfile.TemporaryDirectory(prefix="tern-install-test-")
        self.addCleanup(temp.cleanup)
        self.work = Path(temp.name)
        self.assets = self.work / "assets"
        shutil.copytree(self.stage, self.assets)
        self.bin = self.work / "bin"
        self.bin.mkdir()
        self.env = {
            **self.env,
            "HOME": str(self.work),
            "PATH": f"{self.bin}:{os.defpath}",
            "TEST_ROOT": str(self.work),
            "TEST_DISTRO": "ubuntu",
            "TEST_DISTRO_VERSION": "24.04",
            "TEST_ARCH": "x86_64",
            "BASH_ENV": str(self.work / "bash-env"),
        }
        # Only distribution discovery is replaced. All checksum and OpenPGP
        # verification uses the same binaries as the published installer.
        (self.work / "bash-env").write_text(
            'source() { ID="$TEST_DISTRO"; VERSION_ID="$TEST_DISTRO_VERSION"; }\n'
        )
        self.fake("uname", 'case "$1" in -s) echo Linux;; -m) echo "$TEST_ARCH";; esac')
        self.fake("apt", "exit 99")
        self.fake("pacman", "exit 99")
        self.fake(
            "curl",
            'for arg do previous="${last:-}"; last="$arg"; done\n'
            'case "$last" in https://github.com/terndotdev/tern/releases/download/'
            f'{TAG}/*) ;; *) exit 10;; esac\n'
            'printf "%s\n" "${last##*/}" >> "$TEST_ROOT/downloads"\n'
            'cp "$TEST_ROOT/assets/${last##*/}" "$previous"',
        )
        self.fake(
            "pgrep",
            'if [ "${TEST_RUNNING:-}" = always ]; then exit 0; fi\n'
            'if [ "${TEST_RUNNING:-}" = after-download ] && [ -f "$TEST_ROOT/downloads" ]; then exit 0; fi\n'
            'exit "${TEST_PGREP_STATUS:-1}"',
        )
        self.fake(
            "sudo",
            'for arg do\n'
            '  case "$arg" in /*) arg="${arg##*/}";; esac\n'
            '  printf "%s\n" "$arg"\n'
            'done > "$TEST_ROOT/privileged"\n'
            'exit "${TEST_MANAGER_STATUS:-0}"',
        )

    def fake(self, name, script):
        path = self.bin / name
        path.write_text(f"#!/bin/sh\nset -eu\n{script}\n")
        path.chmod(0o755)

    def install(self, tag=TAG, fingerprint=None):
        return subprocess.run(
            [SCRIPTS / "install-linux.sh", tag, fingerprint or self.fingerprint],
            env=self.env, capture_output=True, text=True, timeout=20,
        )

    def assert_rejected(self, message, **kwargs):
        result = self.install(**kwargs)
        self.assertNotEqual(result.returncode, 0, result.stdout)
        self.assertIn(message, result.stderr)
        self.assertFalse((self.work / "privileged").exists())

    def test_installs_ubuntu_package_using_pinned_primary(self):
        result = self.install(fingerprint=self.fingerprint.lower())
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(
            (self.work / "downloads").read_text().splitlines(),
            ["tern-release.asc", "SHA256SUMS-linux", "SHA256SUMS-linux.sig", DEB],
        )
        self.assertEqual((self.work / "privileged").read_text(), f"apt\ninstall\n--reinstall\n{DEB}\n")

    def test_installs_arch_package_on_cachyos(self):
        self.env["TEST_DISTRO"] = "cachyos"
        result = self.install()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual((self.work / "privileged").read_text(), f"pacman\n-U\n{ARCH}\n")

    def test_abort_before_download_when_running_or_unsupported(self):
        with self.subTest("running"):
            self.env["TEST_RUNNING"] = "always"
            self.assert_rejected("Close tern")
        del self.env["TEST_RUNNING"]
        with self.subTest("architecture"):
            self.env["TEST_ARCH"] = "arm64"
            self.assert_rejected("x86_64 Linux only")
        self.env["TEST_ARCH"] = "x86_64"
        with self.subTest("distribution"):
            self.env["TEST_DISTRO"] = "fedora"
            self.assert_rejected("supports Ubuntu")
        self.assertFalse((self.work / "downloads").exists())

    def test_rechecks_running_state_before_sudo(self):
        self.env["TEST_RUNNING"] = "after-download"
        self.assert_rejected("Close tern")

    def test_process_check_error_fails_closed(self):
        self.env["TEST_PGREP_STATUS"] = "2"
        self.assert_rejected("Could not check whether tern is running")

    def test_invalid_tag_fails_before_download(self):
        self.assert_rejected("versioned release tag", tag="v1.2.3/../../latest")
        self.assertFalse((self.work / "downloads").exists())

    def test_wrong_pin_fails_before_package_download(self):
        self.assert_rejected("pinned release key", fingerprint=self.other_fingerprint)
        self.assertNotIn(DEB, (self.work / "downloads").read_text())

    def test_missing_signature_fails_closed(self):
        (self.assets / "SHA256SUMS-linux.sig").unlink()
        self.assert_rejected("Could not download SHA256SUMS-linux.sig")

    def test_invalid_signature_fails_before_package_download(self):
        (self.assets / "SHA256SUMS-linux.sig").write_bytes(b"invalid signature")
        self.assert_rejected("signature is invalid")
        self.assertNotIn(DEB, (self.work / "downloads").read_text())

    def test_tampered_manifest_fails_closed(self):
        with (self.assets / "SHA256SUMS-linux").open("a") as manifest:
            manifest.write("tampered\n")
        self.assert_rejected("signature is invalid")

    def test_tampered_package_fails_closed(self):
        (self.assets / DEB).write_text("tampered package\n")
        self.assert_rejected("failed SHA-256 verification")

    def test_signed_manifest_covers_the_installer_and_the_copies(self):
        self.assertEqual(
            {path.name for path in self.assets.iterdir()},
            {DEB, ARCH, *COPIES, "install-linux.sh", "SHA256SUMS-linux", "SHA256SUMS-linux.sig", "tern-release.asc"},
        )
        checksums = dict(
            reversed(line.split()) for line in (self.assets / "SHA256SUMS-linux").read_text().splitlines()
        )
        self.assertEqual(set(checksums), {DEB, ARCH, *COPIES, "install-linux.sh", "tern-release.asc"})
        for name, digest in checksums.items():
            self.assertEqual(hashlib.sha256((self.assets / name).read_bytes()).hexdigest(), digest)
        for name, package in COPIES.items():
            self.assertEqual(checksums[name], checksums[package])

    def test_signed_duplicate_package_checksum_fails_closed(self):
        manifest = self.assets / "SHA256SUMS-linux"
        with manifest.open("a") as file:
            file.write(f"{hashlib.sha256((self.assets / DEB).read_bytes()).hexdigest()}  {DEB}\n")
        signature = self.assets / "SHA256SUMS-linux.sig"
        signature.unlink()
        self.run_gpg("--local-user", self.fingerprint, "--detach-sign", "--output", str(signature), str(manifest))
        self.assert_rejected("lacks a unique checksum")

    def test_package_manager_failure_propagates(self):
        self.env["TEST_MANAGER_STATUS"] = "42"
        self.assertEqual(self.install().returncode, 42)

    def test_signer_requires_the_pinned_private_key(self):
        result = self.sign(self.work / "unsigned", self.other_fingerprint, self.secret)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("the one key the platform table pins", result.stderr)
        self.assertFalse((self.work / "unsigned" / "SHA256SUMS-linux.sig").exists())


if __name__ == "__main__":
    unittest.main()
