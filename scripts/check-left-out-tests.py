#!/usr/bin/env python3
"""Fails when macOS, Linux or Windows leaves a test out and nothing says why
(docs/rust.md, "Tests a system leaves out").

A `cfg` that keeps a test, or a module of tests, from one of the three needs a
line right above it that names exactly the systems it cannot hold on, in this
order:

    // Not on macOS, Linux: they run no `.cmd`.

It follows the modules of each crate from `src/lib.rs`, `src/main.rs`,
`src/bin/` and `tests/` as rustc does, and works out on which systems each `cfg`
can hold, with and without `test`:

- A `cfg` leaves a test out of a system when it cannot hold there in a test
  build and what it stands in can. So one in `mod linux;` that says Linux again
  leaves nothing out and needs no reason.
- A module of tests is one that only test builds compile and that holds a test.
  A module of the product for one system needs no reason, nor do its tests: the
  others do not have the code they test.
- What a `cfg` asks besides the system, such as a feature or the architecture,
  may hold or not. So alone it leaves nothing out, and next to a system only the
  system counts.
- `#[cfg_attr(windows, ignore)]` leaves a test out of Windows as a `cfg` does.
- A file in `tests/` with a `main` of its own has no `#[test]` to find, such as
  crates/preview-view/tests/mac_web_view.rs. Each of its modules counts as one of
  tests.

It does not find a test that returns early on one system, a part of a test that a
`cfg` leaves out, or a test that a macro writes.

Two more places can leave something out of a system:

- scripts/windows-test-skips.txt: each group of entries starts with a comment
  that says why.
- The installed app's scenario (docs/ci.md, "The installed app scenario"): its
  steps never ask which system they run on. scripts/test_release_workflow.py has
  each system run it.

usage: scripts/check-left-out-tests.py
       scripts/check-left-out-tests.py --count

With `--count` it checks nothing and prints, as GitHub Actions takes an output,
three cells of a table for each system (docs/ci.md, "Tests on each system"): how
many tests the code has for it, how many the change added or took away, and how
many it leaves out.
"""

import bisect
import functools
import io
import json
import os
import posixpath
import re
import subprocess
import sys
import tarfile
from dataclasses import dataclass, field

import base_commit
import crate_size
import macos_code

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
DOCS = 'docs/rust.md, "Tests a system leaves out"'
WINDOWS_SKIPS = "scripts/windows-test-skips.txt"
SCENARIO = ("scripts/installed-app/scenario.mjs", "scripts/installed-app/run.mjs")

# In the order a reason names them.
SYSTEMS = {"macos": "macOS", "linux": "Linux", "windows": "Windows"}
EVERY = frozenset(SYSTEMS)
TELLS_SYSTEMS_APART = ("target_os", "target_family", "target_vendor")

REASON = re.compile(r"\s*// Not on\b(?P<systems>[^:]*):?\s*(?P<why>.*?)\s*$")
WHY = "<why>"

ATTRIBUTE = re.compile(r"#\s*(!?)\s*(\[)")
TEST = re.compile(r"(?:::\s*)?(?:\w+\s*::\s*)*test\s*(?:\(|$)")
PATH = re.compile(r'path\s*=\s*"([^"]*)"')
VISIBILITY = r"(?:pub\s*(?:\([^)]*\)\s*)?)?"
MODULE = re.compile(rf"{VISIBILITY}(?:unsafe\s+)?mod\s+(?:r#)?(\w+)\s*([;{{])")
FUNCTION = re.compile(rf"{VISIBILITY}(?:(?:const|async|unsafe|extern)\s+)*fn\s+(?:r#)?(\w+)")
MAIN = re.compile(r"^(?:async\s+)?fn\s+main\b", re.MULTILINE)
BETWEEN_ITEMS = re.compile(r"[\s;,]*")

# What tells the shared steps of the scenario which system they run on, but for the name
# that `${system.name}` puts in a message, and what runs only where a system has it.
ASKS_SYSTEM = re.compile(
    r"\bprocess\s*\.\s*(?:platform|arch)\b|\bos\s*\.\s*(?:platform|type|release)\b"
    r"|\bsystem\s*\.\s*name\b|\bsystem\s*\.\s*\w+\s*\?\."
)
COMMENT_LINE = re.compile(r"^[ \t]*(?://|/?\*).*$", re.MULTILINE)
NAME_IN_MESSAGE = re.compile(r"\$\{(?:this\.)?system\.name\}")


# --- What a file declares ---------------------------------------------------


@dataclass
class Item:
    """A test or a module, with what decides where it is built."""

    name: str
    line: int
    # The line of its first attribute, or its own.
    first: int
    test: bool
    # The line and the condition of each attribute that can leave it out.
    conditions: list
    # For a module in a file of its own, what `#[path]` names, each with its condition.
    paths: list = field(default_factory=list)
    # What a module in braces holds, or None when that is in a file.
    body: list = None


@dataclass
class Source:
    lines: list
    # The `#![cfg(...)]` of the whole file, as an item's conditions.
    conditions: list
    items: list
    has_main: bool


def split(arguments):
    """The arguments between the commas that stand in no bracket or text."""
    code, parts, start, depth = crate_size.blank(arguments), [], 0, 0
    for index, mark in enumerate(code):
        depth += (mark in "([{") - (mark in ")]}")
        if mark == "," and depth == 0:
            parts.append(arguments[start:index].strip())
            start = index + 1
    return [part for part in [*parts, arguments[start:].strip()] if part]


def read_attribute(text, guard=None):
    """Yields what an attribute says about a test or a module, as `(kind, value, guard)`.

    `guard` is the condition of the `cfg_attr` it stands in, or None."""
    name, _, rest = text.strip().partition("(")
    arguments = rest.rstrip()[:-1]
    if name.strip() == "cfg":
        yield "cfg", arguments, guard
    elif name.strip() == "cfg_attr":
        condition, *attributes = split(arguments)
        for attribute in attributes:
            yield from read_attribute(attribute, f"all({guard}, {condition})" if guard else condition)
    elif TEST.match(text.strip()):
        yield "test", None, guard
    elif re.match(r"\s*ignore\b", text):
        yield "ignore", None, guard
    elif path := PATH.match(text.strip()):
        yield "path", path[1], guard


def conditions_of(says):
    """The line and the condition of each attribute in `says` that has one. What they stand on is
    built, and runs as a test, only where all of them hold."""
    conditions = []
    for line, kind, value, guard in says:
        if kind == "cfg":
            conditions.append((line, f"any(not({guard}), {value})" if guard else value))
        elif guard and kind == "test":
            conditions.append((line, guard))
        elif guard and kind == "ignore":
            conditions.append((line, f"not({guard})"))
    return conditions


def without_comments(text):
    """`text` with its comments as spaces, every line and offset kept."""
    return crate_size.TOKENS.sub(
        lambda token: crate_size.NOT_NEWLINE.sub(" ", token[0]) if token[0][0] == "/" else token[0],
        text,
    )


@functools.lru_cache(maxsize=None)
def parse(text):
    """Returns the `Source` a file's text declares."""
    code = crate_size.blank(text)
    starts = [match.end() for match in re.finditer(r"\n", text)]

    def line(at):
        return bisect.bisect_right(starts, at) + 1

    def items(at, end):
        """The tests and modules between two offsets, and the conditions of the `#![...]` there."""
        found, inner = [], []
        while True:
            at = BETWEEN_ITEMS.match(code, at, end).end()
            first, says = at, []
            while attribute := ATTRIBUTE.match(code, at, end):
                close = crate_size.closing(code, attribute.start(2))
                # Read from the source, as `code` has lost the texts.
                attributes = read_attribute(without_comments(text[attribute.end() : close]))
                read = [(line(at), *said) for said in attributes]
                at = BETWEEN_ITEMS.match(code, close + 1, end).end()
                if attribute[1]:
                    inner += conditions_of(read)
                    first = at
                else:
                    says += read
            if at >= end:
                return found, inner
            module, function = MODULE.match(code, at, end), FUNCTION.match(code, at, end)
            test = any(kind == "test" for _, kind, _, _ in says)
            if module or (function and test):
                name = (module or function)[1]
                item = Item(name, line(at), line(first), not module, conditions_of(says))
                if module and module[2] == "{":
                    close = crate_size.closing(code, module.start(2))
                    item.body, its_own = items(module.end(), close)
                    item.conditions += its_own
                elif module:
                    item.paths = [(guard, path) for _, kind, path, guard in says if kind == "path"]
                found.append(item)
            at = max(at, crate_size.item_end(code, at)) + 1

    found, conditions = items(0, len(code))
    return Source(text.split("\n"), conditions, found, MAIN.search(code) is not None)


# --- Where a condition holds ------------------------------------------------


@functools.lru_cache(maxsize=None)
def holds(condition, test):
    """The systems where the condition can hold in a build with or without `test`."""
    met = set()
    for system in SYSTEMS:
        facts = {name: macos_code.SYSTEMS[system][name] for name in TELLS_SYSTEMS_APART}
        facts.update(test=test, true=True, false=False)
        # As it stands in an attribute, whose bracket ends it.
        if True in macos_code.condition(f"{condition})", 0, facts)[0]:
            met.add(system)
    return frozenset(met)


# --- The tests of a crate ---------------------------------------------------


@dataclass
class Place:
    """Where a module stands: on which systems a test build and a build of the product hold it,
    and the systems its tests are left out of."""

    tests: frozenset
    product: frozenset
    left_out: frozenset = frozenset()


class Tests:
    """The tests of every crate in `files`, a text by its path from the repository's folder."""

    def __init__(self, files):
        self.files = files
        # By file and line: the systems each test is built for, and those it is left out of.
        self.found = {}
        self.left_out = {}
        self.read = set()
        # By file and line, so that a file two crates build is reported once.
        self.problems = {}
        for path in sorted(files):
            self.follow_crate(path)

    def follow_crate(self, path):
        """Follows the modules of `path` when Cargo builds it as a library, a program or a test."""
        kind = re.fullmatch(
            r"crates/[^/]+/(?:(src)/(?:lib|main|bin/[^/]+|bin/[^/]+/main)|(tests)/[^/]+(?:/main)?)\.rs",
            path,
        )
        if kind is None:
            return
        source = parse(self.files[path])
        place = Place(EVERY, frozenset() if kind[2] else EVERY)
        self.follow_file(path, place, posixpath.dirname(path), bool(kind[2] and source.has_main))

    def follow_file(self, path, place, folder, runner):
        """Follows the file of a module, whose own are in `folder`, and returns whether it holds a
        test. `runner` says that the tests run without `#[test]`."""
        self.read.add(path)
        source = parse(self.files[path])
        place, left = self.narrow(path, source.conditions, place)
        held = self.follow(path, source.items, place, folder, posixpath.dirname(path), runner)
        if held and not place.product:
            self.check_reasons(path, "this file of tests", left)
        return held

    def follow(self, path, items, place, folder, path_folder, runner):
        held = False
        for item in items:
            at, left = self.narrow(path, item.conditions, place, item.test)
            if item.test:
                key = (path, item.line)
                self.found[key] = self.found.get(key, frozenset()) | at.tests
                self.left_out[key] = self.left_out.get(key, frozenset()) | at.left_out
                holds_test = True
            elif item.body is not None:
                inside = posixpath.join(folder, item.name)
                holds_test = self.follow(path, item.body, at, inside, inside, runner)
            else:
                holds_test = self.follow_files(path, item, at, folder, path_folder, runner)
            if item.test or ((holds_test or runner) and not at.product):
                what = f"the test `{item.name}`" if item.test else f"the module of tests `{item.name}`"
                self.check_reasons(path, what, left, range(item.first - 1, item.line))
            held = held or holds_test
        return held

    def follow_files(self, path, item, place, folder, path_folder, runner):
        """Follows each file that `mod name;` stands for, one by system when `#[path]` says so."""
        held, rest = False, place
        for guard, name in item.paths:
            there = self.narrowed(path, item.line, guard, rest) if guard else rest
            file = posixpath.normpath(posixpath.join(path_folder, name))
            if file in self.files:
                held |= self.follow_file(file, there, posixpath.dirname(file), runner)
            elif there.tests or there.product:
                self.no_file(path, item)
            rest = Place(rest.tests - there.tests, rest.product - there.product, rest.left_out)
        if item.paths and not (rest.tests or rest.product):
            return held
        beside = posixpath.join(folder, f"{item.name}.rs")
        within = posixpath.join(folder, item.name, "mod.rs")
        for file in (beside, within):
            if file in self.files:
                inside = posixpath.join(folder, item.name)
                return self.follow_file(file, rest, inside, runner) or held
        if rest.tests or rest.product:
            self.no_file(path, item)
        return held

    def no_file(self, path, item):
        self.problems[path, item.line] = (
            f"found no file of `mod {item.name};`, so its tests were not looked at"
        )

    def narrowed(self, path, line, condition, place):
        """`place` where the condition at `line` can hold."""
        try:
            tests, product = holds(condition, True), holds(condition, False)
        except macos_code.Unreadable as error:
            self.problems[path, line] = f"cannot read this cfg, from `{error}`"
            return place
        return Place(place.tests & tests, place.product & product, place.left_out)

    def narrow(self, path, conditions, place, test=False):
        """The place of what `conditions` stand on, and the line of each condition that leaves it
        out of a system in `place`, with every system the condition does not hold on."""
        left, there = [], place
        for line, condition in conditions:
            before, there = there, self.narrowed(path, line, condition, there)
            if there.tests != before.tests:
                left.append((line, EVERY - holds(condition, True)))
        out = place.left_out
        if test or not there.product:
            out |= place.tests - there.tests
        return Place(there.tests, there.product, out), left

    def check_reasons(self, path, what, left, lines=()):
        """Checks the reason above each condition in `left`, and that no other of `lines`, those
        the attributes stand in, holds one."""
        text = parse(self.files[path]).lines
        used = set()
        for line, systems in left:
            used.add(line - 1)
            above = REASON.match(text[line - 2]) if line > 1 else None
            names = ", ".join(name for system, name in SYSTEMS.items() if system in systems)
            why = above["why"] if above and above["why"] != WHY else ""
            if above and above["systems"].strip() == names and why:
                continue
            if above is None:
                wrong = f"{what} is left out of {names}, and the line above its cfg does not say why"
            elif not why:
                wrong = f"{what} is left out of {names}, and the line above its cfg gives no reason"
            else:
                said = above["systems"].strip() or "no system"
                wrong = f"{what} is left out of {names}, but the line above its cfg names {said}"
            self.problems[path, line] = (
                f"{wrong}. The line has to be:\n      // Not on {names}: {why or WHY}"
            )
        for line in lines:
            if line > 0 and line not in used and REASON.match(text[line - 1]):
                self.problems[path, line] = (
                    f"{what} has a reason here, but no cfg right below it leaves the test out of a "
                    "system that what it stands in has. Delete the line, or put it right above "
                    "the cfg"
                )

    def counts(self):
        """For each system, how many tests the code has for it and how many it leaves out."""
        return {
            system: (
                sum(system in systems for systems in self.found.values()),
                sum(system in systems for systems in self.left_out.values()),
            )
            for system in SYSTEMS
        }


# --- The files --------------------------------------------------------------


def is_source(path):
    return path.endswith(".rs") and path.split("/")[2] in ("src", "tests")


def working_tree(root=ROOT):
    """The Rust files of every crate's src/ and tests/, each text by its path."""
    files = {}
    crates = os.path.join(root, "crates")
    for crate in sorted(os.listdir(crates)):
        for part in ("src", "tests"):
            for folder, _, names in os.walk(os.path.join(crates, crate, part)):
                for name in names:
                    if name.endswith(".rs"):
                        path = os.path.join(folder, name)
                        with open(path, encoding="utf-8") as file:
                            files[os.path.relpath(path, root).replace(os.sep, "/")] = file.read()
    return files


def committed(commit):
    """The same files as `commit` has them."""
    packed = subprocess.run(
        ["git", "archive", "--format=tar", commit, "crates"],
        cwd=ROOT,
        check=True,
        stdout=subprocess.PIPE,
    ).stdout
    with tarfile.open(fileobj=io.BytesIO(packed)) as archive:
        return {
            member.name: archive.extractfile(member).read().decode("utf-8").replace("\r\n", "\n")
            for member in archive
            if member.isfile() and member.name.count("/") > 1 and is_source(member.name)
        }


# --- What else leaves something out of a system -----------------------------


def check_windows_skips(text):
    """Returns the lines of scripts/windows-test-skips.txt that leave tests out without a reason.

    Blank lines part its groups, and the first one says what the file is."""
    problems = {}
    reason, header = False, True
    for number, line in enumerate(text.splitlines(), 1):
        line = line.strip()
        if not line:
            reason, header = False, False
        elif line.startswith("#"):
            reason = not header
        elif not reason:
            problems[WINDOWS_SKIPS, number] = (
                "Windows leaves this out, and its group does not start with a reason. Right above "
                f"the group, after a blank line, write:\n      # {WHY} (#<issue>)"
            )
    return problems


def check_scenario(path, text):
    """Returns the lines of the scenario's shared code that are not the same on every system."""
    code = COMMENT_LINE.sub("", NAME_IN_MESSAGE.sub("", text))
    return {
        (path, code.count("\n", 0, match.start()) + 1): (
            f"`{match[0]}` lets a step differ by system, and every step runs on macOS, Linux and "
            "Windows alike. Put what a system does its own way into macos.mjs, linux.mjs and "
            "windows.mjs, under one name in all three"
        )
        for match in ASKS_SYSTEM.finditer(code)
    }


def read(path):
    with open(os.path.join(ROOT, path), encoding="utf-8") as file:
        return file.read()


def count(tests):
    """What `--count` prints. The change is empty when there is nothing to compare with."""
    base = base_commit.find(ROOT, "the change took no tests away")
    before = Tests(committed(base)).counts() if base else None
    cells = {}
    for system, (has, out) in tests.counts().items():
        change = has - before[system][0] if before else None
        said = "" if change is None else f"{change:+,}" if change >= 0 else f"**{change:,}** ⚠️"
        cells[SYSTEMS[system]] = f"{has:,} | {said} | {out:,}"
    return f"tests={json.dumps(cells)}"


def main():
    if sys.argv[1:] not in ([], ["--count"]):
        sys.exit("usage: " + __doc__.split("usage: ", 1)[1].split("\n\n", 1)[0])
    tests = Tests(working_tree())
    if sys.argv[1:]:
        print(count(tests))
        return 0
    problems = {**tests.problems, **check_windows_skips(read(WINDOWS_SKIPS))}
    for path in SCENARIO:
        problems.update(check_scenario(path, read(path)))
    if problems:
        print(f"Tests a system leaves out ({DOCS}):", file=sys.stderr)
        for (path, line), problem in sorted(problems.items()):
            print(f"  {path}:{line}: {problem}", file=sys.stderr)
        return 1
    print(
        "Tests a system leaves out: each has its reason. "
        + ", ".join(
            f"{SYSTEMS[system]} has {has:,} and leaves out {out:,}"
            for system, (has, out) in tests.counts().items()
        )
        + "."
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
