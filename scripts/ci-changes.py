#!/usr/bin/env python3
"""Decides which CI jobs a change needs, and which crates they check, from the
paths it touches (docs/ci.md, "When jobs run").

A change affects the crates whose folders hold its files, and every crate that
uses one of them, directly, through another or in its tests
(scripts/workspace_crates.py, which scripts/verify reads as well). Linux, macOS
and Windows check those same crates, the client's apart from the server's
(`tern-server*`), so a change to one view builds that view and the app, and a
change to `tern-protocol` the server's crates that use it too. A path no rule
below knows selects every crate and every job, so a new kind of file is checked
until a rule says what it can break.

A pull request runs macos only when it changes a file that holds code only macOS
builds (scripts/macos_code.py), a dependency from outside the repository, the
toolchain, what the job itself runs, or a path no rule knows: GitHub's macOS
runners are scarce, so ci.yml skips macos in the merge queue and runs it
post-merge on pushes to main instead.

It prints, as GitHub Actions takes outputs:

  lint, bridge, web      true or false: whether common-lint, common-bridge, and
                         common-web with common-web-browser run. Those two also do
                         when tern-web is affected, which the web client runs on
  tailnet                true or false: whether common-tailnet runs
  wasm                   true or false: whether common-wasm runs, which it does
                         when a crate in BROWSER is affected, as by every crate
                         under it
  web-module             true or false: whether common-web-module builds tern-web for
                         the jobs that build the web client
  macos                  true or false: whether macos runs
  node                   true or false: whether tern-server's tests that need
                         Node run, which they do when tern-server is affected or
                         the Claude adapter changed
  client, server         each side's affected crates, as cargo's `-p` arguments,
                         empty when none is
  client-doc, server-doc those of them that have a library, so doc tests
  windows-*              the same for Windows, which checks every crate when the
                         list of tests it leaves out changes, and needs Node
                         only once that list lets a test that needs it run

With `--event`, it reads the GitHub Actions event (`GITHUB_EVENT_NAME` and
`GITHUB_EVENT_PATH`) and diffs the commits the event compares: a pull request's
merge commit against its first parent, and a merge queue entry's commit against
the one it is built on, the entry ahead's or `main`'s head. So an entry selects
what its own pull request needs, and the queue has to require every entry to pass
(`diff_range`). Any other event, such as a push to `main`, selects everything. A
pull request or queue entry that changes nothing but the release version, as the
one Release: Cut opens does, needs no job: the release workflow builds and tests
that commit on its tag. A queue entry on whose exact code CI already passed needs none
either (scripts/ci_tested.py). Without `--event`, it reads the changed paths, one per
line, on standard input. `--all` selects everything. The crates come from
`cargo metadata`, which it runs only when a crate is selected.

usage: scripts/ci-changes.py --event
       git diff --name-only --no-renames <base> <head> | scripts/ci-changes.py
       scripts/ci-changes.py --all
"""

import fnmatch
import functools
import json
import os
import re
import subprocess
import sys

import cargo_path
import ci_tested
import macos_code
import workspace_crates

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))

# What a path can need. The jobs that build no crate run when a path names them;
# the ones that build crates run when a crate is selected.
LINT = "lint"
BRIDGE = "bridge"
WEB = "web"
# The Go helper that joins a tailnet.
TAILNET = "tailnet"
# The build of the crates in BROWSER and those under them for a browser.
WASM = "wasm"
# tern-server's tests that need Node (docs/ci.md, "Tests that need Node").
NODE = "node"
# The crate whose folder holds the path, and the crates that use it.
CRATE = "crate"
# Every crate, on Windows only: the tests it leaves out changed.
WINDOWS = "windows"
# Every crate on every platform.
EVERY = "every"
# The macOS job on a pull request too. `ci.yml` skips macos on `merge_group`
# and runs it post-merge on pushes to `main`.
MACOS = "macos"
EVERY_CRATE = (LINT, BRIDGE, WEB, TAILNET, WASM, NODE, EVERY)
EVERYTHING = (*EVERY_CRATE, MACOS)

# The crate whose tests need Node and whose smoke run common-bridge makes.
SERVER = "tern-server"
# What common-wasm builds for a browser, each with the crates under it: tern-web,
# which a page loads, tern-mermaid, which one will load with its first diagram, and
# what tern-web does not use until its pages are there.
BROWSER = ("tern-web", "tern-mermaid", "tern-listings")
# The one of them that the web client runs on.
PAGE = "tern-web"

# Its tests that need Node and build on Windows, and the list of the tests Windows
# leaves out. While the list holds all of them, Windows has no use for Node.
WINDOWS_NODE_TESTS = (
    "claude_pipe::node_pipe",
    "claude_pipe::the_adapter_runs_the_sdk_the_server_installed",
    "codex_app_server::client",
    "codex_app_server::controls",
    "codex_app_server::approvals",
    "codex_app_server::limited_turns",
    "codex_app_server::questions::answer_after_the_codex_turn_completes",
    "codex_app_server::questions::answer_while_the_codex_turn_is_running",
    "codex_app_server::sessions",
    "codex_app_server::tool_turn",
    "own_claude_accounts::each_accounts_limits_are_read_in_its_own_folder",
    "terminals::terminals",
)
WINDOWS_SKIPS = os.path.join(ROOT, "scripts", "windows-test-skips.txt")

# The workspace's own files, which name its crates and what they use.
WORKSPACE = ("Cargo.toml", "Cargo.lock")

# The first rule a path matches says what it needs. Patterns are fnmatch's,
# where `*` also matches `/`.
RULES = [
    (("web/src/protocol/generated.ts", "web/src/state/generated.ts"), (LINT, WEB, BRIDGE)),
    # The page's end of the module that draws diagrams, which common-wasm checks with the two.
    (("web/src/mermaid/*",), (WEB, BRIDGE, WASM)),
    (("web/*", "assets/icons/tern-*.svg"), (WEB, BRIDGE)),
    # The marks of agents, which both clients draw.
    (("crates/providers-view/assets/providers/*",), (LINT, CRATE, WEB, BRIDGE)),
    (("crates/protocol/schema/*",), (LINT, CRATE, WEB, BRIDGE)),
    # What the web client's tests in a browser read besides web/: the policy its pages
    # are served with, and the frames of a real server.
    (
        (
            "crates/server/src/own/web_client.rs",
            "crates/protocol/tests/fixtures/shell-stream.jsonl",
            "crates/protocol/tests/fixtures/thread-stream.jsonl",
        ),
        (LINT, CRATE, WEB),
    ),
    # The published benchmark results, which the scripts' tests hold against their samples.
    (("docs/performance/*",), (LINT,)),
    # Text and images no build reads, such as the README's screenshots.
    (
        ("docs/*", "*.md", "LICENSE", ".github/dependabot.yml", ".github/readme/*", ".gitignore"),
        (),
    ),
    # The crates, client and server alike: common-lint reads them too.
    (("crates/*",), (LINT, CRATE)),
    # The tests the Windows jobs leave out, and the filter they make of them,
    # whose own tests common-lint runs.
    (("scripts/windows-test-skips.txt", "scripts/windows-test-filter.py"), (LINT, WINDOWS)),
    # The Claude adapter, which tern-server's tests that need Node run from source.
    (("bridge/*",), (BRIDGE, NODE)),
    # Its pack and the checks on it.
    (
        ("scripts/bundle-bridge.sh", "scripts/check-bridge.sh", "scripts/smoke-server.mjs"),
        (BRIDGE,),
    ),
    # What writes the licenses of the Go helper, whose tests common-lint runs.
    (("scripts/go-licenses.py",), (LINT, TAILNET)),
    # The Go helper, and how it is built and checked. No crate reads any of it.
    (
        (
            "tailnet/*",
            "scripts/bundle-tailnet.sh",
            "scripts/check-tailnet.sh",
            "scripts/tailnet-env.sh",
        ),
        (TAILNET,),
    ),
    # How the browser's build is tested.
    (("scripts/wasm-test-runner.mjs",), (WASM,)),
    # How it is made, and what makes it.
    (
        ("scripts/build-web-module", "scripts/build-web-state", "scripts/fetch-web-tools.sh"),
        (WASM, WEB, BRIDGE),
    ),
    # The module that draws diagrams, which only common-wasm makes, and its limit.
    (("scripts/build-web-mermaid", "scripts/check-mermaid-module.mjs"), (WASM,)),
    # The limit to its size, which common-web-module checks.
    (("scripts/check-web-module.mjs",), (WEB,)),
    # Every build of the web client for a package.
    (("scripts/bundle-web.sh", "scripts/compress-web.mjs"), (BRIDGE,)),
    # Upstream's baseline and how to fetch it, which only porting reads.
    (("scripts/fetch-upstream.sh", "UPSTREAM_REF"), ()),
    # Finds cargo for the scripts, and its tests run in common-lint.
    (("scripts/cargo-path.sh",), (LINT,)),
    # What common-lint checks besides the crates, and the scripts' own tests, which
    # it runs.
    (
        (
            "scripts/base_commit.py",
            "scripts/check-colors.sh",
            "scripts/check-layers.py",
            "scripts/check-left-out-tests.py",
            "scripts/check-schema.py",
            "scripts/cargo_path.py",
            "scripts/crate_size.py",
            "scripts/hubs.txt",
            "scripts/layers-allowed.txt",
            "scripts/old-state.txt",
            "scripts/sizes-allowed.txt",
            "scripts/test_*.py",
            "scripts/wire_compat.py",
            "scripts/wire_schema.py",
            "scripts/protocol-ts.py",
            "scripts/web-theme.py",
            # What agents run before a push, and the hook that points them at it.
            "scripts/verify",
            "scripts/cargo-slot",
            "scripts/cargo_slot.py",
            "scripts/claude-cargo-guard.py",
            "scripts/seed-target.py",
            "scripts/measure-loop.py",
            # Run and compare the benchmarks, which no job of ci.yml does.
            "scripts/benchmark-desktop.py",
            "scripts/desktop_*.py",
            "scripts/benchmark.py",
            "scripts/benchmark_report.py",
            "scripts/benchmark_results.py",
            "scripts/benchmark_history*.py",
            "scripts/benchmark-server*",
            "scripts/ci-benchmarks-comment.py",
            "scripts/ci-benchmarks-retry.py",
            # Try a browser on a test site of tern's own, which no job does either.
            "scripts/sign-in-site*",
            "scripts/measure-sign-ins*",
            # Uses the installed app, which ci-installed-app.yml and a release do.
            "scripts/check-macos-installation.sh",
            "scripts/installed-app/*",
            "scripts/smoke-installed-app.mjs",
            ".claude/*",
        ),
        (LINT,),
    ),
    # CI smoke-tests the web pack. The native package checks run in the
    # platform release workflows.
    (
        (
            "scripts/bundle-macos.sh",
            "scripts/bundle-linux.sh",
            "scripts/check-linux-installation.sh",
            "scripts/check-linux-packages.sh",
            "packaging/linux/*",
        ),
        (BRIDGE,),
    ),
    # The Windows package and its check run in ci-windows-package.yml, not in ci.yml.
    # common-lint runs the check's own tests.
    (("scripts/bundle-windows.sh", "scripts/smoke-windows.py"), (LINT,)),
    # The release contract: common-lint runs test_release_workflow.py on the
    # platform table, the signing scripts, the version bump the Release: Cut
    # workflow runs and what starts a try of a release again.
    (
        (
            ".github/release-platforms.json",
            "scripts/bump-version.sh",
            "scripts/release-retry.py",
            "scripts/sign-macos-release.sh",
            "scripts/sign-release-checksums.sh",
        ),
        (LINT,),
    ),
    # The workflows CI does not use: `ci.yml` and `ci-macos.yml` call none of them, and
    # nothing but the scripts' own tests, which common-lint runs, reads any of them. One
    # that stops being so has to leave this list. They come before
    # `.github/workflows/*` below, so a workflow not named here selects every crate.
    (
        (
            ".github/workflows/ci-benchmark-history.yml",
            ".github/workflows/ci-benchmark-label.yml",
            ".github/workflows/ci-benchmark-tries.yml",
            ".github/workflows/ci-benchmarks.yml",
            ".github/workflows/ci-installed-app.yml",
            ".github/workflows/ci-windows-package.yml",
            ".github/workflows/release.yml",
            ".github/workflows/release-*.yml",
            ".github/workflows/repo-*.yml",
        ),
        (LINT,),
    ),
    # The toolchain, CI itself and how it selects: everything.
    (
        (
            "rust-toolchain.toml",
            ".cargo/*",
            "clippy.toml",
            ".github/workflows/ci.yml",
            ".github/workflows/ci-macos.yml",
            "scripts/ci-changes.py",
            "scripts/ci_tested.py",
            "scripts/ci-rust.sh",
            "scripts/macos_code.py",
            "scripts/workspace_crates.py",
        ),
        EVERYTHING,
    ),
    # The same, but for what the macOS job does not read, and the workspace's own
    # files, which need it when `changes_macos_code` says so.
    (
        (
            *WORKSPACE,
            "rustfmt.toml",
            ".github/workflows/*",
            "scripts/ci-gpui-packages.sh",
        ),
        EVERY_CRATE,
    ),
]


def needs_of(path):
    """What `path` needs, from the first rule it matches, or everything."""
    for patterns, needs in RULES:
        if any(fnmatch.fnmatchcase(path, pattern) for pattern in patterns):
            return set(needs)
    return set(EVERYTHING)


def is_server(name):
    return fnmatch.fnmatchcase(name, "tern-server*")


def select(paths, graph, sides=None):
    """What `paths` need: the jobs that build no crate, and the crates each
    platform checks. `graph` returns the workspace's crates
    (`workspace_crates.read_crates`) and is called only when a crate is
    selected. `sides`, for a pull request, read a file before and after the
    change, and macos is then skipped unless a path needs it."""
    needs, changed = set(), set()
    for path in paths:
        path = path.strip()
        if not path:
            continue
        need = needs_of(path)
        if CRATE in need:
            name = workspace_crates.owner(path, graph())
            if name is None:
                # A folder no crate claims, such as one whose crate was just
                # removed: nothing says what it reaches.
                need = set(EVERYTHING)
            else:
                changed.add(name)
        if sides and changes_macos_code(path, need, *sides):
            need.add(MACOS)
        needs |= need
    selection = resolve(needs, changed, graph)
    if sides and MACOS not in needs:
        selection["macos"] = False
    return selection


def changes_macos_code(path, need, before, after):
    """Whether the change to `path`, which needs `need`, is to code only macOS
    builds or to a dependency from outside the repository. `before` and `after`
    return a file's text on each side of the change, or None where it is not."""
    if path not in WORKSPACE and CRATE not in need:
        return False
    old, new = before(path), after(path)
    if old is None and new is None:
        # Neither side reads as a file, so nothing says what changed.
        return True
    if path in WORKSPACE:
        return macos_code.outside(path, old or "") != macos_code.outside(path, new or "")
    # Before the change too, for code it removes or a `cfg` it takes off.
    return any(macos_code.touches(path, read) for read in (before, after))


def windows_runs_node_tests():
    """Whether Windows runs any of tern-server's tests that need Node: one that
    scripts/windows-test-skips.txt does not leave out by its name."""
    with open(WINDOWS_SKIPS, encoding="utf-8") as file:
        skips = {line.strip() for line in file}
    return any(
        f"binary_id({SERVER}::it) & test(={name})" not in skips for name in WINDOWS_NODE_TESTS
    )


def resolve(needs, changed, graph):
    """The selection that `needs` and the crates in `changed` make."""
    every = EVERY in needs
    if every:
        crates = set(graph())
    elif changed:
        crates = set(workspace_crates.affected(changed, graph()))
    else:
        crates = set()
    windows = set(graph()) if every or WINDOWS in needs else crates
    windows_node = NODE in needs or SERVER in windows
    return {
        "lint": LINT in needs,
        "web": WEB in needs or PAGE in crates,
        "tailnet": TAILNET in needs,
        "wasm": WASM in needs or any(name in crates for name in BROWSER),
        "bridge": BRIDGE in needs or SERVER in crates,
        "node": NODE in needs or SERVER in crates,
        "windows-node": windows_node and windows_runs_node_tests(),
        "macos": bool(crates) or NODE in needs,
        "crates": crates,
        "windows": windows,
    }


def everything(graph):
    return resolve(set(EVERYTHING), set(), graph)


def nothing():
    return resolve(set(), set(), lambda: {})


def packages(names):
    return " ".join(f"-p {name}" for name in sorted(names))


def outputs(selection, crates):
    """The selection as GitHub Actions outputs, in a fixed order. `crates` is
    the graph, read only when the selection holds a crate."""

    def sides(names, prefix=""):
        client = [name for name in names if not is_server(name)]
        server = [name for name in names if is_server(name)]
        lines = []
        for side, members in (("client", client), ("server", server)):
            lines.append((f"{prefix}{side}", packages(members)))
            with_doc = [name for name in members if crates()[name]["lib"]]
            lines.append((f"{prefix}{side}-doc", packages(with_doc)))
        return lines

    flag = lambda value: "true" if value else "false"  # noqa: E731
    return [
        ("lint", flag(selection["lint"])),
        ("web", flag(selection["web"])),
        ("tailnet", flag(selection["tailnet"])),
        ("wasm", flag(selection["wasm"])),
        ("bridge", flag(selection["bridge"])),
        ("web-module", flag(selection["web"] or selection["bridge"])),
        ("macos", flag(selection["macos"])),
        ("node", flag(selection["node"])),
        *sides(selection["crates"]),
        ("windows-node", flag(selection["windows-node"])),
        *sides(selection["windows"], "windows-"),
    ]


def job_names(selection):
    """The ci.yml jobs a selection runs, besides `changes` and `check`. The merge
    queue skips macos all the same, and a pull request's own selection may leave
    it to the push to `main`."""
    client = [name for name in selection["crates"] if not is_server(name)]
    server = [name for name in selection["crates"] if is_server(name)]
    windows_client = [name for name in selection["windows"] if not is_server(name)]
    windows_server = [name for name in selection["windows"] if is_server(name)]
    jobs = [
        ("common-lint", selection["lint"]),
        ("common-web-module", selection["web"] or selection["bridge"]),
        ("common-bridge", selection["bridge"]),
        ("common-web", selection["web"]),
        ("common-web-browser", selection["web"]),
        ("common-tailnet", selection["tailnet"]),
        ("common-wasm", selection["wasm"]),
        ("linux-client-clippy", client),
        ("linux-client-test", client),
        ("linux-server", server or selection["node"]),
        ("macos", selection["macos"]),
        ("windows-client-clippy", windows_client),
        ("windows-client-test", windows_client),
        ("windows-server-clippy", windows_server),
        ("windows-server-test", windows_server or selection["windows-node"]),
    ]
    return [job for job, runs in jobs if runs]


# A line the version bump of Release: Cut changes in Cargo.toml or Cargo.lock.
VERSION_LINE = re.compile(r'([+-])version = "(1\.[0-9]{8}\.(?:0|[1-9][0-9]*))"')


def version_bump_only(paths, diff):
    """Whether a change touches only the workspace's release version: `paths` are
    Cargo.toml and Cargo.lock, and `diff`, their `git diff -U0`, changes only
    `version = "1.YYYYMMDD.N"` lines, every one from the same old version to the
    same new one."""
    if sorted(paths) != ["Cargo.lock", "Cargo.toml"]:
        return False
    old, new, removed, added = set(), set(), 0, 0
    header = False
    for line in diff.splitlines():
        # A file's header runs from `diff --git` to its first hunk, so a changed
        # line that happens to start with `---` is never taken for one.
        if line.startswith("diff --git "):
            header = True
            continue
        if line.startswith("@@"):
            header = False
            continue
        if header or not line.startswith(("+", "-")):
            continue
        match = VERSION_LINE.fullmatch(line)
        if match is None:
            return False
        if match[1] == "-":
            old.add(match[2])
            removed += 1
        else:
            new.add(match[2])
            added += 1
    return len(old) == 1 and len(new) == 1 and old != new and removed == added


def diff_range(event_name, event):
    """The commits whose difference decides the jobs, as `(base, head)`, or None
    when the event runs every job."""
    if event_name == "pull_request":
        # A pull request's checkout is its merge commit, whose first parent is
        # the base it merges into.
        return ("HEAD^1", "HEAD")
    if event_name == "merge_group":
        # `base_sha` is the commit the entry is built on: the entry ahead's, or
        # `main`'s head for the first one. The head holds every pull request
        # ahead too, but this difference is the entry's own pull request alone.
        # That is enough only because the queue merges an entry once it and every
        # one ahead passed (`ALLGREEN`). Under `HEADGREEN` the last entry's run
        # answers for the whole group, so it would have to compare with `main`.
        group = event["merge_group"]
        return (group["base_sha"], group["head_sha"])
    return None


def git(*args, capture=False):
    # Only the job list goes to standard output, which CI appends to its outputs.
    result = subprocess.run(
        ["git", *args], check=True, text=True, stdout=subprocess.PIPE if capture else sys.stderr
    )
    return result.stdout if capture else None


def fetch_missing(commit):
    # CI's checkout is shallow. With two commits it holds an entry's base, the
    # parent of its one squashed commit. One that holds less needs it fetched.
    present = subprocess.run(
        ["git", "cat-file", "-e", f"{commit}^{{commit}}"], stderr=subprocess.DEVNULL
    )
    if present.returncode != 0:
        git("fetch", "--no-tags", "--depth=1", "origin", commit)


def changed_paths(base, head):
    for commit in (base, head):
        fetch_missing(commit)
    # Without `--no-renames`, Git names only where a moved file went, and what it left,
    # such as a crate that still needs it, would not be checked.
    return git("diff", "--name-only", "--no-renames", base, head, capture=True).splitlines()


def reader(commit):
    """Returns what reads a file's text as `commit` has it, or None where it has
    none. It keeps what it read, since the files of a folder share the ones that
    declare their module."""

    @functools.lru_cache(maxsize=None)
    def read(path):
        result = subprocess.run(
            ["git", "cat-file", "blob", f"{commit}:{path}"],
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
        )
        return result.stdout.decode("utf-8", "replace") if result.returncode == 0 else None

    return read


def read_event():
    event_path = os.environ.get("GITHUB_EVENT_PATH")
    if not event_path:
        return {}
    with open(event_path, encoding="utf-8") as file:
        return json.load(file)


def select_for_event(graph):
    event_name = os.environ.get("GITHUB_EVENT_NAME", "")
    event = read_event()
    commits = diff_range(event_name, event)
    if commits is None:
        print(f"{event_name or 'This event'} selects every crate and job", file=sys.stderr)
        return everything(graph)
    paths = changed_paths(*commits)
    print(f"Changed between {commits[0]} and {commits[1]}:", file=sys.stderr)
    for path in paths:
        print(f"  {path}", file=sys.stderr)
    if version_bump_only(paths, version_diff(*commits)):
        print("Only the release version changed; the release workflow tests it on its tag", file=sys.stderr)
        return nothing()
    if event_name == "merge_group":
        selection = select(paths, graph)
        # The queue leaves macos to the push to main, so it does not ask for it here.
        jobs = [job for job in job_names(selection) if job != "macos"]
        return nothing() if jobs and ci_tested.passed(event, jobs) else selection
    selection = select(paths, graph, [reader(commit) for commit in commits])
    if (selection["crates"] or selection["node"]) and not selection["macos"]:
        print("No code only macOS builds changed, so macos runs after merge on main", file=sys.stderr)
    return selection


def version_diff(base, head):
    return git("diff", "-U0", "--no-color", "--no-ext-diff", base, head, "--",
               "Cargo.toml", "Cargo.lock", capture=True)


def graph_reader(root=ROOT):
    """Returns the workspace's crates, read from cargo the first time it is called."""
    crates = None

    def read():
        nonlocal crates
        if crates is None:
            cargo_path.ensure()
            cargo = os.environ.get("CARGO", "cargo")
            crates = workspace_crates.read_crates(workspace_crates.metadata(root, cargo))
        return crates

    return read


def main():
    graph = graph_reader()
    try:
        if sys.argv[1:] == ["--all"]:
            selection = everything(graph)
        elif sys.argv[1:] == ["--event"]:
            selection = select_for_event(graph)
        elif sys.argv[1:]:
            sys.exit("usage: " + __doc__.split("usage: ", 1)[1].rstrip())
        else:
            selection = select(sys.stdin, graph)
        lines = outputs(selection, graph)
    except workspace_crates.Unreadable as problem:
        sys.exit(f"Could not tell which crates the change affects. {problem}")
    print("Jobs: " + (", ".join(job_names(selection)) or "none"), file=sys.stderr)
    for key, value in lines:
        print(f"{key}={value}")


if __name__ == "__main__":
    main()
