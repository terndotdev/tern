"""Tests for scripts/smoke-windows.py: what it finds wrong with a folder before
it runs anything.

usage: python3 -m unittest discover -s scripts -p 'test_*.py'
"""

import importlib.util
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).with_name("smoke-windows.py")
spec = importlib.util.spec_from_file_location("smoke_windows", SCRIPT)
smoke_windows = importlib.util.module_from_spec(spec)
spec.loader.exec_module(smoke_windows)


class Problems(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.folder = Path(scratch.name)
        for name in smoke_windows.NEEDED:
            path = self.folder / name
            path.parent.mkdir(exist_ok=True)
            path.write_bytes(b"MZ\0KERNEL32.dll\0api-ms-win-core-synch-l1-2-0.dll\0")

    def test_a_folder_that_needs_only_windows_passes(self):
        self.assertEqual(smoke_windows.problems(self.folder), [])

    def test_a_missing_file_is_named(self):
        (self.folder / "bridge/bin.mjs").unlink()
        self.assertEqual(smoke_windows.problems(self.folder), ["bridge/bin.mjs is missing"])

    def test_a_program_that_needs_the_visual_c_runtime_fails(self):
        (self.folder / "tern.exe").write_bytes(
            b"MZ\0VCRUNTIME140_1.dll\0MSVCP140.dll\0api-ms-win-crt-heap-l1-1-0.dll\0"
        )
        self.assertEqual(
            smoke_windows.problems(self.folder),
            [
                "tern.exe needs api-ms-win-crt-heap-l1-1-0.dll, msvcp140.dll, vcruntime140_1.dll,"
                " which a clean PC does not have"
            ],
        )


if __name__ == "__main__":
    unittest.main()
