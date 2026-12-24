#!/usr/bin/env python3
"""Keeps a built target folder that new worktrees start from.

A clone of the seed (`cp -c`, APFS) takes seconds and almost no space, and the
dependencies in it are already compiled. They stay usable only while what
decides them does, so the seed carries a key of

- Cargo.lock,
- the toolchain: rust-toolchain.toml and the compiler it picks here,
- the profiles: the [profile.*] sections of Cargo.toml,
- the flags in the environment: RUSTFLAGS and its variants, and CARGO_PROFILE_*.

Without an option, it builds the seed from this checkout when the key changed,
with the commands agents run. The new seed is built in an empty folder and then
replaces the old one, since cargo never deletes what it stops using: built in
place, every change would leave the old dependencies' objects in the seed and
in each clone of it. Clones go on from the old seed until then.

  TERN_SEED_DIR     the folder that holds the seed, on the APFS volume the
                    worktrees' target folders are on
  CARGO_TARGET_DIR  where --clone puts the clone (default: this checkout's target)

usage: scripts/seed-target.py [--force]    build the seed, unless it is current
       scripts/seed-target.py --check      say whether it is (exit code 1: it is not)
       scripts/seed-target.py --clone [<target folder>]
"""

import argparse
import contextlib
import ctypes
import hashlib
import json
import os
import re
import shutil
import signal
import subprocess
import sys
import tempfile

try:
    import fcntl
except ImportError:  # Windows
    fcntl = None

# The scripts it imports would leave a __pycache__ in the tree.
sys.dont_write_bytecode = True

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, os.path.join(ROOT, "scripts"))

import cargo_path  # noqa: E402
import cargo_slot  # noqa: E402

LOCKFILE = "Cargo.lock"
# Each is many times what the slowest such command takes, so only a stall reaches it.
BUILD_SECONDS = 60 * 60
OTHER_SECONDS = 10 * 60
HEADER = re.compile(r"\s*\[+\s*([\w-]+)")


class Problem(Exception):
    """What stops the run, said to the person who started it."""


def finish(command, seconds, **options):
    """Runs the command to its end and returns its exit code, its output and its errors.

    Out of time, or when this process is stopped, it ends the command with every
    process it started: cargo's compilers would go on without it.
    """
    try:
        child = subprocess.Popen(command, start_new_session=True, **options)
    except OSError as error:
        raise Problem(f"Could not run {command[0]}: {error.strerror}") from None
    try:
        output, errors = child.communicate(timeout=seconds)
    except BaseException as stop:
        with contextlib.suppress(OSError):  # It just ended.
            if os.name == "nt":  # Windows has no process groups to signal.
                tree = ["taskkill", "/T", "/F", "/PID", str(child.pid)]
                subprocess.run(tree, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            else:
                os.killpg(child.pid, signal.SIGKILL)
        child.wait()
        if isinstance(stop, subprocess.TimeoutExpired):
            raise Problem(
                f"{' '.join(command)} did not end within {seconds} seconds, so it was stopped"
            ) from None
        raise
    return child.returncode, output, errors


# --- The key ----------------------------------------------------------------


def read(path):
    try:
        with open(os.path.join(ROOT, path), encoding="utf-8") as file:
            return file.read()
    except OSError as error:
        raise Problem(f"Could not read {path}: {error.strerror}") from None


def profiles(manifest):
    """The lines of the [profile.*] sections, without comments and blank lines."""
    kept, inside = [], False
    for line in manifest.splitlines():
        header = HEADER.match(line)
        if header:
            inside = header.group(1) == "profile"
        if inside and line.strip() and not line.lstrip().startswith("#"):
            kept.append(line.strip())
    return "\n".join(kept)


def compiler():
    """The compiler's version, which moves under a toolchain file that names only `1.99`."""
    command = [os.environ.get("RUSTC") or "rustc", "-vV"]
    pipe = subprocess.PIPE
    code, version, errors = finish(
        command, OTHER_SECONDS, cwd=ROOT, stdout=pipe, stderr=pipe, text=True
    )
    if code != 0:
        raise Problem(f"{' '.join(command)} failed:\n{errors.strip()}")
    return version


def flags():
    return "\n".join(
        f"{name}={value}"
        for name, value in sorted(os.environ.items())
        if name.endswith("RUSTFLAGS") or name.startswith("CARGO_PROFILE_")
    )


def current_key():
    """A digest of each thing that decides the seed, by the name a person knows it by."""
    parts = {
        LOCKFILE: read(LOCKFILE),
        "the toolchain": read("rust-toolchain.toml") + compiler(),
        "the profiles in Cargo.toml": profiles(read("Cargo.toml")),
        "the compiler flags in the environment": flags(),
    }
    return {name: hashlib.sha256(text.encode()).hexdigest() for name, text in parts.items()}


# --- The seed ---------------------------------------------------------------


class Seed:
    """`seed` in the folder: the target folder and its key, which are replaced as one."""

    def __init__(self, folder):
        self.folder = os.path.abspath(folder)
        self.path = os.path.join(self.folder, "seed")
        self.target = os.path.join(self.path, "target")
        self.next = os.path.join(self.folder, "seed.next")
        self.old = os.path.join(self.folder, "seed.old")

    def key(self):
        """The key the seed was built with, or None when there is no seed."""
        try:
            with open(os.path.join(self.path, "key.json"), encoding="utf-8") as file:
                key = json.load(file)
        except (OSError, ValueError):
            return None
        return key if isinstance(key, dict) and os.path.isdir(self.target) else None

    def changed(self, key):
        """What changed since the seed was built, or None when there is no seed."""
        built = self.key()
        if built is None:
            return None
        return [name for name in {**key, **built} if key.get(name) != built.get(name)]

    @contextlib.contextmanager
    def lock(self, name, mode):
        """Holds a lock the system drops when this process ends, however it ends."""
        with open(os.path.join(self.folder, name), "a") as file:
            fcntl.flock(file, mode)
            yield


def seed_from_environment():
    folder = os.environ.get("TERN_SEED_DIR")
    return Seed(folder) if folder else None


NO_FOLDER = (
    "TERN_SEED_DIR is not set. Set it to a folder for the seed, on the APFS volume that holds "
    "the worktrees' target folders"
)


def why_no_clone(source, destination):
    """Why files in one folder cannot be cloned into the other, or None when they can.

    It clones one, since `cp -c` copies every byte without a word where it cannot clone.
    """
    if sys.platform != "darwin":
        return "only macOS clones folders this way"
    with tempfile.NamedTemporaryFile(dir=source, prefix=".clone-") as file:
        copy = os.path.join(destination, os.path.basename(file.name) + ".copy")
        libc = ctypes.CDLL(None, use_errno=True)
        if libc.clonefile(os.fsencode(file.name), os.fsencode(copy), 0) != 0:
            error = os.strerror(ctypes.get_errno())
            return f"{source} and {destination} are not on one APFS volume ({error})"
        os.unlink(copy)
    return None


def remove(folder):
    if os.path.lexists(folder):
        shutil.rmtree(folder)


# --- Building it ------------------------------------------------------------


def run(command, env):
    print(f"$ {' '.join(command)}", file=sys.stderr, flush=True)
    with cargo_slot.held(command, ROOT) as variables:
        code, _, _ = finish(command, BUILD_SECONDS, cwd=ROOT, env={**env, **variables})
    if code != 0:
        raise Problem(f"{' '.join(command)} failed, so the seed stays as it was.")


def asked(command):
    """What a cargo command that builds nothing answers, or None when it fails."""
    code, answer, _ = finish(
        command, OTHER_SECONDS, cwd=ROOT, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL
    )
    return answer if code == 0 else None


def build_commands():
    """What agents run, so the seed holds the dependencies in each form they are built in.

    Cargo picks a dependency's features from the crates a command names, so the
    workspace's build does not serve `-p <crate>`: each crate is linted alone as
    well, as scripts/verify does. Each one's tests are left out, since their
    binaries would take more room than all the rest.
    """
    cargo = os.environ.get("CARGO") or "cargo"
    metadata = asked([cargo, "metadata", "--no-deps", "--format-version", "1", "--locked"])
    if metadata is None:
        raise Problem("cargo metadata could not read the workspace. Run it to see why.")
    crates = sorted(package["name"] for package in json.loads(metadata)["packages"])
    # Both build the same tests.
    test = ["nextest", "run"] if asked([cargo, "nextest", "--version"]) is not None else ["test"]
    return [
        [cargo, "build", "-p", "tern", "-p", "tern-server", "--locked"],
        [cargo, "clippy", "--workspace", "--all-targets", "--locked"],
        [cargo, *test, "--workspace", "--no-run", "--locked"],
        *([cargo, "clippy", "-p", name, "--all-targets", "--locked"] for name in crates),
    ]


def build(seed, force):
    os.makedirs(seed.folder, exist_ok=True)
    reason = why_no_clone(seed.folder, seed.folder)
    if reason:
        raise Problem(f"A seed in {seed.folder} would be of no use: {reason}.")
    try:
        with seed.lock("build.lock", fcntl.LOCK_EX | fcntl.LOCK_NB):
            build_locked(seed, force)
    except BlockingIOError:
        raise Problem(f"Another run is building the seed in {seed.folder}.") from None


def build_locked(seed, force):
    key = current_key()
    if seed.changed(key) == [] and not force:
        print(f"The seed in {seed.folder} is current.")
        return
    if os.path.lexists(seed.path) and seed.key() is None:
        raise Problem(
            f"{seed.path} is not a seed this script built, so it stays. Delete it or move it "
            "away, or set TERN_SEED_DIR to another folder."
        )
    # A run that was killed leaves these.
    remove(seed.next)
    remove(seed.old)
    try:
        env = {**os.environ, "CARGO_TARGET_DIR": os.path.join(seed.next, "target")}
        for command in build_commands():
            run(command, env)
        if current_key() != key:
            raise Problem(
                "The checkout changed during the build, so the seed stays as it was. "
                "Run this again."
            )
        with open(os.path.join(seed.next, "key.json"), "w", encoding="utf-8") as file:
            json.dump(key, file, indent=2)
        # Waits for the clones that are being made.
        with seed.lock("use.lock", fcntl.LOCK_EX):
            if os.path.lexists(seed.path):
                os.rename(seed.path, seed.old)
            os.rename(seed.next, seed.path)
    finally:
        # What a compiler that is still ending keeps here goes with the next run.
        shutil.rmtree(seed.next, ignore_errors=True)
    remove(seed.old)
    print(f"Built the seed in {seed.folder}.")


# --- Using it ---------------------------------------------------------------


def check(seed):
    changed = seed.changed(current_key())
    if changed is None:
        print(f"There is no seed in {seed.folder}. Build it with scripts/seed-target.py.")
    elif changed:
        print(
            f"The seed in {seed.folder} is stale: {', '.join(changed)} changed. "
            "Rebuild it with scripts/seed-target.py."
        )
    else:
        print(f"The seed in {seed.folder} is current.")
    return changed == []


def copy_tree(source, destination):
    """Clones the folder, whole or not at all, and returns why it did not, or None."""
    partial = f"{destination}.cloning-{os.getpid()}"
    try:
        code, _, _ = finish(["/bin/cp", "-c", "-R", "-p", source, partial], OTHER_SECONDS)
        if code != 0:
            return f"cp could not clone {source}"
        os.rename(partial, destination)
        return None
    except Problem as problem:
        return str(problem)
    finally:
        shutil.rmtree(partial, ignore_errors=True)


def clone(seed, destination):
    destination = os.path.abspath(destination)
    if os.path.isdir(destination) and os.listdir(destination):
        raise Problem(f"{destination} already holds files, so it stays as it is.")
    os.makedirs(destination, exist_ok=True)
    reason = clone_into(seed, destination)
    if reason:
        print(f"{destination} starts empty, so the first build compiles everything: {reason}.")


def clone_into(seed, destination):
    """Fills the empty folder from the seed, or returns why it did not."""
    if seed is None:
        return NO_FOLDER
    if seed.key() is None:
        return f"there is no seed in {seed.folder}. Build it with scripts/seed-target.py"
    reason = why_no_clone(seed.folder, destination)
    if reason:
        return reason
    with seed.lock("use.lock", fcntl.LOCK_SH):
        changed = seed.changed(current_key())
        if changed is None:
            return f"the seed in {seed.folder} is gone"
        # Most dependencies outlive a change of Cargo.lock, and none outlives the others.
        if changed not in ([], [LOCKFILE]):
            return f"the seed is stale ({', '.join(changed)} changed). Run scripts/seed-target.py"
        reason = copy_tree(seed.target, destination)
        if reason:
            return reason
    print(f"Cloned the seed into {destination}.")
    if changed:
        print(
            f"The seed is stale: {LOCKFILE} changed, so the dependencies that differ are compiled "
            "again. Rebuild it with scripts/seed-target.py."
        )
    return None


def main():
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--force", action="store_true", help="build the seed even when it is current")
    mode.add_argument("--check", action="store_true", help="only say whether the seed is current")
    mode.add_argument(
        "--clone",
        nargs="?",
        const=os.environ.get("CARGO_TARGET_DIR") or os.path.join(ROOT, "target"),
        metavar="target folder",
        help="start a target folder from the seed (default: CARGO_TARGET_DIR, or target)",
    )
    options = parser.parse_args()
    # Ends as Ctrl-C does, so what is half made is removed.
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(143))
    seed = seed_from_environment()
    try:
        if options.clone is None and seed is None:
            raise Problem(f"{NO_FOLDER}.")
        cargo_path.ensure()
        if options.clone is not None:
            clone(seed, options.clone)
        elif options.check:
            return 0 if check(seed) else 1
        else:
            build(seed, options.force)
    except Problem as problem:
        sys.exit(str(problem))
    except OSError as error:
        sys.exit(f"seed-target: {error}")
    except KeyboardInterrupt:
        return 130
    return 0


if __name__ == "__main__":
    sys.exit(main())
