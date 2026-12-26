#!/usr/bin/env python3
"""Draws the workspace as a die map, an SVG written to the path given.

Each crate is a block whose area is its lines of code, split into its folders
and files the same way. A file shows its own lines as a minimap: one stroke per
line, indented and as long as the line. The server takes a column of its own;
the client's layers run top to bottom (app, then features, then core beside
foundation), with a feature's logic, view and interface crates side by side.
It reads the layer tags check-layers.py reads, and stamps the commit it drew.

    scripts/crate-map.py <out.svg>

CI draws it on each push to main and keeps it on the `crate-map` branch, where
the README shows it (.github/workflows/repo-crate-map.yml).
"""

import html
import json
import os
import subprocess
import sys

import cargo_path

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))

# Sized for the README, where GitHub shows it about 830 px wide.
WIDTH, HEIGHT = 1000, 640
LEGEND = 40
GAP = 6
SOURCES = ("src", "tests", "examples", "benches")
EXTENSIONS = (".rs", ".ts", ".mjs")

BACKGROUND = "#0d1117"
LAYERS = {
    "app": ("App", "#3b82f6"),
    "feature": ("Features", "#14b8a6"),
    "core": ("Core", "#f59e0b"),
    "foundation": ("Foundation", "#ec4899"),
    "server": ("Server", "#8b5cf6"),
}


# Data


def metadata():
    cargo_path.ensure()
    out = subprocess.run(
        [os.environ.get("CARGO", "cargo"), "metadata", "--format-version", "1", "--no-deps"],
        cwd=ROOT,
        check=True,
        stdout=subprocess.PIPE,
    ).stdout
    return json.loads(out)


def read_lines(path):
    with open(path, encoding="utf-8", errors="replace") as file:
        return file.read().splitlines()


def tree(folder, name):
    """A folder as a node: its files and folders, each weighed in lines."""
    children = []
    for entry in sorted(os.listdir(folder)):
        path = os.path.join(folder, entry)
        if os.path.isdir(path):
            if entry in ("node_modules", "fixtures", "target"):
                continue
            child = tree(path, entry)
            if child["weight"]:
                children.append(child)
        elif entry.endswith(EXTENSIONS):
            lines = read_lines(path)
            if lines:
                children.append({"name": entry, "weight": len(lines), "lines": lines})
    return {"name": name, "weight": sum(c["weight"] for c in children), "children": children}


def crate_node(root, name):
    parts = [tree(os.path.join(root, s), s) for s in SOURCES if os.path.isdir(os.path.join(root, s))]
    parts = [p for p in parts if p["weight"]]
    # `src` holds the crate itself; the others keep their folder's name.
    children = []
    for part in parts:
        if part["name"] == "src":
            children.extend(part["children"])
        else:
            children.append(part)
    return {"name": name, "weight": sum(c["weight"] for c in children), "children": children}


def short_name(name, layer):
    """A crate's name on the map: without `tern-`, and a server crate also
    without `server-`, as its column already says it is the server's."""
    if name == "tern":
        return "app"
    name = name.removeprefix("tern-")
    if layer == "server" and name != "server":
        name = name.removeprefix("server-")
    return name


def workspace():
    """The crates by layer, with features grouped."""
    layers = {key: [] for key in LAYERS}
    features = {}
    for package in metadata()["packages"]:
        tag = (package.get("metadata") or {}).get("tern") or {}
        layer = tag.get("layer")
        if layer not in layers:
            continue
        root = os.path.dirname(package["manifest_path"])
        node = crate_node(root, short_name(package["name"], layer))
        node["layer"] = layer
        if layer == "feature":
            features.setdefault(tag["feature"], []).append(node)
        else:
            layers[layer].append(node)
    for feature, crates in features.items():
        layers["feature"].append(
            {
                "name": feature,
                "weight": sum(c["weight"] for c in crates),
                "children": crates,
                "group": True,
                "layer": "feature",
            }
        )
    # The provider bridge is the server's Node half; it shows as a folder of
    # the server.
    bridge = os.path.join(ROOT, "bridge")
    if os.path.isdir(bridge) and layers["server"]:
        node = tree(bridge, "node bridge")
        server = next((c for c in layers["server"] if c["name"] == "server"), layers["server"][0])
        server["children"].append(node)
        server["weight"] += node["weight"]
    return layers


# Layout


def worst(row, side):
    total = sum(w for w, _ in row)
    biggest = max(w for w, _ in row)
    smallest = min(w for w, _ in row)
    return max(side * side * biggest / (total * total), total * total / (side * side * smallest))


def squarify(items, x, y, w, h):
    """Lays `items` (weight, node) out in the rectangle, as squarified
    treemaps do. Returns (node, x, y, w, h)."""
    items = [i for i in items if i[0] > 0]
    total = sum(w_ for w_, _ in items)
    if not items or w <= 0 or h <= 0:
        return []
    scale = w * h / total
    items = sorted(((weight * scale, node) for weight, node in items), key=lambda i: -i[0])
    placed = []
    while items:
        side = min(w, h)
        row = [items.pop(0)]
        while items and worst(row + [items[0]], side) <= worst(row, side):
            row.append(items.pop(0))
        area = sum(a for a, _ in row)
        if w >= h:
            depth = area / h
            offset = y
            for a, node in row:
                length = a / depth
                placed.append((node, x, offset, depth, length))
                offset += length
            x, w = x + depth, w - depth
        else:
            depth = area / w
            offset = x
            for a, node in row:
                length = a / depth
                placed.append((node, offset, y, length, depth))
                offset += length
            y, h = y + depth, h - depth
    return placed


def stamp():
    """The commit the map shows, and its date."""
    def git(*args):
        return subprocess.run(["git", *args], cwd=ROOT, check=True, stdout=subprocess.PIPE, text=True).stdout.strip()

    return f"{git('rev-parse', '--short', 'HEAD')}, {git('log', '-1', '--format=%cs')}"


# Drawing


def shade(color, amount):
    """`color` toward black (amount < 0) or white (amount > 0)."""
    r, g, b = (int(color[i : i + 2], 16) for i in (1, 3, 5))
    target = 255 if amount > 0 else 0
    mix = abs(amount)
    r, g, b = (round(c + (target - c) * mix) for c in (r, g, b))
    return f"#{r:02x}{g:02x}{b:02x}"


def number(value):
    return f"{value:.1f}".rstrip("0").rstrip(".")


CHAR = 0.62  # A monospace glyph's width, in font sizes.


def chip_width(text, size):
    return len(text) * size * CHAR + 8


class Svg:
    def __init__(self):
        self.parts = []
        # Labels as (x, y, width, height, markup); placed ones first, then
        # those that fit nowhere in their block, placed by `finish`.
        self.placed = []
        self.pending = []
        # The layer being drawn; a name never spills out of it.
        self.bounds = (0, 0, WIDTH, HEIGHT)

    def rect(self, x, y, w, h, fill, stroke=None, width=1):
        line = f' stroke="{stroke}" stroke-width="{width}"' if stroke else ""
        self.parts.append(
            f'<rect x="{number(x)}" y="{number(y)}" width="{number(w)}" height="{number(h)}" fill="{fill}"{line}/>'
        )

    def chip(self, x, y, lines, size):
        """A dark chip at (x, y) holding `lines` of text."""
        width = max(chip_width(line, size) for line in lines)
        height = len(lines) * (size + 2) + 4
        text = "".join(
            f'<text x="{number(x + 4)}" y="{number(y + (i + 1) * (size + 2) - 1)}" font-size="{size}">{html.escape(line)}</text>'
            for i, line in enumerate(lines)
        )
        markup = (
            f'<rect x="{number(x)}" y="{number(y)}" width="{number(width)}" height="{height}" rx="2" fill="#000" fill-opacity="0.72"/>'
            + text
        )
        return (x, y, width, height, markup)

    def label(self, x, y, text, size=11, room=None, tall=None):
        """A name on a dark chip at (x, y). Shrinks to fit `room` across, or
        runs down the block when it fits `tall` there and not across. A name
        that fits neither waits for `finish`."""
        if room is None or chip_width(text, size) <= room:
            self.placed.append(self.chip(x, y, [text], size))
            return
        smaller = next((s for s in range(size - 1, 9, -1) if chip_width(text, s) <= room), None)
        if smaller is not None:
            self.placed.append(self.chip(x, y, [text], smaller))
        elif tall is not None and chip_width(text, size) <= tall and room >= size + 6:
            width = chip_width(text, size)
            markup = (
                f'<g transform="translate({number(x + size + 6)} {number(y)}) rotate(90)">'
                f'<rect width="{number(width)}" height="{size + 6}" rx="2" fill="#000" fill-opacity="0.72"/>'
                f'<text x="4" y="{size + 1}" font-size="{size}">{html.escape(text)}</text></g>'
            )
            self.placed.append((x, y, size + 6, width, markup))
        elif room >= 20:
            self.pending.append((x, y, text, room, tall or 0, self.bounds))

    def finish(self):
        """Places the names that fit nowhere in their block: split at a
        hyphen onto two lines, else whole past the block's edge from one of
        its corners, where no other name is and inside its layer, else
        shortened."""
        size = 10

        def free(box, bounds):
            x, y, w, h = box[:4]
            left, top, right, bottom = bounds
            if x < left or y < top or x + w > right or y + h > bottom:
                return False
            return all(x + w <= px or px + pw <= x or y + h <= py or py + ph <= y for px, py, pw, ph, _ in self.placed)

        # The longest first, so the names hardest to place get the room.
        for x, y, text, room, tall, bounds in sorted(self.pending, key=lambda item: -len(item[2])):
            if "-" in text:
                head, tail = text.split("-", 1)
                chip = self.chip(x, y, [head + "-", tail], size)
                if chip[2] <= room:
                    self.placed.append(chip)
                    continue
            width, height = chip_width(text, size), size + 6
            left, top, right, bottom = bounds
            # From the block's corners first, then slid back inside the
            # layer, then just above or below the block.
            xs = [x, x + room - width, min(x, right - width), max(x + room - width, left)]
            ys = [y, y + tall - height, y - height, y + tall]
            places = [(cx, cy) for cy in ys for cx in xs]
            spilled = next(
                (c for c in (self.chip(cx, cy, [text], size) for cx, cy in places) if free(c, bounds)),
                None,
            )
            if spilled is not None:
                self.placed.append(spilled)
                continue
            fits = int((room - 8) / (size * CHAR))
            if fits >= 3:
                self.placed.append(self.chip(x, y, [text[: fits - 1] + "…"], size))
        return "".join(box[4] for box in self.placed)


def draw_file(svg, node, x, y, w, h, color):
    svg.rect(x, y, w, h, shade(color, -0.78))
    inner_w, inner_h = w - 3, h - 3
    if inner_w < 3 or inner_h < 2:
        return
    lines = node["lines"]
    pitch = 1.6
    rows = max(1, int(inner_h / pitch))
    char = inner_w / 100
    path = []
    for row in range(min(rows, len(lines))):
        if rows >= len(lines):
            chunk = [lines[row]]
        else:
            start = row * len(lines) // rows
            end = max(start + 1, (row + 1) * len(lines) // rows)
            chunk = lines[start:end]
        text = max(chunk, key=lambda line: len(line.strip()))
        stripped = text.lstrip()
        if not stripped:
            continue
        indent = min(len(text) - len(stripped), 40) * char
        length = min(len(stripped), 100 - min(len(text) - len(stripped), 40)) * char
        if length < 0.4:
            continue
        path.append(f"M{number(x + 1.5 + indent)} {number(y + 1.5 + row * pitch + 0.5)}h{number(length)}")
    if path:
        svg.parts.append(f'<path d="{"".join(path)}" stroke="{shade(color, 0.3)}" stroke-opacity="0.6" stroke-width="0.8"/>')


def draw_node(svg, node, x, y, w, h, color, depth):
    """A folder or crate: a raised block with its children laid out inside."""
    if "lines" in node:
        draw_file(svg, node, x, y, w, h, color)
        return
    pad = 3 if depth <= 1 else 1.5
    top = 0
    svg.rect(x, y, w, h, shade(color, -0.15 - 0.08 * depth), shade(color, 0.2), 0.6)
    placed = squarify(
        [(child["weight"], child) for child in node["children"]],
        x + pad,
        y + pad + top,
        w - 2 * pad,
        h - 2 * pad - top,
    )
    for child, cx, cy, cw, ch in placed:
        draw_node(svg, child, cx, cy, cw, ch, color, depth + 1)
    if depth == 1 and w > 110 and h > 60:
        svg.label(x + 3, y + 3, node["name"] + "/", 12, room=w - 6, tall=h - 6)


HEADER = 22


def draw_crate(svg, node, x, y, w, h, color, size=14, title=None):
    """A crate: a header strip with its name (or `title`) over its folders
    and files."""
    svg.rect(x, y, w, h, shade(color, -0.1), shade(color, 0.35), 1.2)
    header = HEADER if w > 50 and h > 50 else 0
    if header:
        svg.rect(x, y, w, header, shade(color, -0.35))
    if h > size + 8:
        svg.label(x + 3, y + 2, title or node["name"], size, room=w - 6, tall=h - 6)
    placed = squarify(
        [(child["weight"], child) for child in node["children"]], x + 3, y + 3 + header, w - 6, h - 6 - header
    )
    for child, cx, cy, cw, ch in placed:
        draw_node(svg, child, cx, cy, cw, ch, color, 1)
    return node["name"]


def draw_layer(svg, crates, x, y, w, h, color):
    svg.bounds = (x, y, x + w, y + h)
    placed = squarify([(c["weight"], c) for c in crates], x, y, w, h)
    for crate, cx, cy, cw, ch in placed:
        inset = GAP / 2
        cx, cy, cw, ch = cx + inset, cy + inset, cw - GAP, ch - GAP
        if crate.get("group"):
            # A feature: its crates side by side, logic first.
            svg.rect(cx, cy, cw, ch, shade(color, -0.4), shade(color, 0.5), 1.5)
            parts = sorted(crate["children"], key=lambda c: -c["weight"])
            inner = squarify([(c["weight"], c) for c in parts], cx + 3, cy + 3, cw - 6, ch - 6)
            for part, px, py, pw, ph in inner:
                # Beside the feature's logic crate, its other crates go by
                # their part: "view", "interface".
                title = part["name"].removeprefix(crate["name"] + "-")
                draw_crate(svg, part, px + 1, py + 1, pw - 2, ph - 2, color, 13, title)
        else:
            draw_crate(svg, crate, cx, cy, cw, ch, color)


def main():
    if len(sys.argv) != 2:
        sys.exit("usage: scripts/crate-map.py <out.svg>")
    layers = workspace()
    weight = {key: sum(c["weight"] for c in crates) for key, crates in layers.items()}
    total = sum(weight.values())
    svg = Svg()
    area_h = HEIGHT - LEGEND
    server_w = WIDTH * weight["server"] / total
    client_w = WIDTH - server_w
    # Core and foundation share the bottom band, side by side, so neither
    # is a sliver.
    bands = [["app"], ["feature"], ["core", "foundation"]]
    client_total = sum(weight[key] for band in bands for key in band)
    top = 0
    for band in bands:
        band_weight = sum(weight[key] for key in band)
        if not band_weight:
            continue
        band_h = area_h * band_weight / client_total
        left = 0
        for key in band:
            band_w = client_w * weight[key] / band_weight
            draw_layer(svg, layers[key], left, top, band_w, band_h, LAYERS[key][1])
            left += band_w
        top += band_h
    draw_layer(svg, layers["server"], client_w, 0, server_w, area_h, LAYERS["server"][1])

    legend = []
    x = 12
    for key, (name, color) in LAYERS.items():
        text = f"{name} {weight[key]:,}"
        legend.append(
            f'<rect x="{x}" y="{area_h + 14}" width="12" height="12" rx="2" fill="{color}"/>'
            f'<text x="{x + 18}" y="{area_h + 25}" font-size="14">{html.escape(text)}</text>'
        )
        x += 30 + len(text) * 8.7
    legend.append(
        f'<text x="{WIDTH - 12}" y="{area_h + 25}" font-size="14" text-anchor="end" fill-opacity="0.7">'
        f"{html.escape(stamp())}</text>"
    )

    body = "".join(svg.parts)
    labels = svg.finish()
    document = (
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {WIDTH} {HEIGHT}" width="{WIDTH}" height="{HEIGHT}" '
        f'font-family="ui-monospace, SFMono-Regular, Menlo, monospace">'
        f'<rect width="{WIDTH}" height="{HEIGHT}" fill="{BACKGROUND}"/>'
        f'<g fill="none">{body}</g>'
        f'<g fill="#e6edf3">{labels}</g>'
        f'<g fill="#e6edf3">{"".join(legend)}</g>'
        "</svg>\n"
    )
    out = sys.argv[1]
    with open(out, "w", encoding="utf-8") as file:
        file.write(document)
    print(f"{out}: {len(document) / 1024:.0f} KB, {total:,} lines")


if __name__ == "__main__":
    main()
