#!/usr/bin/env python3
"""Writes the licenses of everything compiled into the Go helper that joins a
tailnet (tailnet/): Go itself and each module that gives the program code, with
its version and the full texts of its license and notices. The licenses ask for
them wherever the program goes, so every package of tern holds the file.

It asks Go what the program is built from, for the system GOOS and GOARCH name,
so a new module is in the file by itself. One without a license fails the build.
scripts/bundle-tailnet.sh runs it with Go set up and the build tags in TAGS.

usage: TAGS=<build tags> scripts/go-licenses.py <file>
"""

import json
import os
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
LICENSE = re.compile(r"(un)?licen[cs]e|copying", re.IGNORECASE)
# What goes along with a license: credits it asks to pass on, and grants beside it.
TEXT = re.compile(r"((un)?licen[cs]e|copying|notice|patents)([-._].*)?", re.IGNORECASE)


class Missing(Exception):
    """A module cannot ship, with the reason."""


def packages(listed):
    """The packages of `go list -json`, which writes one object after the other."""
    decoder, at = json.JSONDecoder(), 0
    while at < len(listed):
        package, at = decoder.raw_decode(listed, at)
        yield package
        while at < len(listed) and listed[at].isspace():
            at += 1


def texts(folder):
    """The license files right in `folder`."""
    return sorted(
        path for path in folder.iterdir()
        if path.is_file() and path.suffix != ".go" and TEXT.fullmatch(path.name)
    )


def modules(listed):
    """Each module that gives the program code, as (name, version, folder), with its license files:
    those of the module and of each folder on the way to a package it takes, since a part that
    came from elsewhere keeps its own."""
    found = {}
    for package in packages(listed):
        module = package.get("Module")
        if module is None or module.get("Main"):
            continue  # Go's own, which has one license, or the helper itself.
        source = module.get("Replace", module)
        root = Path(source["Dir"])
        key = (module["Path"], source.get("Version", module.get("Version", "")), root)
        files = found.setdefault(key, set())
        folder = Path(package["Dir"])
        while True:
            files.update(texts(folder))
            if folder == root:
                break
            folder = folder.parent
    return found


def read(path):
    try:
        text = path.read_text(encoding="utf-8-sig")
    except UnicodeDecodeError:
        text = path.read_text(encoding="cp1252")
    return text.strip("\n")


def document(go_version, go_license, found):
    """The whole file."""
    parts = [(f"Go {go_version}", [("LICENSE", go_license)])]
    for (name, version, root), files in sorted(found.items()):
        if not any(path.parent == root and LICENSE.match(path.name) for path in files):
            raise Missing(f"{name} {version} has no license file. tern may not ship it.")
        ordered = sorted(files, key=lambda path: path.relative_to(root).as_posix())
        parts.append((f"{name} {version}", [(path.relative_to(root).as_posix(), path) for path in ordered]))
    lines = ["tern-tailnet, which joins a tailnet, is built from these. Each is under the license it names.", ""]
    for name, files in parts:
        lines += ["=" * 80, name, "=" * 80, ""]
        for file, path in files:
            lines += [f"{file}:", "", read(path), ""]
    return "\n".join(lines)


def go(*arguments):
    result = subprocess.run(
        ["go", *arguments], cwd=ROOT / "tailnet", stdout=subprocess.PIPE, check=True, timeout=300
    )
    return result.stdout.decode("utf-8")


def main():
    tags = os.environ.get("TAGS")
    if len(sys.argv) != 2 or not tags:
        sys.exit("usage: TAGS=<build tags> scripts/go-licenses.py <file>")
    listed = go("list", "-deps", "-tags", tags, "-json=Dir,Module", ".")
    version, goroot = go("env", "GOVERSION", "GOROOT").split("\n")[:2]
    try:
        text = document(version.removeprefix("go"), Path(goroot.strip()) / "LICENSE", modules(listed))
    except Missing as problem:
        sys.exit(f"go-licenses: {problem}")
    Path(sys.argv[1]).write_text(text, encoding="utf-8", newline="\n")


if __name__ == "__main__":
    main()
