"""Tests for scripts/pr-images.sh, against a repository on disk standing in for
origin.

usage: python3 -m unittest discover -s scripts -p 'test_*.py'
"""

import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parent / "pr-images.sh"
BASH = shutil.which("bash")
REF = "refs/screenshots/pr-7"


class PrImages(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.scratch = Path(scratch.name)
        # No GIT_* from the caller, so nothing reaches the real repository.
        self.env = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}
        self.env.update(
            HOME=str(self.scratch),
            GIT_AUTHOR_NAME="t",
            GIT_AUTHOR_EMAIL="t@example.com",
            GIT_COMMITTER_NAME="t",
            GIT_COMMITTER_EMAIL="t@example.com",
        )
        self.origin = self.scratch / "origin.git"
        self.clone = self.scratch / "clone"
        self.git(self.scratch, "init", "--quiet", "--bare", str(self.origin))
        self.git(self.scratch, "clone", "--quiet", str(self.origin), str(self.clone))

    def git(self, folder, *args):
        return subprocess.run(
            ["git", *args], cwd=folder, env=self.env, check=True, capture_output=True, text=True
        ).stdout

    def image(self, name, text):
        path = self.scratch / name
        path.write_text(text)
        return str(path)

    def run_script(self, *args):
        return subprocess.run(
            [BASH, str(SCRIPT), *args], cwd=self.clone, env=self.env, capture_output=True, text=True
        )

    def files(self):
        return self.git(self.origin, "ls-tree", "--name-only", REF).split()

    def test_a_second_run_keeps_the_first_images_and_their_commit(self):
        first = self.run_script("7", self.image("light.png", "a"))
        self.assertEqual(first.returncode, 0, first.stderr)
        earlier = self.git(self.origin, "rev-parse", REF).strip()
        second = self.run_script("7", self.image("dark.png", "b"))
        self.assertEqual(second.returncode, 0, second.stderr)

        self.assertEqual(self.files(), ["dark.png", "light.png"])
        self.assertEqual(self.git(self.origin, "rev-parse", f"{REF}^").strip(), earlier)
        tip = self.git(self.origin, "rev-parse", REF).strip()
        self.assertTrue(second.stdout.strip().endswith(f"/{tip}/dark.png"), second.stdout)
        self.assertEqual(self.git(self.origin, "for-each-ref", "refs/heads"), "")

    def test_a_refused_image_pushes_nothing(self):
        good = self.image("light.png", "a")
        for bad in (self.image("my shot.png", "b"), self.image("note.txt", "c"), good):
            result = self.run_script("7", good, bad)
            self.assertEqual(result.returncode, 1, bad)
        self.assertEqual(self.git(self.origin, "for-each-ref"), "")


if __name__ == "__main__":
    unittest.main()
