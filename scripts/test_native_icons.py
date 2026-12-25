"""Check the native containers without Apple or Windows tooling."""

import importlib.util
import json
import math
from pathlib import Path
import re
import shutil
import struct
import tempfile
import unittest
from unittest.mock import patch


SCRIPT = Path(__file__).with_name("generate-native-icons.py")
spec = importlib.util.spec_from_file_location("native_icons", SCRIPT)
icons = importlib.util.module_from_spec(spec)
spec.loader.exec_module(icons)


class NativeIcons(unittest.TestCase):
    def assert_icns(self, directory):
        icns = (directory / "tern.icns").read_bytes()
        self.assertEqual(struct.unpack_from(">4sI", icns), (b"icns", len(icns)))
        representations = {
            b"icp4": 16, b"icp5": 32, b"ic07": 128, b"ic08": 256, b"ic09": 512,
            b"ic11": 32, b"ic12": 64, b"ic13": 256, b"ic14": 512, b"ic10": 1024,
        }
        offset = 8
        while offset < len(icns):
            kind, length = struct.unpack_from(">4sI", icns, offset)
            size = representations.pop(kind)
            png = (directory / "light" / f"{size}.png").read_bytes()
            self.assertEqual(length, len(png) + 8)
            self.assertEqual(icns[offset + 8:offset + length], png)
            offset += length
        self.assertEqual(offset, len(icns))
        self.assertEqual(representations, {})

    def assert_ico(self, directory):
        ico = (directory / "tern.ico").read_bytes()
        expected_sizes = (16, 24, 32, 48, 64, 128, 256)
        self.assertEqual(struct.unpack_from("<HHH", ico), (0, 1, len(expected_sizes)))
        next_payload = 6 + 16 * len(expected_sizes)
        for index, size in enumerate(expected_sizes):
            entry = struct.unpack_from("<BBBBHHII", ico, 6 + index * 16)
            width, height, colors, reserved, planes, depth, length, offset = entry
            self.assertEqual((width or 256, height or 256), (size, size))
            self.assertEqual((colors, reserved, planes, depth), (0, 0, 1, 32))
            png = (directory / "dark" / f"{size}.png").read_bytes()
            self.assertEqual((length, offset), (len(png), next_payload))
            self.assertEqual(ico[offset:offset + length], png)
            next_payload += length
        self.assertEqual(next_payload, len(ico))

    def assert_icon_composer(self, directory):
        document = directory / "tern.icon"
        icon = json.loads((document / "icon.json").read_text())
        background = icon["fill-specializations"]
        layer = icon["groups"][0]["layers"][0]
        # Light by default and dark in Dark Mode, for the background and the
        # mark. The tinted style takes the light mark, so it stays visible.
        self.assertEqual(
            [entry.get("appearance") for entry in background + layer["fill-specializations"]],
            [None, "dark", None, "dark", "tinted"],
        )
        self.assertEqual(layer["fill-specializations"][2], layer["fill-specializations"][1] | {"appearance": "tinted"})
        self.assertEqual(background[0]["value"]["solid"], "srgb:0.96078,0.96078,0.95686,1.00000")
        self.assertEqual(background[1]["value"]["solid"], "srgb:0.04314,0.04314,0.04706,1.00000")
        self.assertEqual(layer["fill-specializations"][0]["value"]["solid"], "srgb:0.06275,0.06275,0.06667,1.00000")
        self.assertEqual(layer["fill-specializations"][1]["value"]["solid"], "srgb:0.98039,0.98039,0.98039,1.00000")
        # The 928-point source background fills the 1024-point canvas.
        self.assertEqual(layer["position"]["scale"], 1.10345)
        mark = (document / "Assets" / layer["image-name"]).read_text()
        source = (icons.SOURCES / "tern-light.svg").read_text()
        paths = [line.strip() for line in source.splitlines() if line.strip().startswith("<path")]
        self.assertEqual(len(paths), 3)
        for path in paths:
            self.assertIn(path, mark)
        self.assertNotIn("<rect", mark)

    def assert_maskable(self, directory):
        source = (directory / "web/tern-maskable.svg").read_text()
        # The background reaches every edge, so no system draws its own frame
        # around a transparent corner.
        self.assertIn('<rect width="1024" height="1024" fill="#0b0b0c"/>', source)
        self.assertIn('fill="#fafafa"', source)
        # A curve stays within its control points, so when they are all in the
        # safe zone, no mask cuts the mark.
        scale = float(re.search(r"scale\(([\d.]+)\)", source)[1])
        paths = re.findall(r'<path d="([^"]+)"', source)
        self.assertEqual(paths, list(icons.read_mark("dark")[3]))
        for path in paths:
            # Every number is an absolute coordinate in these commands.
            self.assertLessEqual(set(re.findall("[A-Za-z]", path)), set("MCLZ"))
            numbers = [float(number) for number in re.findall(r"-?[\d.]+", path)]
            self.assertEqual(len(numbers) % 2, 0)
            for x, y in zip(numbers[::2], numbers[1::2]):
                self.assertLessEqual(math.dist((x, y), (512, 512)) * scale, 1024 * 0.4)

    def test_icon_composer_alone_needs_no_renderer(self):
        def render(source, size):
            raise AssertionError("tern.icon must not need rsvg-convert")

        with tempfile.TemporaryDirectory() as tmp, patch.object(icons, "render_png", render):
            directory = Path(tmp)
            icons.write_icon_composer(directory)
            self.assert_icon_composer(directory)
            self.assertEqual(sorted(path.name for path in directory.iterdir()), ["tern.icon"])

    def test_icon_composer_refuses_different_marks(self):
        light = icons.read_mark("light")
        moved = (light[0], light[1], light[2], light[3][:2])
        with tempfile.TemporaryDirectory() as tmp, patch.object(
            icons, "read_mark", lambda theme: light if theme == "light" else moved
        ):
            with self.assertRaisesRegex(ValueError, "same mark"):
                icons.write_icon_composer(Path(tmp))

    def test_both_variants_render_with_light_icns_and_dark_ico(self):
        def render(source, size, color_types=None):
            return f"{source.name} {size}".encode()

        with tempfile.TemporaryDirectory() as tmp, patch.object(icons, "render_png", render):
            directory = Path(tmp)
            icons.generate(directory)
            for theme in ("light", "dark"):
                for size in (16, 24, 32, 48, 64, 128, 256, 512, 1024):
                    png = directory / theme / f"{size}.png"
                    self.assertEqual(png.read_bytes(), f"tern-{theme}.svg {size}".encode())
            self.assert_icns(directory)
            self.assert_ico(directory)
            self.assert_icon_composer(directory)
            self.assert_maskable(directory)
            self.assertEqual(
                (directory / "web/tern-maskable-512.png").read_bytes(), b"tern-maskable.svg 512"
            )

    @unittest.skipUnless(shutil.which("rsvg-convert"), "requires librsvg's rsvg-convert")
    def test_render_is_repeatable(self):
        with tempfile.TemporaryDirectory() as tmp:
            first = Path(tmp) / "first"
            second = Path(tmp) / "second"
            icons.generate(first)
            icons.generate(second)
            self.assert_icns(first)
            self.assert_ico(first)
            first_files = sorted(path.relative_to(first) for path in first.rglob("*") if path.is_file())
            second_files = sorted(path.relative_to(second) for path in second.rglob("*") if path.is_file())
            self.assertEqual(first_files, second_files)
            for path in first_files:
                with self.subTest(path=path):
                    self.assertEqual((first / path).read_bytes(), (second / path).read_bytes())


if __name__ == "__main__":
    unittest.main()
