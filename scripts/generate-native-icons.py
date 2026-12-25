#!/usr/bin/env python3
"""Render tern's source SVGs using Python 3 and librsvg's rsvg-convert.

With --icon-composer, write only the macOS Icon Composer document, which needs
Python 3 alone: Xcode's actool compiles it in scripts/bundle-macos.sh.
"""

import argparse
import json
from pathlib import Path
import struct
import subprocess
import xml.etree.ElementTree as ElementTree


SOURCES = Path(__file__).resolve().parents[1] / "assets/icons"
PNG_SIGNATURE = b"\x89PNG\r\n\x1a\n"
# PNG color types.
RGB, RGBA = 2, 6

# The @2x types have the same pixels as the corresponding larger 1x sizes.
ICNS_SLOTS = (
    (b"icp4", 16), (b"ic11", 32),
    (b"icp5", 32), (b"ic12", 64),
    (b"ic07", 128), (b"ic13", 256),
    (b"ic08", 256), (b"ic14", 512),
    (b"ic09", 512), (b"ic10", 1024),
)
ICO_SIZES = (16, 24, 32, 48, 64, 128, 256)
SVG = "{http://www.w3.org/2000/svg}"
# Icon Composer draws its layers on a 1024-point canvas that the system masks.
CANVAS = 1024
# The mark's scale in the web client's maskable icon. A mask may cut anything
# outside a circle whose radius is 40% of the icon's width
# (https://www.w3.org/TR/appmanifest/#icon-masks), so the wing tips stay inside.
MASKABLE_SCALE = 0.92
MASKABLE_SIZE = 512
SIZES = sorted(set(ICO_SIZES) | {size for _, size in ICNS_SLOTS})


def render_png(source, size, color_types=(RGBA,)):
    png = subprocess.run(
        ["rsvg-convert", "--format=png", "-w", str(size), "-h", str(size), str(source)],
        stdout=subprocess.PIPE,
        timeout=30,
        check=True,
    ).stdout
    # PNG IHDR: width, height, 8 bits per channel, color type.
    headers = tuple(
        PNG_SIGNATURE + struct.pack(">I4sIIBB", 13, b"IHDR", size, size, 8, color_type)
        for color_type in color_types
    )
    if not png.startswith(headers):
        names = " or ".join("RGBA" if color_type == RGBA else "RGB" for color_type in color_types)
        raise ValueError(f"{source.name}: expected a {size} × {size} {names} PNG")
    return png


def encode_icns(images):
    chunks = []
    for kind, size in ICNS_SLOTS:
        png = images[size]
        chunks.append(struct.pack(">4sI", kind, 8 + len(png)) + png)
    payload = b"".join(chunks)
    return struct.pack(">4sI", b"icns", 8 + len(payload)) + payload


def encode_ico(images):
    directory = [struct.pack("<HHH", 0, 1, len(ICO_SIZES))]
    offset = 6 + 16 * len(ICO_SIZES)
    for size in ICO_SIZES:
        png = images[size]
        # The directory uses one byte for each dimension. Zero encodes 256.
        dimension = size % 256
        directory.append(
            struct.pack("<BBBBHHII", dimension, dimension, 0, 0, 1, 32, len(png), offset)
        )
        offset += len(png)
    return b"".join(directory + [images[size] for size in ICO_SIZES])


def read_mark(theme):
    """Return the background, the mark's color and its paths from one source SVG."""
    source = SOURCES / f"tern-{theme}.svg"
    root = ElementTree.parse(source).getroot()
    rect = root.find(f"{SVG}rect")
    group = root.find(f"{SVG}g")
    if rect is None or group is None:
        raise ValueError(f"{source.name}: expected a background rect and a group of paths")
    paths = tuple(path.get("d") for path in group.findall(f"{SVG}path"))
    if not paths or None in paths:
        raise ValueError(f"{source.name}: expected the mark's paths in its group")
    frame = tuple(float(rect.get(name)) for name in ("x", "y", "width", "height"))
    return frame, rect.get("fill"), group.get("fill"), paths


def icon_color(hex_color):
    """Write #rrggbb as Icon Composer's sRGB color string."""
    if len(hex_color) != 7 or not hex_color.startswith("#"):
        raise ValueError(f"expected a #rrggbb color, got {hex_color}")
    red, green, blue = (int(hex_color[i:i + 2], 16) / 255 for i in (1, 3, 5))
    return f"srgb:{red:.5f},{green:.5f},{blue:.5f},1.00000"


def appearances(light, dark, tinted=None):
    """Use the light color by default, the dark one in Dark Mode and, if given,
    the tinted one in the tinted and clear styles."""
    colors = [
        {"value": {"solid": icon_color(light)}},
        {"appearance": "dark", "value": {"solid": icon_color(dark)}},
    ]
    if tinted:
        colors.append({"appearance": "tinted", "value": {"solid": icon_color(tinted)}})
    return colors


def write_icon_composer(output):
    """Write tern.icon: one flat mark over a background, colored per appearance.

    The system draws its own rounded square, so the mark is scaled to keep its
    size relative to the source SVG's background. The system derives the
    tinted and clear styles from the same layer by its lightness, so the mark
    is light there, as in Dark Mode, or the dark mark would almost vanish.
    """
    light_frame, light_background, light_mark, paths = read_mark("light")
    dark_frame, dark_background, dark_mark, dark_paths = read_mark("dark")
    if (light_frame, paths) != (dark_frame, dark_paths):
        raise ValueError("tern-light.svg and tern-dark.svg must draw the same mark")
    x, y, width, height = light_frame
    # Icon Composer scales a layer about the canvas center.
    if width != height or (x + width / 2, y + height / 2) != (CANVAS / 2, CANVAS / 2):
        raise ValueError("the source background must be a square centered on the canvas")
    scale = CANVAS / width

    document = output / "tern.icon"
    (document / "Assets").mkdir(parents=True, exist_ok=True)
    mark = "\n".join(f'    <path d="{path}"/>' for path in paths)
    (document / "Assets/tern.svg").write_text(
        f'<svg xmlns="http://www.w3.org/2000/svg" width="{CANVAS}" height="{CANVAS}" '
        f'viewBox="0 0 {CANVAS} {CANVAS}">\n  <g fill="#000000">\n{mark}\n  </g>\n</svg>\n'
    )
    icon = {
        "fill-specializations": appearances(light_background, dark_background),
        "groups": [
            {
                "layers": [
                    {
                        "fill-specializations": appearances(light_mark, dark_mark, dark_mark),
                        "glass": False,
                        "image-name": "tern.svg",
                        "name": "tern",
                        "position": {"scale": round(scale, 5), "translation-in-points": [0, 0]},
                    }
                ],
                "shadow": {"kind": "none", "opacity": 0},
                "translucency": {"enabled": False, "value": 0},
            }
        ],
        "supported-platforms": {"squares": ["macOS"]},
    }
    (document / "icon.json").write_text(json.dumps(icon, indent=2) + "\n")


def write_maskable(output):
    """Write the web client's maskable icon: the dark artwork to every edge.

    The system or browser cuts the shape out. Safari frames an icon that has
    transparent corners in white, which macOS turns black together with the
    white mark when Dock icons are dark. The dark background keeps the mark
    white there, while a light one would turn black under its dark mark.
    """
    _, background, mark, paths = read_mark("dark")
    center = CANVAS / 2
    drawn = "\n".join(f'    <path d="{path}"/>' for path in paths)
    output.mkdir(parents=True, exist_ok=True)
    source = output / "tern-maskable.svg"
    source.write_text(
        f'<svg xmlns="http://www.w3.org/2000/svg" width="{CANVAS}" height="{CANVAS}" '
        f'viewBox="0 0 {CANVAS} {CANVAS}">\n'
        f'  <rect width="{CANVAS}" height="{CANVAS}" fill="{background}"/>\n'
        f'  <g fill="{mark}" transform="translate({center:g} {center:g}) '
        f'scale({MASKABLE_SCALE}) translate({-center:g} {-center:g})">\n'
        f"{drawn}\n  </g>\n</svg>\n"
    )
    # rsvg-convert leaves the alpha channel out of an opaque image.
    png = render_png(source, MASKABLE_SIZE, (RGB, RGBA))
    (output / f"tern-maskable-{MASKABLE_SIZE}.png").write_bytes(png)


def generate(output):
    variants = {
        theme: {size: render_png(SOURCES / f"tern-{theme}.svg", size) for size in SIZES}
        for theme in ("light", "dark")
    }
    for theme, images in variants.items():
        destination = output / theme
        destination.mkdir(parents=True, exist_ok=True)
        for size, png in images.items():
            (destination / f"{size}.png").write_bytes(png)

    # macOS falls back to the light artwork. Windows shows one icon wherever
    # it appears, so it uses the dark one, a white tern on a dark background.
    (output / "tern.icns").write_bytes(encode_icns(variants["light"]))
    (output / "tern.ico").write_bytes(encode_ico(variants["dark"]))
    write_icon_composer(output)
    write_maskable(output / "web")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path, help="directory for the PNGs, ICNS, ICO, tern.icon and web icon")
    parser.add_argument(
        "--icon-composer",
        action="store_true",
        help="write only tern.icon, which needs no rsvg-convert",
    )
    args = parser.parse_args()
    try:
        if args.icon_composer:
            write_icon_composer(args.output)
        else:
            generate(args.output)
    except FileNotFoundError as error:
        if error.filename == "rsvg-convert":
            parser.exit(1, "Install librsvg's rsvg-convert and put it on PATH.\n")
        parser.exit(1, f"{error}\n")
    except (OSError, ValueError, ElementTree.ParseError, subprocess.SubprocessError) as error:
        parser.exit(1, f"{error}\n")


if __name__ == "__main__":
    main()
