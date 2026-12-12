#!/usr/bin/env python3
"""Render tern's source SVGs using Python 3 and librsvg's rsvg-convert."""

import argparse
from pathlib import Path
import struct
import subprocess


SOURCES = Path(__file__).resolve().parents[1] / "assets/icons"
PNG_SIGNATURE = b"\x89PNG\r\n\x1a\n"

# The @2x types have the same pixels as the corresponding larger 1x sizes.
ICNS_SLOTS = (
    (b"icp4", 16), (b"ic11", 32),
    (b"icp5", 32), (b"ic12", 64),
    (b"ic07", 128), (b"ic13", 256),
    (b"ic08", 256), (b"ic14", 512),
    (b"ic09", 512), (b"ic10", 1024),
)
ICO_SIZES = (16, 24, 32, 48, 64, 128, 256)
SIZES = sorted(set(ICO_SIZES) | {size for _, size in ICNS_SLOTS})


def render_png(source, size):
    png = subprocess.run(
        ["rsvg-convert", "--format=png", "-w", str(size), "-h", str(size), str(source)],
        stdout=subprocess.PIPE,
        timeout=30,
        check=True,
    ).stdout
    # PNG IHDR: width, height, 8 bits per channel, RGBA color type.
    header = PNG_SIGNATURE + struct.pack(">I4sIIBB", 13, b"IHDR", size, size, 8, 6)
    if not png.startswith(header):
        raise ValueError(f"{source.name}: expected a {size} × {size} RGBA PNG")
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

    (output / "tern.icns").write_bytes(encode_icns(variants["light"]))
    (output / "tern.ico").write_bytes(encode_ico(variants["light"]))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path, help="directory for the PNGs, ICNS and ICO")
    args = parser.parse_args()
    try:
        generate(args.output)
    except FileNotFoundError as error:
        if error.filename == "rsvg-convert":
            parser.exit(1, "Install librsvg's rsvg-convert and put it on PATH.\n")
        parser.exit(1, f"{error}\n")
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        parser.exit(1, f"{error}\n")


if __name__ == "__main__":
    main()
