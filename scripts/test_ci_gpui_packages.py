"""Tests for scripts/ci-gpui-packages.sh with stand-ins for sudo and apt-get:
a download that stalls is tried again, and `wait` ends whatever became of the
install, with its log when it failed.

usage: python3 -m unittest discover -s scripts -p 'test_*.py'
"""

import os
import signal
import subprocess
import tempfile
import time
import unittest
from pathlib import Path

SCRIPT = Path(__file__).with_name("ci-gpui-packages.sh")

# Runs what it was asked to as this user, `timeout` without its limit. What
# would change the machine, such as `rm` and `sed`, is left out.
SUDO = """#!/bin/bash
case "$1" in
timeout) exec "${@:4}" ;;
apt-get) exec "$@" ;;
esac
"""

# Notes what it was asked for, and answers a download with the next status in
# `downloads`, or 0 once there is none.
APT = """#!/bin/bash
case "$*" in
*--download-only*) step=download ;;
*--no-download*) step=install ;;
*) step=update ;;
esac
echo "$step" >> "$FAKE/calls"
echo "apt $step"
if [[ "$step" == download ]]; then
	if [[ -e "$FAKE/stall" ]]; then exec sleep 60; fi
	read -r status < "$FAKE/downloads" || status=0
	sed 1d "$FAKE/downloads" > "$FAKE/rest" && mv "$FAKE/rest" "$FAKE/downloads"
	((status == 0)) && echo "Fetched 45.3 MB in 2s (22.6 MB/s)"
	exit "$status"
fi
"""


class Packages(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name)
        for name, text in (("sudo", SUDO), ("apt-get", APT)):
            command = self.folder / "bin" / name
            command.parent.mkdir(exist_ok=True)
            command.write_text(text)
            command.chmod(0o755)
        self.script = SCRIPT
        self.downloads()

    def downloads(self, *statuses):
        (self.folder / "downloads").write_text("".join(f"{status}\n" for status in statuses))

    def stall(self):
        (self.folder / "stall").touch()
        self.addCleanup(self.stop)

    def stop(self):
        """Kills the install and the apt-get it runs, if they still do."""
        try:
            os.killpg(self.group, signal.SIGKILL)
        except ProcessLookupError:
            pass

    def run_script(self, mode, **options):
        env = {
            "PATH": f"{self.folder / 'bin'}:/usr/bin:/bin",
            "HOME": str(self.folder),
            "RUNNER_TEMP": str(self.folder),
            "FAKE": str(self.folder),
        }
        return subprocess.run(
            [str(self.script), mode], env=env, capture_output=True, text=True, timeout=30, **options
        )

    def start(self):
        # In a group of its own, so a test can stop it without stopping itself.
        started = self.run_script("start", process_group=0)
        self.assertEqual(started.returncode, 0, started.stderr)
        self.group = os.getpgid(int((self.folder / "gpui-packages.pid").read_text()))

    def calls(self):
        return (self.folder / "calls").read_text().split()

    def test_it_downloads_and_then_installs_what_it_has(self):
        self.start()
        waited = self.run_script("wait")
        self.assertEqual(waited.returncode, 0, waited.stdout)
        self.assertEqual(self.calls(), ["update", "download", "install"])
        self.assertEqual(waited.stdout, "Fetched 45.3 MB in 2s (22.6 MB/s)\n")

    def test_a_download_that_took_too_long_is_tried_again(self):
        self.downloads(124)
        self.start()
        waited = self.run_script("wait")
        self.assertEqual(waited.returncode, 0, waited.stdout)
        self.assertEqual(self.calls(), ["update", "download"] * 2 + ["install"])
        self.assertIn("Download 1 of 3 failed or took too long", waited.stdout)

    def test_it_gives_up_after_the_last_try_and_shows_the_log(self):
        self.downloads(124, 100, 124)
        self.start()
        waited = self.run_script("wait")
        self.assertEqual(waited.returncode, 1)
        self.assertEqual(self.calls(), ["update", "download"] * 3)
        self.assertIn("The package install failed.", waited.stdout)
        self.assertIn("Download 3 of 3 failed", waited.stdout)

    def test_an_install_that_was_killed_does_not_keep_it_waiting(self):
        self.stall()
        self.start()
        self.wait_for_the_download()
        self.stop()
        waited = self.run_script("wait")
        self.assertEqual(waited.returncode, 1)
        self.assertIn("stopped without saying how it ended", waited.stdout)
        self.assertIn("apt download", waited.stdout)

    def test_an_install_past_the_limit_does_not_keep_it_waiting(self):
        self.script = self.folder / SCRIPT.name
        text = SCRIPT.read_text()
        self.assertIn("\nlimit=660\n", text)
        self.script.write_text(text.replace("\nlimit=660\n", "\nlimit=1\n"))
        self.script.chmod(0o755)
        self.stall()
        self.start()
        self.wait_for_the_download()
        waited = self.run_script("wait")
        self.assertEqual(waited.returncode, 1)
        self.assertIn("not done after 1 seconds", waited.stdout)
        self.assertIn("apt download", waited.stdout)

    def wait_for_the_download(self):
        deadline = time.monotonic() + 20
        log = self.folder / "gpui-packages.log"
        while "apt download" not in log.read_text():
            self.assertLess(time.monotonic(), deadline, "the download never started")
            time.sleep(0.05)


if __name__ == "__main__":
    unittest.main()
