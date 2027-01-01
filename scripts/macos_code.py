"""Which files hold code that only macOS builds.

scripts/ci-changes.py asks, so that a pull request runs the macOS job when it
changes such code and leaves the rest to the merge queue, which runs that job
for every change to a crate (docs/ci.md, "macOS on a pull request").

Code is macOS's alone when its `cfg` can hold in the macOS job and never in the
Linux and Windows ones, which compile everything else. Each `cfg` is judged by
itself, not with the ones around it. A `cfg!(...)` is an expression, so every
platform compiles both of its branches and it does not count.
"""

import posixpath
import re

# What each system's CI jobs answer to a `cfg` that tells systems apart. Any
# other one, such as `test` or a feature, may hold or not.
SYSTEMS = {
    "macos": {
        "target_os": "macos",
        "target_family": "unix",
        "target_vendor": "apple",
        "target_arch": "aarch64",
    },
    "linux": {
        "target_os": "linux",
        "target_family": "unix",
        "target_vendor": "unknown",
        "target_arch": "x86_64",
    },
    "windows": {
        "target_os": "windows",
        "target_family": "windows",
        "target_vendor": "pc",
        "target_arch": "x86_64",
    },
}

# Where a condition starts: `#[cfg(`, `#![cfg(`, `#[cfg_attr(`, and Cargo's
# `[target.'cfg(`.
ATTRIBUTE = re.compile(r"(#!?)\[\s*(cfg|cfg_attr)\s*\(|\btarget\.['\"]cfg\s*\(")
TOKEN = re.compile(r"\s*(?:(?P<name>\w+)|(?P<text>\"[^\"]*\"|'[^']*')|(?P<sign>[(),=]))")
# A Cargo table for one of Apple's targets by its name.
APPLE_TARGET = re.compile(r"\btarget\.['\"]?[\w.-]*-apple-")
# From the end of a `cfg` to the module it is on: the attributes and comments
# between the two, then the module's name.
MODULE = re.compile(
    r"\s*\)\s*\]((?:\s*(?:#\[[^\]]*\]|//[^\n]*))*)\s*(?:pub(?:\([^)]*\))?\s+)?mod\s+(\w+)\s*[;{]"
)
# The file `#[path = "..."]` gives a module, from the folder of the file that
# declares it, in place of the one its name does.
MODULE_PATH = re.compile(r"\bpath\s*=\s*\"([^\"]*)\"")


class Unreadable(Exception):
    """A condition that does not read as a `cfg`."""


def token(text, at):
    match = TOKEN.match(text, at)
    if match is None:
        raise Unreadable(text[at : at + 40])
    return match[match.lastgroup], match.end()


def condition(text, at, facts):
    """The values the condition at `at` can take where `facts` hold, such as
    `SYSTEMS["macos"]`, and where it ends. What they do not name may hold or
    not."""
    name, at = token(text, at)
    if not re.fullmatch(r"\w+", name):
        raise Unreadable(name)
    sign, after = token(text, at)
    if sign == "=":
        value, after = token(text, after)
        if value[0] not in "\"'":
            raise Unreadable(value)
        known = facts.get(name)
        return ({value[1:-1] == known} if known else {True, False}), after
    if sign != "(":
        if name in ("unix", "windows"):
            return {facts["target_family"] == name}, at
        return {facts[name]} if name in facts else {True, False}, at
    parts = []
    at = after
    sign, after = token(text, at)
    while sign != ")":
        values, at = condition(text, at, facts)
        parts.append(values)
        sign, after = token(text, at)
        if sign == ",":
            at = after
            sign, after = token(text, at)
        elif sign != ")":
            raise Unreadable(sign)
    if name == "not" and len(parts) == 1:
        return {not value for value in parts[0]}, after
    if name in ("all", "any"):
        # `all` is false once a part is, and `any` true once one is.
        settles = name == "any"
        values = set()
        if any(settles in part for part in parts):
            values.add(settles)
        if all((not settles) in part for part in parts):
            values.add(not settles)
        return values, after
    raise Unreadable(name)


def macos_conditions(text):
    """The conditions in `text` that only macOS meets: the match each starts
    with, and where it ends. One that does not read as a `cfg` counts, so it is
    checked there."""
    for match in ATTRIBUTE.finditer(text):
        try:
            met = {}
            for system, facts in SYSTEMS.items():
                met[system], end = condition(text, match.end(), facts)
        except Unreadable:
            yield match, match.end()
            continue
        if True in met["macos"] and met["linux"] == met["windows"] == {False}:
            yield match, end


def holds(text):
    """Whether a Rust file or a manifest holds code only macOS builds."""
    return any(True for _ in macos_conditions(text)) or bool(APPLE_TARGET.search(text))


def declares(text, name, file):
    """Whether `text`, a file whose modules are in files of their own, leaves
    the module `name`, or the one whose `#[path]` is `file`, to macOS: the
    module's own `cfg` says so, or the one of the whole file."""
    for match, end in macos_conditions(text):
        if match[2] != "cfg":
            continue
        if match[1] == "#!":
            return True
        module = MODULE.match(text, end)
        if module:
            path = MODULE_PATH.search(module[1])
            if path[1] == file if path else module[2] == name:
                return True
    return False


def in_module(path, read):
    """Whether `path` is the file of a module declared for macOS alone, or in
    the folder of one. `read` returns a file's text, or None without one."""
    folder, name = posixpath.split(posixpath.splitext(path)[0])
    # A crate's folder is `crates/<name>`, and its modules are deeper.
    while folder.count("/") >= 2:
        for parent in (f"{folder}.rs", f"{folder}/lib.rs", f"{folder}/main.rs"):
            file = posixpath.relpath(path, posixpath.dirname(parent))
            if declares(read(parent) or "", name, file):
                return True
        folder, name = posixpath.split(folder)
    return False


def touches(path, read):
    """Whether the crate's file at `path` is code only macOS builds, or holds
    some."""
    if path.endswith((".rs", ".toml")) and holds(read(path) or ""):
        return True
    return in_module(path, read)


def outside(path, text):
    """What `Cargo.toml` or `Cargo.lock` says besides the workspace's own
    crates, to compare two versions of the file by: the packages from outside
    the repository, and in `Cargo.toml` the settings they build with too."""
    if posixpath.basename(path) == "Cargo.lock":
        packages = text.split("[[package]]")[1:]
        return {package.strip() for package in packages if "\nsource = " in package}
    # The workspace's own crates are the ones with a path in it.
    ours = re.compile(r"\s*(#.*)?$|.*\bpath = \"crates/")
    return [line for line in text.splitlines() if not ours.match(line)]
