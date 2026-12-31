"""The workspace's crates and which of them use which, from `cargo metadata`.

scripts/verify and scripts/ci-changes.py both read the graph here, so a change
affects the same crates before a push as in CI (docs/ci.md, "When jobs run").
"""

import json
import os
import subprocess


class Unreadable(Exception):
    """cargo could not read the workspace."""


def metadata(root, cargo):
    """`cargo metadata` of the workspace at `root`, without its dependencies, by
    the `cargo` program given."""
    try:
        result = subprocess.run(
            [cargo, "metadata", "--no-deps", "--format-version", "1", "--locked"],
            cwd=root,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            # What cargo writes on every system, whatever the system's own encoding is.
            encoding="utf-8",
        )
    except OSError as error:
        raise Unreadable(f"Could not run {cargo}: {error}") from None
    if result.returncode != 0:
        raise Unreadable(f"cargo metadata could not read the workspace:\n{result.stderr.strip()}")
    return json.loads(result.stdout)


def read_crates(metadata, paths=os.path):
    """Each crate's folder in the repository, whether it has a library, the
    crates its library builds with (normal and build dependencies) and the
    ones only its tests and examples add (dev-dependencies).

    `paths` reads cargo's paths, which are the system's own. The folders have
    `/` on every system, as Git's paths do, or no file would have an `owner`.
    """
    root = metadata["workspace_root"]
    names = {package["name"] for package in metadata["packages"]}

    def folder(manifest):
        return paths.relpath(paths.dirname(manifest), root).replace(paths.sep, "/")

    def used(package, kinds):
        return sorted(
            {
                dependency["name"]
                for dependency in package["dependencies"]
                if dependency["kind"] in kinds
                and dependency.get("path")
                and dependency["name"] in names
            }
        )

    return {
        package["name"]: {
            "folder": folder(package["manifest_path"]),
            "lib": any(
                kind in ("lib", "rlib", "proc-macro")
                for target in package["targets"]
                for kind in target["kind"]
            ),
            "uses": used(package, (None, "build")),
            "tests_use": used(package, ("dev",)),
        }
        for package in metadata["packages"]
    }


def owner(path, crates):
    """The crate whose folder holds `path`, one of Git's, the deepest one when folders nest."""
    holders = [name for name, crate in crates.items() if path.startswith(crate["folder"] + "/")]
    return max(holders, key=lambda name: len(crates[name]["folder"]), default=None)


def users_of(changed, crates):
    """The crates that use one of `changed`, directly or through another, without `changed`.

    A crate can meet a type it never names, through one it uses, so the direct
    users alone would miss breaks.
    """
    found = set(changed)
    while True:
        more = {name for name, crate in crates.items() if found & set(crate["uses"])} - found
        if not more:
            return sorted(found - set(changed))
        found |= more


def affected(changed, crates):
    """`changed`, every crate that builds with one of them, and every crate
    whose tests do.

    A dev-dependency reaches only the tests of the crate that names it, never
    the crates that use that one, so it is followed for one step at the end.
    """
    built = set(changed) | set(users_of(changed, crates))
    tested = {name for name, crate in crates.items() if built & set(crate["tests_use"])}
    return sorted(built | tested)
