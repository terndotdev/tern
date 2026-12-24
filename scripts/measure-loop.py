#!/usr/bin/env python3
"""Times the edit-check-test loop of each crate, for a number before and after a build-speed change.

For each workspace crate it builds what the loop needs, adds a private function
to one of the crate's leaf modules, times these two, and takes the edit back:

  cargo clippy -p <crate> --all-targets --locked -- -D warnings
  cargo nextest run -p <crate> --locked --no-fail-fast --no-tests=pass

Then it does the same to tern-protocol, which nearly every crate uses, and times
`cargo build` of tern and of tern-server: every crate in between, and the link.
Last, it builds both in an empty folder and keeps cargo's --timings report.

Everything runs on a scratch HOME with TERN_KEYCHAIN=off and without the
variables that lead to a person's own accounts, as scripts/verify runs the
tests. Each command waits for a build slot (scripts/cargo-slot) first, and the
wait is not counted. Builds beside it still slow it down, so run it alone.

The table goes to standard output, as Markdown. It, results.json and
timings.html are kept in measure-loop/<time> in the target folder.

  CARGO_TARGET_DIR  the target folder (default: this checkout's target). Another
                    worktree must not share it: its builds would be waited for

usage: scripts/measure-loop.py [--no-timings]    every crate
       scripts/measure-loop.py <crate>...        only these, without the builds of the apps
"""

import argparse
import contextlib
import importlib.machinery
import importlib.util
import json
import os
import platform
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import time

# The scripts it imports would leave a __pycache__ in the tree.
sys.dont_write_bytecode = True

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
SCRIPTS = os.path.join(ROOT, "scripts")
sys.path.insert(0, SCRIPTS)

import cargo_path  # noqa: E402
import cargo_slot  # noqa: E402
import crate_size  # noqa: E402
import workspace_crates  # noqa: E402


def load(name, file):
    loader = importlib.machinery.SourceFileLoader(name, os.path.join(SCRIPTS, file))
    module = importlib.util.module_from_spec(importlib.util.spec_from_loader(name, loader))
    loader.exec_module(module)
    return module


seed_target = load("seed_target", "seed-target.py")
verify = load("verify", "verify")

Problem = seed_target.Problem

APPS = ("tern", "tern-server")
SHARED = "tern-protocol"
# Many times what the slowest command takes, so only a stall reaches it.
COMMAND_SECONDS = 60 * 60

MARK = "tern_measure_loop_edit"
EDIT = f"""
#[allow(dead_code, clippy::items_after_test_module)]
fn {MARK}() -> u32 {{
    453
}}
"""


# --- The edit ---------------------------------------------------------------

# A module in a file of its own, at the top level, with its attributes.
MODULE = re.compile(
    r"^(?P<attributes>(?:#\[[^\n]*\]\s*)*)"
    r"(?:pub\s*(?:\([^)]*\)\s*)?)?mod\s+(?:r#)?(?P<name>\w+)\s*;",
    re.MULTILINE,
)


def leaf_module(root):
    """The largest file of the crate at `root` that declares no module in another file.

    It follows the modules from `root`, a lib.rs or main.rs, and leaves out those
    with a `cfg` or a `path`: an edit to a file this build does not compile
    would time nothing.
    """
    leaves, waiting = [], [root]
    while waiting:
        path = waiting.pop()
        with open(path, encoding="utf-8") as file:
            source = file.read()
        code = crate_size.blank(source)
        if path != root and "#![cfg(" in code:
            continue
        folder, name = os.path.split(path)
        inside = folder if path == root else os.path.join(folder, name.removesuffix(".rs"))
        modules = list(MODULE.finditer(code))
        if not modules:
            leaves.append((len(source.splitlines()), path))
        for module in modules:
            if not re.search(r"#\[(cfg|path)\b", module.group("attributes")):
                waiting.append(os.path.join(inside, module.group("name") + ".rs"))
    # A crate whose only modules are left out has its root.
    return max(leaves, default=(0, root))[1]


@contextlib.contextmanager
def edited(path):
    """Keeps the function at the end of the file, and takes it back however the run ends."""
    shown = os.path.relpath(path, ROOT)
    with open(path, "rb") as file:
        before = file.read()
    if MARK.encode() in before:
        raise Problem(f"{shown} still holds {MARK} from a run that was killed. Remove it first.")
    after = before + EDIT.encode()
    try:
        write(path, after)
        yield
    finally:
        with open(path, "rb") as file:
            now = file.read()
        if now not in (after, before):
            raise Problem(f"{shown} changed during the run, so it stays. Remove {MARK} from it.")
        # It keeps the new time: with its old one, cargo would take what it
        # built from the edit for current.
        write(path, before)


def write(path, content):
    with open(path, "wb") as file:
        file.write(content)


# --- The commands -----------------------------------------------------------


@contextlib.contextmanager
def scratch(prefix, parent=None):
    """An empty folder for as long as the run needs it. What a process still writes in it stays."""
    folder = tempfile.mkdtemp(prefix=prefix, dir=parent)
    try:
        yield folder
    finally:
        shutil.rmtree(folder, ignore_errors=True)


def run(command, env):
    """Runs the command in a build slot and times it without the wait, whether it passes or not."""
    print(f"$ {' '.join(command)}", file=sys.stderr, flush=True)
    with cargo_slot.held(command, ROOT) as variables:
        start = time.monotonic()
        code, _, _ = seed_target.finish(
            command, COMMAND_SECONDS, cwd=ROOT, env={**env, **variables}, stdout=sys.stderr
        )
        return {"seconds": round(time.monotonic() - start, 1), "passed": code == 0}


def after_edit(path, steps, env):
    """Times each `(name, command)` after one edit, once its `(command)` ran without it."""
    for _, warm, _ in steps:
        if not run(warm, env)["passed"]:
            print(f"{' '.join(warm)} failed, so nothing is timed here.", file=sys.stderr)
            return {name: {"seconds": None, "passed": False} for name, _, _ in steps}
    with edited(path):
        return {name: run(command, env) for name, _, command in steps}


def crate_steps(cargo, name):
    clippy = [cargo, "clippy", "-p", name, "--all-targets", "--locked", "--", "-D", "warnings"]
    test = [cargo, "nextest", "run", "-p", name, "--locked"]
    return [
        ("clippy", clippy, clippy),
        ("test", [*test, "--no-run"], [*test, "--no-fail-fast", "--no-tests=pass"]),
    ]


def keep_timings(cargo, target, folder, env):
    """Builds the apps in an empty folder, and keeps the report as timings.html."""
    packages = [part for app in APPS for part in ("-p", app)]
    with scratch("measure-loop-clean-", target) as clean:
        result = run(
            [cargo, "build", "--timings", *packages, "--locked"],
            {**env, "CARGO_TARGET_DIR": clean},
        )
        if result["passed"]:
            report = os.path.join(clean, "cargo-timings", "cargo-timing.html")
            shutil.copyfile(report, os.path.join(folder, "timings.html"))
    return result


# --- The workspace ----------------------------------------------------------


def answer(command, folder=ROOT):
    pipe = subprocess.PIPE
    code, output, errors = seed_target.finish(
        command, COMMAND_SECONDS, cwd=folder, stdout=pipe, stderr=pipe, text=True
    )
    if code != 0:
        raise Problem(f"{' '.join(command)} failed:\n{errors.strip()}")
    return output.strip()


def roots(metadata):
    """Each crate's lib.rs, or its main.rs when it has no library."""
    found = {}
    for package in metadata["packages"]:
        sources = {kind: t["src_path"] for t in reversed(package["targets"]) for kind in t["kind"]}
        found[package["name"]] = next(
            sources[kind] for kind in ("lib", "rlib", "proc-macro", "bin") if kind in sources
        )
    return found


def users_first(names, crates):
    """The crates with a crate before those it uses.

    Taking an edit back makes cargo build the crate's users again, so this way
    they are done by then.
    """
    return sorted(names, key=lambda name: (len(workspace_crates.users_of([name], crates)), name))


def machine():
    processor = platform.processor() or platform.machine()
    if sys.platform == "darwin":
        processor = answer(["/usr/sbin/sysctl", "-n", "machdep.cpu.brand_string"])
    jobs = os.environ.get("CARGO_BUILD_JOBS")
    if not jobs and cargo_slot.slot_count(os.environ) and not os.environ.get(cargo_slot.HOLDING):
        jobs = cargo_slot.build_jobs(cargo_slot.performance_cores())
    return {
        "processor": processor,
        "cores": os.cpu_count(),
        "system": f"{platform.system()} {platform.release()}",
        "build jobs": int(jobs) if jobs else os.cpu_count(),
        "rustc": answer([os.environ.get("RUSTC") or "rustc", "--version"]),
        "compiler flags": seed_target.flags(),
    }


# --- The report -------------------------------------------------------------


def cell(result):
    if result["seconds"] is None:
        return "failed"
    return f"{result['seconds']:.1f}" + ("" if result["passed"] else " (failed)")


def table(report):
    on = report["machine"]
    lines = [
        f"Commit {report['commit']}, {on['processor']}, {on['system']}, {on['rustc']}, "
        f"{on['build jobs']} build jobs. Seconds.",
        "",
        "| Crate | Edited file | clippy | nextest |",
        "| --- | --- | ---: | ---: |",
    ]
    for name, crate in sorted(report["crates"].items()):
        lines.append(
            f"| {name} | `{crate['edited']}` | {cell(crate['clippy'])} | {cell(crate['test'])} |"
        )
    if report["builds"]:
        lines += ["", "| Build | Seconds |", "| --- | ---: |"]
        lines += [f"| {name} | {cell(result)} |" for name, result in report["builds"].items()]
    return "\n".join(lines) + "\n"


def save(report, folder):
    # After each crate, so a run that is stopped keeps what it measured.
    with open(os.path.join(folder, "results.json"), "w", encoding="utf-8") as file:
        json.dump(report, file, indent=2)
    with open(os.path.join(folder, "table.md"), "w", encoding="utf-8") as file:
        file.write(table(report))


def all_passed(report):
    results = [crate[step] for crate in report["crates"].values() for step in ("clippy", "test")]
    return all(result["passed"] for result in [*results, *report["builds"].values()])


def measure(only, timings):
    cargo = os.environ.get("CARGO") or "cargo"
    if seed_target.asked([cargo, "nextest", "--version"]) is None:
        raise Problem("cargo-nextest is missing. Install it: cargo install cargo-nextest --locked")
    metadata = json.loads(
        answer([cargo, "metadata", "--no-deps", "--format-version", "1", "--locked"])
    )
    crates, sources = workspace_crates.read_crates(metadata), roots(metadata)
    unknown = sorted(set(only) - set(crates))
    if unknown:
        raise Problem(f"No crate of this workspace is named {', '.join(unknown)}.")

    started = time.strftime("%Y-%m-%dT%H%M%S")
    target = metadata["target_directory"]
    folder = os.path.join(target, "measure-loop", started)
    os.makedirs(folder)
    report = {
        "started": started,
        "commit": answer(["git", "describe", "--always", "--dirty", "--exclude", "*"]),
        "machine": machine(),
        "crates": {},
        "builds": {},
    }
    with scratch("tern-measure-") as home:
        env = verify.test_environment(home)
        names = users_first(set(only) or crates, crates)
        for number, name in enumerate(names, 1):
            print(f"\n[{number}/{len(names)}] {name}", file=sys.stderr, flush=True)
            path = leaf_module(sources[name])
            results = after_edit(path, crate_steps(cargo, name), env)
            report["crates"][name] = {"edited": os.path.relpath(path, ROOT), **results}
            save(report, folder)
        if not only:
            path = leaf_module(sources[SHARED])
            for app in APPS:
                build = [cargo, "build", "-p", app, "--locked"]
                title = f"{app}, after an edit to {SHARED}"
                report["builds"].update(after_edit(path, [(title, build, build)], env))
                save(report, folder)
            if timings:
                title = f"{' and '.join(APPS)}, from an empty folder"
                report["builds"][title] = keep_timings(cargo, target, folder, env)
                save(report, folder)
    return report, folder


def main():
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("crates", nargs="*", metavar="crate", help="measure only these crates")
    parser.add_argument(
        "--no-timings", action="store_true", help="leave out the build from an empty folder"
    )
    options = parser.parse_args()
    # Ends as Ctrl-C does, so the edit is taken back.
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(143))
    try:
        cargo_path.ensure()
        report, folder = measure(options.crates, not options.no_timings)
    except (Problem, verify.Problem) as problem:
        sys.exit(str(problem))
    except OSError as error:
        sys.exit(f"measure-loop: {error}")
    except KeyboardInterrupt:
        return 130
    print(table(report), end="")
    print(f"\nKept in {folder}", file=sys.stderr)
    if not all_passed(report):
        print("Some commands failed, so their numbers do not count.", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
