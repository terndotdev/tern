#!/usr/bin/env python3
"""Fails when a dependency between workspace crates breaks the layer rules, a
crate outgrows its budget, its integration tests build more than one binary, the
window gains state outside tern-state, a part of that state can be left out without
a word, or the app gains a global.

Every crate tags itself in its Cargo.toml:

    [package.metadata.tern]
    layer = "feature"   # app, feature, core, foundation or server
    feature = "devices" # feature crates only
    part = "view"       # logic, view or interface; feature crates only
    tier = "feature"    # app, feature or core; server crates only
    pure = true         # optional: no I/O (see check_pure)

Edges that break a rule today are listed in scripts/layers-allowed.txt, one
`from -> to` per line. The list only shrinks: a listed edge that no longer
breaks a rule fails the check too.

A crate has a budget of non-test lines under src/ (scripts/crate_size.py): it
warns above 12,000 and fails above 20,000. A hub, a crate that 10 or more
others depend on, fails above 5,000, and scripts/hubs.txt lists every hub.
tern-ui is a hub with the budget of any other crate, as the design system grows
by a component at a time. The crates over budget today are in
scripts/sizes-allowed.txt, one `crate #issue` per line. That list only shrinks
as well: a crate back in budget fails, and so does one the base branch does not
list.

A pure crate holds decisions without I/O, so its invariants are tested without
a server: it depends on no tokio or rusqlite, on no workspace crate that is not
pure itself, turns on no feature of one, and names neither `std::fs`, `tokio`
nor `rusqlite` in its code.

Cargo links each file of a crate's tests/ as a binary of its own. A crate keeps
one: a lone tests/<name>.rs, or the modules of tests/it/main.rs, which must name
each file beside it, as Cargo no longer finds them itself. See docs/crates.md.

What the window knows is in tern-state (docs/state.md), which uses no GPUI: only
tern-core, tern-l10n, tern-protocol and the features' logic crates. So the structs
of the app that held it once have the fields named in FIELDS and no others.

What the state says there has to be, what shows, when it looks again and what it
asks a server to follow are each taken apart by name, so rustc tells of a part that
nobody takes up. TAKEN_APART names where, and there a `..` or a `field: _` fails.

A global is state too, which anything can read past the window. The app has the
ones named in GLOBALS, and only their files set one. Tests may have their own.
"""

import json
import os
import re
import subprocess
import sys

import base_commit
import cargo_path
import crate_size

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
ALLOWED = os.path.join(ROOT, "scripts", "layers-allowed.txt")
HUBS = os.path.join(ROOT, "scripts", "hubs.txt")
SIZES_ALLOWED = "scripts/sizes-allowed.txt"

WARN_LINES = 12_000
MAX_LINES = 20_000
HUB_DEPENDENTS = 10
HUB_LINES = 5_000
# A hub whose budget is any other crate's: its components belong together, however
# many there are and however few views use one of them.
DESIGN_SYSTEM = "tern-ui"

RANK = {"foundation": 0, "core": 1, "feature": 2, "app": 3}
LAYERS = set(RANK) | {"server"}
PARTS = {"logic", "view", "interface"}
# The server's own tiers, which point down as the layers do.
TIER = {"core": 0, "feature": 1, "app": 2}
# What a pure crate may not depend on or name: the runtime, the database and the disk.
IMPURE_CRATES = ("tokio", "rusqlite")
IMPURE_CODE = re.compile(r"\bstd\s*::\s*fs\b|\btokio\s*::|\brusqlite\s*::")
UI = "tern-ui"
# What the server shares with the app: the wire types, and how much memory a process uses, which
# both show side by side.
SHARED = ("tern-protocol", "tern-process-memory")
# The window's state, and what it may use besides the features' logic crates.
STATE = "tern-state"
STATE_USES = ("tern-core", "tern-l10n", "tern-protocol")
# The globals of the app and the file under its src/ that holds each. None is what the window
# knows: the preferences, a theme that is being edited, where the window was last, the session
# that a crash report names, a benchmark under way, and the way in to the window with what the
# menu bar says of it.
APP = "crates/app"
GLOBALS = {
    "Followed": "crash_reports.rs",
    "Last": "window_state.rs",
    "OfWindow": "main.rs",
    "Prefs": "prefs.rs",
    "Preview": "prefs/themes.rs",
    "UnderWay": "workspace/perf.rs",
}
IMPL_GLOBAL = re.compile(r"\bimpl\b[^{};]*?\bGlobal\s+for\s+(?:\w+\s*::\s*)*(\w+)")
SETS_GLOBAL = re.compile(r"\b(?:set_global|default_global)\b")
# The structs of the app that the window is made of, with the file under its src/ and the
# fields of each. None is what the window knows.
FIELDS = {
    # The state and what the views were last given of it, where the window was as it was drawn
    # last, when the state looks again, what GPUI needs, how a task reaches the window, and the
    # connections.
    "Workspace": (
        "workspace.rs",
        {"state", "shown", "place", "wake", "stage", "door", "runs"},
    ),
    # What the state gives it to draw, the entities of its composer, of its conversation and of
    # its pages, the focus and the room that the window lays out, and whom it asks.
    "PaneView": (
        "pane_view.rs",
        {
            "talk",
            "controls",
            "composer",
            "conversation",
            "pages",
            "question_focus",
            "room",
            "asks",
        },
    ),
    # What the window gives it, its sections, the focus and what is scrolled.
    "SettingsPage": (
        "settings_page.rs",
        {
            "given",
            "focus_handle",
            "search",
            "xcode",
            "docker_cli",
            "node",
            "shortcuts",
            "git_cli",
            "scheduled",
            "providers",
            "skills",
            "mcp_servers",
            "hooks",
            "backup",
            "source_control",
            "new_threads",
            "themes",
            "scroll",
            "provider_detail_scroll",
            "star",
            "performance",
            "_changes",
        },
    ),
}
# What the state gives to be carried out, and the file that takes each apart. Other types have
# the same names, so no other file is looked at.
TAKEN_APART = {
    "Open": "crates/app/src/workspace/queue.rs",
    "Shown": "crates/app/src/workspace/queue.rs",
    "Wakes": "crates/state/src/lib.rs",
    "Followed": "crates/state/src/server.rs",
}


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
        if not isinstance(tag.get("pure", False), bool):
            problems.append(f"{name}: `pure` is true or false")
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
        if target in SHARED:
            return None
        return f"the server uses only its own crates, {' and '.join(SHARED)}"
    if b["layer"] == "server":
        return "nothing outside the server may use it"
    if RANK[b["layer"]] > RANK[a["layer"]]:
        return f"points up from {a['layer']} to {b['layer']}"
    if source == STATE and target not in STATE_USES and b.get("part") != "logic":
        return f"{STATE} uses only {', '.join(STATE_USES)} and the features' logic crates"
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


def impure_dependencies(package, tags, defaults):
    """Returns why the pure crate `package` depends on something that does I/O.

    `defaults` holds each workspace crate's default features.
    """
    problems = []
    name = package["name"]
    for dep in package["dependencies"]:
        if dep["kind"] == "dev":
            continue
        on = dep["name"]
        if on in IMPURE_CRATES or on.startswith("tokio-"):
            problems.append(f"{name} is pure but depends on {on}")
        elif on in tags:
            if not (tags[on] or {}).get("pure"):
                problems.append(f"{name} is pure but depends on {on}, which is not")
            elif dep.get("features") or (
                dep.get("uses_default_features", True) and defaults.get(on)
            ):
                problems.append(f"{name} is pure but turns on features of {on}")
    return problems


def impure_code(folder):
    """Yields `file:line` for each place a crate's src/ names `std::fs`, tokio or rusqlite."""
    src = os.path.join(folder, "src")
    for directory, _, files in sorted(os.walk(src)):
        for file in sorted(files):
            if not file.endswith(".rs"):
                continue
            path = os.path.join(directory, file)
            with open(path, encoding="utf-8") as handle:
                code = crate_size.blank(handle.read())
            for match in IMPURE_CODE.finditer(code):
                line = code.count("\n", 0, match.start()) + 1
                yield f"{os.path.relpath(path, folder)}:{line}"


def check_pure(packages, tags):
    """Returns the problems with each pure crate's dependencies and code."""
    defaults = {
        package["name"]: package.get("features", {}).get("default", []) for package in packages
    }
    problems = []
    for package in packages:
        if not (tags.get(package["name"]) or {}).get("pure"):
            continue
        problems += impure_dependencies(package, tags, defaults)
        for place in impure_code(os.path.dirname(package["manifest_path"])):
            problems.append(
                f"{package['name']} is pure but {place} names std::fs, tokio or rusqlite"
            )
    return problems


def check_state(packages):
    """Returns the problems with what tern-state uses from outside the workspace: GPUI."""
    return [
        f"{STATE} depends on {dep['name']}: what the window knows needs no GPUI; "
        "keep what does in crates/app"
        for package in packages
        if package["name"] == STATE
        for dep in package["dependencies"]
        if dep["name"].startswith("gpui")
    ]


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


def read_hubs():
    with open(HUBS, encoding="utf-8") as file:
        lines = (line.split("#", 1)[0].strip() for line in file)
        return {line for line in lines if line}


def parse_sizes_allowed(text, source):
    """Returns the issue that will split each crate allowed over its budget."""
    allowed = {}
    for number, line in enumerate(text.splitlines(), 1):
        line = line.strip()
        if not line or line.startswith("#"):
            continue
        parts = line.split()
        if len(parts) != 2 or not (parts[1].startswith("#") and parts[1][1:].isdecimal()):
            sys.exit(f"{source}:{number}: expected `crate #issue`")
        allowed[parts[0]] = parts[1]
    return allowed


def on_base(path, unchanged, parse):
    """What `parse` makes of the base branch's `path`, or None when there is none to compare with.

    `unchanged` says what is left to CI in that case, as in "gained no crate".
    """
    base = base_commit.find(ROOT, f"{path} {unchanged}")
    if base is None:
        return None
    listed = base_commit.git(ROOT, "ls-tree", "--name-only", base, "--", path)
    if listed.returncode != 0:
        sys.exit(f"git could not read {base}: {listed.stderr.strip()}")
    if not listed.stdout:
        return None
    return parse(base_commit.git(ROOT, "show", f"{base}:{path}").stdout, f"{base}:{path}")


def base_sizes_allowed():
    """The base branch's sizes-allowed.txt, or None when there is none to compare with."""
    return on_base(SIZES_ALLOWED, "gained no crate", parse_sizes_allowed)


def count_dependents(packages):
    """How many workspace crates name each crate as a normal or build dependency."""
    users = {package["name"]: set() for package in packages}
    for source, target, dev in edges(packages):
        if not dev:
            users[target].add(source)
    return {name: len(sources) for name, sources in users.items()}


def check_sizes(lines, dependents, hubs, allowed, base):
    """Returns the problems and the warnings with each crate's size and the two lists.

    `base` is the base branch's `allowed`, or None when there is nothing to compare with.
    """
    problems, warnings = [], []
    for name in sorted(lines):
        size, users = lines[name], dependents[name]
        hub = users >= HUB_DEPENDENTS
        if hub and name not in hubs:
            problems.append(
                f"{name} is a new hub, with {users} dependents: an edit to it rebuilds them all. "
                "Depend on a smaller crate instead, or add it to scripts/hubs.txt"
            )
        elif not hub and name in hubs:
            problems.append(
                f"{name} is listed in scripts/hubs.txt but has only {users} dependents; "
                "delete the line"
            )
        small = hub and name != DESIGN_SYSTEM
        budget = HUB_LINES if small else MAX_LINES
        what = "a hub's budget" if small else "the budget"
        if size > budget:
            if name not in allowed:
                problems.append(
                    f"{name}: {size:,} non-test lines, over {what} of {budget:,}; split it"
                )
        elif name in allowed:
            problems.append(
                f"{name} is listed in {SIZES_ALLOWED} but its {size:,} non-test lines fit "
                f"{what} of {budget:,}; delete the line"
            )
        elif size > WARN_LINES:
            warnings.append(
                f"{name}: {size:,} non-test lines; it fails above {budget:,}, so put new code "
                "in another crate or split it"
            )
    for listed, path in ((hubs, "scripts/hubs.txt"), (allowed, SIZES_ALLOWED)):
        for name in sorted(set(listed) - set(lines)):
            problems.append(f"{name} is listed in {path} but is no crate; delete the line")
    if base is not None:
        for name in sorted(set(allowed) - set(base)):
            problems.append(
                f"{name} was added to {SIZES_ALLOWED}, which only shrinks; split the crate instead"
            )
    return problems, warnings


def check_tests(name, folder):
    """Returns the problems with the integration tests of the crate at `folder`."""
    tests = os.path.join(folder, "tests")
    if not os.path.isdir(tests):
        return []
    binaries = sorted(
        entry if entry.endswith(".rs") else f"{entry}/main.rs"
        for entry in os.listdir(tests)
        if entry.endswith(".rs") or os.path.isfile(os.path.join(tests, entry, "main.rs"))
    )
    problems = []
    if len(binaries) > 1:
        problems.append(
            f"{name}: tests/ has {len(binaries)} test binaries ({', '.join(binaries)}), and each "
            "links the crate again; make each file a module of tests/it/main.rs instead"
        )
    if "it/main.rs" in binaries:
        it = os.path.join(tests, "it")
        with open(os.path.join(it, "main.rs"), encoding="utf-8") as file:
            modules = set(re.findall(r"^\s*(?:pub(?:\([^)]*\))? )?mod (\w+);", file.read(), re.M))
        for entry in sorted(os.listdir(it)):
            module, extension = os.path.splitext(entry)
            if extension == ".rs" and module != "main" and module not in modules:
                problems.append(
                    f"{name}: tests/it/{entry} never runs; add `mod {module};` to tests/it/main.rs"
                )
    return problems


def check_globals(crate, allowed):
    """Returns the problems with the globals of the app at `crate`.

    `allowed` has the file under `src/` of each global there may be.
    """
    src = os.path.join(crate, "src")
    found, problems = set(), []
    for path, code in sorted(crate_size.non_test_code(crate).items()):
        file = os.path.relpath(path, src).replace(os.sep, "/")
        for match in IMPL_GLOBAL.finditer(code):
            name, line = match.group(1), code.count("\n", 0, match.start()) + 1
            if allowed.get(name) == file:
                found.add(name)
            else:
                problems.append(
                    f"{APP}/src/{file}:{line}: {name} is a new global: what the window knows goes to {STATE}, "
                    "and a view is given what it draws and asks by Sends (docs/state.md)"
                )
        if file not in allowed.values():
            problems += [
                f"{APP}/src/{file}:{line}: a global is set here: give the value to the view that "
                "needs it, or set it in the file that holds it (docs/state.md)"
                for line, text in enumerate(code.splitlines(), 1)
                if SETS_GLOBAL.search(text)
            ]
    problems += [
        f"{name} is no global of {APP}/src/{allowed[name]} any more; take it out of GLOBALS in "
        "scripts/check-layers.py"
        for name in sorted(set(allowed) - found)
    ]
    return problems


# What a pattern leaves out: the rest, or a field by name.
LEFT_OUT = re.compile(r"(?<!\.)\.\.(?![.=])|\b\w+\s*:\s*_(?!\w)")
FIELD = re.compile(
    r"\s*(?:#\[[^\]]*\]\s*)*(?:pub\s*(?:\([^)]*\)\s*)?)?(?:r#)?(\w+)\s*:(?!:)"
)


def struct_fields(source, name):
    """The fields of the struct `name` in a file's source, or None when it is not there."""
    code = crate_size.blank(source)
    struct = re.search(rf"\bstruct\s+{name}\b[^;{{]*{{", code)
    if struct is None:
        return None
    body = code[struct.end() : crate_size.closing(code, struct.end() - 1)]
    fields, depth, start = [], 0, 0
    # The comma ends the last field, which may have none.
    for index, mark in enumerate(body + ","):
        if mark in "([{<":
            depth += 1
        elif mark in ")]}" or (mark == ">" and body[index - 1] != "-"):
            depth -= 1  # The `>` of an arrow, as in `fn() -> T`, closes nothing.
        elif mark == "," and depth == 0:
            field = FIELD.match(body, start, index)
            if field:
                fields.append(field.group(1))
            elif body[start:index].strip():
                sys.exit(f"struct {name}: could not read a field in {body[start:index].strip()!r}")
            start = index + 1
    return fields


def check_fields(app, structs):
    """Returns the problems with the fields of the app at `app`.

    `structs` has the file under `src/` and the fields of each struct there is.
    """
    problems = []
    for name, (file, fields) in structs.items():
        path = os.path.join(app, "src", file)
        found = None
        if os.path.isfile(path):
            with open(path, encoding="utf-8") as handle:
                found = struct_fields(handle.read(), name)
        if found is None:
            problems.append(
                f"There is no `struct {name}` in {APP}/src/{file}. Say where it went in FIELDS in "
                "scripts/check-layers.py"
            )
            continue
        problems += [
            f"{name}.{field} is a new field: what the window knows goes to {STATE}, in the group "
            "of its lifetime, and what needs GPUI to Stage (docs/state.md)"
            for field in sorted(set(found) - fields)
        ]
        problems += [
            f"{name}.{field} is gone; take it out of FIELDS in scripts/check-layers.py"
            for field in sorted(fields - set(found))
        ]
    return problems


def patterns(code, name):
    """Yields where each pattern that takes a `name` apart opens its brace in `code`.

    It is a `let` of the type itself, or of `Self` within an `impl` of it.
    """
    for found in re.finditer(rf"\blet\s+(?:\w+\s*::\s*)*{name}\s*{{", code):
        yield found.end() - 1
    for block in re.finditer(rf"\bimpl\s+{name}\s*{{", code):
        end = crate_size.closing(code, block.end() - 1)
        for found in re.compile(r"\blet\s+Self\s*{").finditer(code, block.end(), end):
            yield found.end() - 1


def check_taken_apart(root, files):
    """Returns the problems with how each type that `files` names is taken apart in its file."""
    problems = []
    for name, file in files.items():
        path = os.path.join(root, *file.split("/"))
        code = ""
        if os.path.isfile(path):
            with open(path, encoding="utf-8") as handle:
                code = crate_size.blank(handle.read())
        opens = list(patterns(code, name))
        if not opens:
            problems.append(
                f"{file} no longer takes `{name}` apart by name, which has rustc tell of a part "
                "that nobody takes up. Say where that went in TAKEN_APART in "
                "scripts/check-layers.py"
            )
        for start in opens:
            for left in LEFT_OUT.finditer(code, start, crate_size.closing(code, start)):
                line = code.count("\n", 0, left.start()) + 1
                problems.append(
                    f"{file}:{line}: `{left.group().strip()}` leaves out a part of `{name}`: name "
                    "each and do something by it (docs/state.md)"
                )
    return problems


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

    with open(os.path.join(ROOT, SIZES_ALLOWED), encoding="utf-8") as file:
        sizes_allowed = parse_sizes_allowed(file.read(), SIZES_ALLOWED)
    size_problems, warnings = check_sizes(
        {
            package["name"]: crate_size.non_test_lines(os.path.dirname(package["manifest_path"]))
            for package in packages
        },
        count_dependents(packages),
        read_hubs(),
        sizes_allowed,
        base_sizes_allowed(),
    )
    problems += size_problems
    problems += check_pure(packages, tags)
    problems += check_state(packages)
    app = os.path.join(ROOT, *APP.split("/"))
    problems += check_fields(app, FIELDS)
    problems += check_taken_apart(ROOT, TAKEN_APART)
    problems += check_globals(app, GLOBALS)
    for package in packages:
        problems += check_tests(package["name"], os.path.dirname(package["manifest_path"]))

    for warning in warnings:
        print(f"warning: {warning}", file=sys.stderr)
    if problems:
        print("Crate layers (docs/crates.md):", file=sys.stderr)
        for problem in problems:
            print(f"  {problem}", file=sys.stderr)
        return 1
    print(
        f"Crate layers: {len(packages)} crates, {len(allowed)} allowed edges left, "
        f"{len(sizes_allowed)} crates allowed over budget."
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
