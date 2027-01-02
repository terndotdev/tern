#!/usr/bin/env python3
"""Build the unsigned Inno Setup installer from scripts/bundle-windows.sh output."""

import argparse
import contextlib
import os
import shutil
import stat
import struct
import subprocess
import sys
import tempfile
import tomllib
from pathlib import Path

ASSET = "tern-windows-x86_64.exe"
ROOT = Path(__file__).resolve().parent.parent
LICENSES = ("LICENSE.txt", "T3-CODE.txt", "LUCIDE.txt", "OCTICONS.txt", "AWS-LC.txt", "PIERRE.txt",
            "WEB-CLIENT.txt", "TAILNET.txt")
# The programs, each with its PE subsystem: 2 opens windows, 3 is a console program.
PROGRAMS = {"tern.exe": 2, "tern-server.exe": 3, "tern-tailnet.exe": 3}
# The files of the web client whose names stay the same in every build.
WEB_FILES = ("index.html", ".vite/manifest.json", "sw.js", "manifest.webmanifest",
             "tern-192.png", "tern-512.png", "tern-maskable-512.png",
             "THIRD-PARTY-LICENSES.txt")
BUNDLE_FOLDERS = ("bridge", "licenses", "web")


def inspect_program(path):
    """Read Machine, OptionalHeader.Magic and OptionalHeader.Subsystem from a PE."""
    with path.open("rb") as stream:
        header = stream.read(64)
        if len(header) == 64 and header.startswith(b"MZ"):
            stream.seek(struct.unpack_from("<I", header, 60)[0])
            pe = stream.read(94)
            if len(pe) == 94 and pe.startswith(b"PE\0\0"):
                machine = struct.unpack_from("<H", pe, 4)[0]
                optional_size = struct.unpack_from("<H", pe, 20)[0]
                magic = struct.unpack_from("<H", pe, 24)[0]
                subsystem = struct.unpack_from("<H", pe, 92)[0]
                if optional_size >= 70:
                    return machine, magic, subsystem
    raise ValueError(f"{path.name} has no PE header with a subsystem")


def validate_tree(path):
    """Only accept regular files and directories, with no links or junctions."""
    info = path.lstat()
    attributes = getattr(info, "st_file_attributes", 0)
    if attributes & stat.FILE_ATTRIBUTE_REPARSE_POINT:
        raise ValueError(f"{path} is a reparse point")
    if stat.S_ISDIR(info.st_mode):
        for child in path.iterdir():
            validate_tree(child)
    elif not stat.S_ISREG(info.st_mode):
        raise ValueError(f"{path} is not a regular file or directory")


def validate_bundle(bundle):
    validate_tree(bundle)
    required = (
        *PROGRAMS,
        "bridge/bin.mjs",
        "bridge/package.json",
        "bridge/dist/bin.js",
        "bridge/LICENSE",
        "bridge/NOTICE",
        *(f"licenses/{name}" for name in LICENSES),
        *(f"web/dist/{name}" for name in WEB_FILES),
    )
    for name in required:
        if not (bundle / name).is_file():
            raise ValueError(f"missing bundle file: {name}")

    for name, subsystem in PROGRAMS.items():
        if inspect_program(bundle / name) != (0x8664, 0x20B, subsystem):
            expected = "GUI" if subsystem == 2 else "console"
            raise ValueError(f"{name} must be an x86_64 Windows {expected} executable")


def package(compiler, bundle, output, *, test_baseline=False):
    if os.path.lexists(output):
        raise FileExistsError(f"output folder already exists: {output}")
    validate_bundle(bundle)
    with (ROOT / "Cargo.toml").open("rb") as cargo:
        version = tomllib.load(cargo)["workspace"]["package"]["version"]
    with tempfile.TemporaryDirectory(prefix=".tern-setup-", dir=output.parent) as temporary:
        staging = Path(temporary)
        # Freeze the inputs and keep the compiler output outside the input bundle.
        payload = staging / "bundle"
        payload.mkdir()
        for name in PROGRAMS:
            shutil.copyfile(bundle / name, payload / name)
        for name in BUNDLE_FOLDERS:
            shutil.copytree(bundle / name, payload / name)
        env = {
            **os.environ,
            "TERN_INSTALLER_BUNDLE": str(payload),
            "TERN_INSTALLER_VERSION": "0.0.0" if test_baseline else version,
        }
        subprocess.run(
            [str(compiler), f"/O{staging}", str(ROOT / "scripts" / "windows-installer.iss")],
            check=True,
            timeout=600,
            env=env,
        )
        artifact = staging / ASSET
        if inspect_program(artifact) != (0x8664, 0x20B, 2):
            raise ValueError("the compiler did not produce an x86_64 GUI installer")
        output.mkdir()
        try:
            artifact.rename(output / ASSET)
        except OSError:
            with contextlib.suppress(OSError):
                output.rmdir()
            raise
    return output / ASSET


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("bundle", type=Path, help="folder made by bundle-windows.sh")
    parser.add_argument("output", type=Path, help="new folder for the installer")
    parser.add_argument("--iscc", type=Path, required=True, help="path to Inno Setup's ISCC.exe")
    parser.add_argument("--test-baseline", action="store_true",
                        help="label the installer 0.0.0 for an upgrade test with the same binaries")
    args = parser.parse_args()
    try:
        print(package(args.iscc.resolve(strict=True), args.bundle.absolute(), args.output.absolute(),
                      test_baseline=args.test_baseline))
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        sys.exit(f"package-windows: {error}")


if __name__ == "__main__":
    main()
