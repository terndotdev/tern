"""Tests for the generator of the web client's colors."""

import importlib.util
import json
import unittest
from pathlib import Path

SCRIPT = Path(__file__).with_name("web-theme.py")
SPEC = importlib.util.spec_from_file_location("web_theme", SCRIPT)
web_theme = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(web_theme)
FIXED = "pub fn claude_mark() -> Hsla {\n    rgb(0xd97757).into()\n}\n"


def code(line, comment):
    return {
        "editor.background": line,
        "editor.line_number": line,
        "created": comment,
        "created.background": comment,
        "syntax": {"comment": {"color": comment}, "emphasis": {"font_style": "italic"}},
    }


def themes(light, dark, surfaces=({"message": "#eeeeee"}, {"message": "#111111"})):
    return json.dumps({
        "themes": [
            {"name": "Light", "mode": "light", "colors": light, "surfaces": surfaces[0], "terminal": {"bright_red": "#a40e26"}, "highlight": code("#929292", "#5c5c5c")},
            {"name": "Dark", "mode": "dark", "colors": dark, "surfaces": surfaces[1], "terminal": {"bright_red": "#ff938a"}, "highlight": code("#8f8f8f", "#737373")},
        ]
    })


class WebTheme(unittest.TestCase):
    def test_each_color_becomes_a_token_for_light_and_dark(self):
        css = web_theme.render(themes(
            {"popover.background": "#FFFFFF", "popover.foreground": "#18181b", "tab_bar.segmented.background": "#f4f4f5"},
            {"popover.background": "#111111", "popover.foreground": "#f5f5f5", "tab_bar.segmented.background": "#ffffff0a"},
        ), FIXED)
        self.assertIn("\t--color-popover: light-dark(#ffffff, #111111);\n", css)
        self.assertIn("\t--color-popover-foreground: light-dark(#18181b, #f5f5f5);\n", css)
        self.assertIn("\t--color-tab-bar-segmented: light-dark(#f4f4f5, #ffffff0a);\n", css)
        self.assertIn("\t--color-surface-message: light-dark(#eeeeee, #111111);\n", css)
        self.assertIn("\t--color-terminal-bright-red: light-dark(#a40e26, #ff938a);\n", css)

    def test_code_has_the_colors_of_the_editor_and_of_its_words(self):
        css = web_theme.render(themes({}, {}), FIXED)
        self.assertIn("\t--color-editor: light-dark(#929292, #8f8f8f);\n", css)
        self.assertIn("\t--color-editor-line-number: light-dark(#929292, #8f8f8f);\n", css)
        self.assertIn("\t--color-syntax-comment: light-dark(#5c5c5c, #737373);\n", css)
        # A word that is only slanted has no color, and no marks of changes are drawn.
        self.assertNotIn("emphasis", css)
        self.assertNotIn("created", css)

    def test_no_color_of_tailwinds_own_is_left(self):
        css = web_theme.render(themes({"ring": "#a1a1a1"}, {"ring": "#737373"}), FIXED)
        self.assertIn("@theme {\n\t--color-*: initial;\n", css)

    def test_the_page_color_keeps_its_own_name(self):
        css = web_theme.render(themes({"background": "#fcfcfc"}, {"background": "#000000"}), FIXED)
        self.assertIn("\t--color-background: light-dark(#fcfcfc, #000000);\n", css)

    def test_a_color_of_one_theme_alone_is_refused(self):
        with self.assertRaisesRegex(ValueError, "only one theme has .*ring"):
            web_theme.render(themes({"ring": "#a1a1a1"}, {}), FIXED)

    def test_what_is_no_hex_color_is_refused(self):
        with self.assertRaisesRegex(ValueError, "Light: ring is not a hex color"):
            web_theme.render(themes({"ring": "red"}, {"ring": "#737373"}), FIXED)

    def test_two_colors_of_one_name_are_refused(self):
        both = {"border": "#e4e4e7", "border.background": "#ffffff"}
        with self.assertRaisesRegex(ValueError, "--color-border"):
            web_theme.render(themes(both, both), FIXED)

    def test_the_committed_file_is_current(self):
        self.assertEqual(
            (web_theme.ROOT / web_theme.OUTPUT).read_text(encoding="utf-8"),
            web_theme.render(*(
                (web_theme.ROOT / path).read_text(encoding="utf-8")
                for path in (web_theme.THEMES, web_theme.FIXED)
            )),
        )


if __name__ == "__main__":
    unittest.main()
