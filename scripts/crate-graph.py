#!/usr/bin/env python3
"""Draws the crate graph as an SVG, by layer, from `cargo metadata`.

    python3 scripts/crate-graph.py > docs/crates.svg

Each crate sits in its layer's band (the `[package.metadata.tern]` tag that
scripts/check-layers.py reads), a feature's crates in one column. The edges
every crate of a kind may have are left out, as the graph in
docs/crates.md leaves them out: any crate's to `tern-protocol` and
`tern-l10n`, a feature crate's to `tern-core`, a view crate's to `tern-ui`,
a server crate's to `tern-server-wire`, and the app's, which uses every
crate but the server, and tern-server's, which uses every server crate. The
server's crates sit in bands of their own under the foundation, by tier,
its features in rows by how many of them each stands on. A dashed edge is a
dev-dependency.
"""

import json
import os
import subprocess
import sys
from xml.sax.saxutils import escape

import cargo_path

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))

# Features in the order their columns are drawn, so that the edges through
# the interfaces stay short. A feature not listed goes after them.
FEATURE_ORDER = [
    "scheduled",
    "providers",
    "composer",
    "conversation",
    "git",
    "docker",
    "terminal",
    "devices",
    "preview",
    "servers",
    "notifications",
    "search",
    "sidebar",
]
CORE_ORDER = ["tern-backend", "tern-core", "tern-command-output"]
FOUNDATION_ORDER = ["tern-protocol", "tern-process-memory", "tern-l10n", "tern-ui"]
PART_ROW = {"view": 0, "interface": 1, "logic": 2}

COLUMN = 150
BOX_W, BOX_H = 132, 34
MARGIN = 24
LABEL_W = 110
ROW_GAP = 56
BAND_PAD = 22

COLORS = {
    "app": ("#efe7fb", "#7c5cc4"),
    "feature": ("#e6f1fb", "#3d7bbf"),
    "core": ("#e8f5ec", "#3f8f5a"),
    "foundation": ("#fbf1e2", "#b07a2a"),
    "server": ("#f1f1f1", "#7a7a7a"),
}
TEXT = "#1f2328"
EDGE = "#56606b"


def metadata():
    cargo_path.ensure()
    out = subprocess.run(
        [os.environ.get("CARGO", "cargo"), "metadata", "--format-version", "1", "--no-deps"],
        cwd=ROOT,
        check=True,
        stdout=subprocess.PIPE,
    ).stdout
    return json.loads(out)


def edges(packages, tags):
    """Returns the drawn edges as (source, target, dev)."""
    names = set(tags)
    normal, dev = set(), set()
    for package in packages:
        for dep in package["dependencies"]:
            if dep["name"] in names:
                (dev if dep["kind"] == "dev" else normal).add((package["name"], dep["name"]))
    drawn = []
    for source, target in sorted(normal | (dev - normal)):
        a, b = tags[source], tags[target]
        if a["layer"] == "app" or a.get("tier") == "app" or target in ("tern-protocol", "tern-l10n"):
            continue
        if a["layer"] == "feature" and target == "tern-core":
            continue
        if a.get("part") == "view" and target == "tern-ui":
            continue
        if a["layer"] == "server" and target == "tern-server-wire":
            continue
        drawn.append((source, target, (source, target) not in normal))
    return drawn


def layout(tags, packages):
    """Returns each crate's box (x, y), the bands, and the picture's size."""
    features = sorted(
        {tag["feature"] for tag in tags.values() if tag["layer"] == "feature"},
        key=lambda f: (FEATURE_ORDER.index(f) if f in FEATURE_ORDER else len(FEATURE_ORDER), f),
    )
    width = MARGIN * 2 + LABEL_W + COLUMN * len(features)
    left = MARGIN + LABEL_W
    boxes, bands = {}, []
    y = MARGIN

    def band(layer, title, rows):
        nonlocal y
        height = BAND_PAD * 2 + BOX_H * rows + ROW_GAP * (rows - 1)
        bands.append((layer, title, y, height))
        top = y + BAND_PAD
        y += height + ROW_GAP
        return top

    def centered(names, top, start, span):
        step = span / max(len(names), 1)
        for i, name in enumerate(names):
            boxes[name] = (start + step * i + (step - BOX_W) / 2, top)

    apps = sorted(n for n, t in tags.items() if t["layer"] == "app")
    centered(apps, band("app", "App", 1), left, width - left - MARGIN)

    top = band("feature", "Feature", 3)
    for column, feature in enumerate(features):
        for name, tag in tags.items():
            if tag["layer"] == "feature" and tag["feature"] == feature:
                x = left + COLUMN * column + (COLUMN - BOX_W) / 2
                boxes[name] = (x, top + PART_ROW[tag["part"]] * (BOX_H + ROW_GAP))

    def ordered(layer, order):
        names = [n for n, t in tags.items() if t["layer"] == layer]
        return sorted(names, key=lambda n: (order.index(n) if n in order else len(order), n))

    centered(ordered("core", CORE_ORDER), band("core", "Core", 1), left, width - left - MARGIN)

    centered(ordered("foundation", FOUNDATION_ORDER), band("foundation", "Foundation", 1), left, width - left - MARGIN)

    # The server stands apart, under the foundation it shares two crates of: a band per tier,
    # its features in rows by how many features each stands on, so that edges point down.
    def tier(name):
        return [n for n, t in tags.items() if t["layer"] == "server" and t.get("tier") == name]

    features = set(tier("feature"))
    uses = {n: set() for n in features}
    for package in packages:
        if package["name"] in features:
            for dep in package["dependencies"]:
                if dep["name"] in features and dep["kind"] != "dev":
                    uses[package["name"]].add(dep["name"])
    depth = {}

    def level(name):
        if name not in depth:
            depth[name] = 1 + max((level(n) for n in uses[name]), default=-1)
        return depth[name]

    rows = {}
    for name in features:
        rows.setdefault(level(name), []).append(name)
    if tier("app"):
        centered(sorted(tier("app")), band("server", "Server app", 1), left, width - left - MARGIN)
    if rows:
        top = band("server", "Server feature", len(rows))
        for row in range(len(rows)):
            centered(sorted(rows.get(row, [])), top + (len(rows) - 1 - row) * (BOX_H + ROW_GAP), left, width - left - MARGIN)
    if tier("core"):
        centered(sorted(tier("core")), band("server", "Server core", 1), left, width - left - MARGIN)
    return boxes, bands, width, y - ROW_GAP + MARGIN


def svg(packages):
    tags = {}
    for package in packages:
        tag = (package.get("metadata") or {}).get("tern")
        if not tag:
            sys.exit(f"{package['name']} has no [package.metadata.tern] tag")
        tags[package["name"]] = tag
    boxes, bands, width, height = layout(tags, packages)
    out = [
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {width} {height + 40}" '
        f'width="{width}" height="{height + 40}" font-family="-apple-system, Helvetica, Arial, sans-serif">',
        "<title>tern's crates by layer</title>",
        '<defs><marker id="arrow" viewBox="0 0 8 8" refX="7" refY="4" markerWidth="7" markerHeight="7" '
        f'orient="auto-start-reverse"><path d="M0,0 L8,4 L0,8 z" fill="{EDGE}"/></marker></defs>',
        f'<rect width="{width}" height="{height + 40}" fill="#ffffff"/>',
    ]
    for layer, title, y, h in bands:
        fill, stroke = COLORS[layer]
        dash = ' stroke-dasharray="5 4"' if layer == "server" else ""
        out.append(
            f'<rect x="{MARGIN}" y="{y}" width="{width - 2 * MARGIN}" height="{h}" rx="10" '
            f'fill="{fill}" stroke="{stroke}" stroke-opacity="0.5"{dash}/>'
        )
        out.append(
            f'<text x="{MARGIN + 14}" y="{y + 26}" font-size="15" font-weight="600" fill="{stroke}">{title}</text>'
        )
        if layer == "feature":
            top = y + BAND_PAD
            for part, row in PART_ROW.items():
                out.append(
                    f'<text x="{MARGIN + 14}" y="{top + row * (BOX_H + ROW_GAP) + BOX_H / 2 + 4}" '
                    f'font-size="12" fill="{stroke}">{part}</text>'
                )

    app = next(n for n, t in tags.items() if t["layer"] == "app")
    ax, ay = boxes[app]
    out.append(
        f'<text x="{ax + BOX_W + 16}" y="{ay + BOX_H / 2 + 4}" font-size="12" fill="{TEXT}">'
        "uses every crate below but the server</text>"
    )
    for name, tag in tags.items():
        if tag.get("tier") == "app":
            sx, sy = boxes[name]
            out.append(
                f'<text x="{sx + BOX_W + 16}" y="{sy + BOX_H / 2 + 4}" font-size="12" fill="{TEXT}">'
                "uses every server crate below</text>"
            )

    for source, target, dev in edges(packages, tags):
        sx, sy = boxes[source]
        tx, ty = boxes[target]
        between = [
            name
            for name, (x, y) in boxes.items()
            if abs(x - sx) < 1 and sy < y < ty and name not in (source, target)
        ]
        if abs(sx - tx) < 1 and sy < ty and between:
            # Down its own column past a box between: around that box's left.
            path = f"M{sx + 12},{sy + BOX_H} C{sx - 18},{sy + BOX_H + 40} {tx - 18},{ty - 40} {tx + 12},{ty}"
        elif abs(sx - tx) < 1 and sy < ty:
            # Down its own column: straight, from the bottom edge to the top.
            path = f"M{sx + BOX_W / 2},{sy + BOX_H} L{tx + BOX_W / 2},{ty}"
        elif abs(sy - ty) < 1:
            # Across one row: an arc above it.
            x1, x2 = sx + BOX_W / 2, tx + BOX_W / 2
            path = f"M{x1},{sy} C{x1},{sy - 30} {x2},{ty - 30} {x2},{ty}"
        elif ty < sy:
            # Up a layer, as a logic crate uses its interface: top edge to bottom.
            x1, y1 = sx + BOX_W / 2, sy
            x2, y2 = tx + BOX_W / 2, ty + BOX_H
            mid = (y1 + y2) / 2
            path = f"M{x1},{y1} C{x1},{mid} {x2},{mid} {x2},{y2}"
        else:
            x1, y1 = sx + BOX_W / 2, sy + BOX_H
            x2, y2 = tx + BOX_W / 2, ty
            mid = (y1 + y2) / 2
            path = f"M{x1},{y1} C{x1},{mid} {x2},{mid} {x2},{y2}"
        dash = ' stroke-dasharray="5 4"' if dev else ""
        out.append(
            f'<path d="{path}" fill="none" stroke="{EDGE}" stroke-opacity="0.75" stroke-width="1.3"{dash} '
            f'marker-end="url(#arrow)"><title>{escape(source)} → {escape(target)}</title></path>'
        )

    for name, (x, y) in sorted(boxes.items()):
        fill, stroke = COLORS[tags[name]["layer"]]
        out.append(
            f'<rect x="{x}" y="{y}" width="{BOX_W}" height="{BOX_H}" rx="6" fill="#ffffff" stroke="{stroke}" stroke-width="1.4"/>'
        )
        # A long name breaks after its feature, as `tern-conversation-` and `interface`.
        head, _, tail = name.rpartition("-")
        lines = [head + "-", tail] if len(name) > 20 and head else [name]
        first = y + BOX_H / 2 + 4 - (len(lines) - 1) * 6.5
        spans = "".join(
            f'<tspan x="{x + BOX_W / 2}" y="{first + i * 13}">{escape(line)}</tspan>' for i, line in enumerate(lines)
        )
        out.append(f'<text font-size="11.5" text-anchor="middle" fill="{TEXT}">{spans}</text>')

    legend = (
        "Arrows point from a crate to what it uses; a dashed arrow is a dev-dependency. "
        "Left out: every crate's edges to tern-protocol and tern-l10n, a feature crate's to tern-core, "
        "a view crate's to tern-ui, a server crate's to tern-server-wire, and the app's and tern-server's."
    )
    out.append(f'<text x="{MARGIN}" y="{height + 18}" font-size="12" fill="{TEXT}">{escape(legend)}</text>')
    out.append("</svg>")
    return "\n".join(out) + "\n"


def main():
    sys.stdout.write(svg(metadata()["packages"]))


if __name__ == "__main__":
    main()
