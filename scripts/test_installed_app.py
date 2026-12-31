"""Runs scripts/installed-app/run.test.mjs, the tests of what the installed app
scenario decides without an app, so common-lint runs them with the other scripts'.

usage: python3 scripts/test_installed_app.py
"""

import shutil
import subprocess
import unittest
from pathlib import Path

TESTS = Path(__file__).parent / "installed-app" / "run.test.mjs"


class InstalledApp(unittest.TestCase):
    def test_the_scenarios_own_tests_pass(self):
        node = shutil.which("node")
        self.assertIsNotNone(node, "Install Node 22 or later, which the scenario runs on")
        result = subprocess.run(
            [node, "--test", str(TESTS)], capture_output=True, text=True, timeout=120
        )
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)


if __name__ == "__main__":
    unittest.main()
