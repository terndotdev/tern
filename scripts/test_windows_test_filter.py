"""Tests for scripts/windows-test-filter.py: the list's entries become one
filter that leaves out exactly them.

usage: python3 -m unittest discover -s scripts -p 'test_*.py'
"""

import importlib.util
import unittest
from pathlib import Path

SCRIPT = Path(__file__).with_name("windows-test-filter.py")
spec = importlib.util.spec_from_file_location("windows_test_filter", SCRIPT)
windows_test_filter = importlib.util.module_from_spec(spec)
spec.loader.exec_module(windows_test_filter)


class Filter(unittest.TestCase):
    def test_comments_and_blank_lines_are_not_entries(self):
        text = "# why (#1219)\nbinary_id(a) & test(=x)\n\n  # more\n  binary_id(b)  \n"
        self.assertEqual(
            windows_test_filter.entries(text), ["binary_id(a) & test(=x)", "binary_id(b)"]
        )

    def test_every_entry_is_left_out_on_its_own(self):
        self.assertEqual(
            windows_test_filter.expression(["binary_id(a) & test(=x)", "binary_id(b)"]),
            "not ((binary_id(a) & test(=x)) | (binary_id(b)))",
        )

    def test_an_empty_list_runs_every_test(self):
        self.assertEqual(windows_test_filter.expression([]), "all()")

    def test_the_list_in_the_tree_has_entries_that_each_name_a_binary(self):
        skips = windows_test_filter.entries(windows_test_filter.SKIPS.read_text(encoding="utf-8"))
        self.assertTrue(skips)
        for skip in skips:
            self.assertTrue(skip.startswith("binary_id("), skip)


if __name__ == "__main__":
    unittest.main()
