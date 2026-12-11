#!/usr/bin/env python3
"""Fails when a dependency between workspace crates breaks the layer rules.

Every crate tags itself in its Cargo.toml:

    [package.metadata.tern]
    layer = "feature"   # app, feature, core, foundation or server
    feature = "devices" # feature crates only
    part = "view"       # logic, view or interface; feature crates only
    tier = "feature"    # app, feature or core; server crates only

Edges that break a rule today are listed in scripts/layers-allowed.txt, one
`from -> to` per line. The list only shrinks: a listed edge that no longer
breaks a rule fails the check too. See docs/crates.md.
"""

import json
import os
import subprocess
import sys

import cargo_path

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
ALLOWED = os.path.join(ROOT, "scripts", "layers-allowed.txt")

RANK = {"foundation": 0, "core": 1, "feature": 2, "app": 3}
LAYERS = set(RANK) | {"server"}
PARTS = {"logic", "view", "interface"}
# The server's own tiers, which point down as the layers do.
TIER = {"core": 0, "feature": 1, "app": 2}
UI = "tern-ui"
PROTOCOL = "tern-protocol"


def metadata():
    cargo_path.ensure()
    out = subprocess.run(
        [os.environ.get("CARGO", "cargo"), "metadata", "--format-version", "1", "--no-deps"],
        cwd=ROOT,
        check=True,
        stdout=subprocess.PIPE,
    ).stdout
    return json.loads(out)


def read_tags(packages):
    """Returns each crate's tag, and the problems with the tags themselves."""
    tags, problems = {}, []
    for package in packages:
        name = package["name"]
        tag = ((package.get("metadata") or {}).get("tern")) or {}
        layer = tag.get("layer")
        if layer is None:
            tags[name] = None
            continue
        if layer not in LAYERS:
            problems.append(f"{name}: unknown layer {layer!r}")
        if layer == "feature":
            if not tag.get("feature"):
                problems.append(f"{name}: a feature crate needs `feature`")
            if tag.get("part") not in PARTS:
                problems.append(f"{name}: a feature crate needs `part` (logic, view or interface)")
        elif "feature" in tag or "part" in tag:
            problems.append(f"{name}: only feature crates take `feature` and `part`")
        if layer == "server":
            if tag.get("tier") not in TIER:
                problems.append(f"{name}: a server crate needs `tier` (app, feature or core)")
        elif "tier" in tag:
            problems.append(f"{name}: only server crates take `tier`")
        tags[name] = tag
    apps = sorted(n for n, t in tags.items() if t and t.get("tier") == "app")
    if len(apps) > 1:
        problems.append(f"only one server crate is the app tier, not {', '.join(apps)}")
    return tags, problems


def broken_rule(source, target, tags, dev):
    """Returns why the edge `source -> target` breaks a rule, or None."""
    a, b = tags[source], tags[target]
    if a is None:
        return f"{source} has no [package.metadata.tern] tag"
    if b is None:
        return f"{target} has no [package.metadata.tern] tag"
    if a["layer"] == "server":
        if b["layer"] == "server":
            if TIER.get(b.get("tier"), 0) > TIER.get(a.get("tier"), 0):
                return f"points up the server from {a.get('tier')} to {b.get('tier')}"
            return None
        if target == PROTOCOL:
            return None
        return "the server uses only its own crates and tern-protocol"
    if b["layer"] == "server":
        return "nothing outside the server may use it"
    if RANK[b["layer"]] > RANK[a["layer"]]:
        return f"points up from {a['layer']} to {b['layer']}"
    if a["layer"] == "feature" and b["layer"] == "feature" and a["feature"] != b["feature"]:
        # A test may use another feature's logic crate for its fakes.
        if b["part"] == "view" or (b["part"] == "logic" and not dev):
            return f"feature {a['feature']} uses another feature's {b['part']} crate"
    if a.get("part") in ("logic", "interface") and b.get("part") == "view":
        article = "an" if a["part"] == "interface" else "a"
        return f"{article} {a['part']} crate uses a view crate"
    if a.get("part") == "logic" and target == UI:
        return "a logic crate uses tern-ui"
    return None


def edges(packages):
    """Yields (source, target, dev) for each dependency between workspace crates."""
    names = {package["name"] for package in packages}
    seen = set()
    for package in packages:
        for dep in package["dependencies"]:
            if dep["name"] not in names:
                continue
            edge = (package["name"], dep["name"], dep["kind"] == "dev")
            if edge not in seen:
                seen.add(edge)
                yield edge


def read_allowed():
    allowed = set()
    with open(ALLOWED, encoding="utf-8") as file:
        for number, line in enumerate(file, 1):
            line = line.split("#", 1)[0].strip()
            if not line:
                continue
            parts = [part.strip() for part in line.split("->")]
            if len(parts) != 2 or not all(parts):
                sys.exit(f"{ALLOWED}:{number}: expected `from -> to`")
            allowed.add(tuple(parts))
    return allowed


def main():
    packages = metadata()["packages"]
    tags, problems = read_tags(packages)
    for name, tag in sorted(tags.items()):
        if tag is None:
            problems.append(f"{name}: no [package.metadata.tern] tag")

    allowed = read_allowed()
    broken = {}
    for source, target, dev in edges(packages):
        why = broken_rule(source, target, tags, dev)
        if why is not None:
            broken.setdefault((source, target), why)

    for (source, target), why in sorted(broken.items()):
        if (source, target) not in allowed:
            problems.append(f"{source} -> {target}: {why}")
    for source, target in sorted(allowed - set(broken)):
        problems.append(
            f"{source} -> {target} is listed in scripts/layers-allowed.txt "
            "but no longer breaks a rule; delete the line"
        )

    if problems:
        print("Crate layers (docs/crates.md):", file=sys.stderr)
        for problem in problems:
            print(f"  {problem}", file=sys.stderr)
        return 1
    print(f"Crate layers: {len(packages)} crates, {len(allowed)} allowed edges left.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
