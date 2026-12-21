#!/usr/bin/env python3
"""Prints the nextest filter that the Windows CI jobs run with
(scripts/ci-rust.sh): every test but the ones scripts/windows-test-skips.txt
lists as not passing on Windows yet.

usage: cargo nextest run --workspace -E "$(python scripts/windows-test-filter.py)"
"""

import sys
from pathlib import Path

SKIPS = Path(__file__).with_name("windows-test-skips.txt")


def entries(text):
    """The list's filtersets, without its comments and blank lines."""
    lines = (line.strip() for line in text.splitlines())
    return [line for line in lines if line and not line.startswith("#")]


def expression(skips):
    """`all()` when nothing is left out, else every test but the listed ones."""
    if not skips:
        return "all()"
    return "not (" + " | ".join(f"({skip})" for skip in skips) + ")"


def main():
    try:
        text = SKIPS.read_text(encoding="utf-8")
    except OSError as error:
        sys.exit(f"Could not read {SKIPS}: {error}")
    print(expression(entries(text)))


if __name__ == "__main__":
    main()
