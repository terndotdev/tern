"""Check the native containers without Apple or Windows tooling."""

import importlib.util
from pathlib import Path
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
            png = (directory / "light" / f"{size}.png").read_bytes()
            self.assertEqual((length, offset), (len(png), next_payload))
            self.assertEqual(ico[offset:offset + length], png)
            next_payload += length
        self.assertEqual(next_payload, len(ico))

    def test_both_variants_render_but_native_files_use_light(self):
        def render(source, size):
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
