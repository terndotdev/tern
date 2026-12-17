"""Caps how many cargo builds run on this machine at once, across worktrees.

Each cargo uses every core, and GPUI, the tree-sitter grammars and bundled
SQLite take a lot of memory per rustc, so builds of several worktrees at once
swap and all slow down. A build takes a slot first: a lock on a file every
worktree shares. The system drops the lock when the process that holds it ends,
however it ends, so a killed run leaves nothing to clean up.

  TERN_CARGO_SLOTS      how many builds run at once (default: 2); 0 sets no limit
  TERN_CARGO_SLOTS_DIR  where the lock files are, which the tests change
  CARGO_BUILD_JOBS      kept when set; otherwise about 60% of the performance cores

usage: import cargo_slot
       with cargo_slot.held(command, folder) as variables: run the command with them
scripts/cargo-slot is the same for the command line.
"""

import contextlib
import json
import os
import subprocess
import sys
import time

try:
    import fcntl
    import pwd
except ImportError:  # Windows
    fcntl = pwd = None

DEFAULT_SLOTS = 2
JOBS_SHARE = 0.6
POLL_SECONDS = 0.2
# Another run's turn at the files takes no time, so only a longer wait is told.
TELL_AFTER_SECONDS = 1
# Set for the command that holds a slot, so a build it starts takes no second
# one: with every slot taken by such commands, none would ever go on.
HOLDING = "TERN_CARGO_SLOT_HELD"


def slot_count(env):
    value = env.get("TERN_CARGO_SLOTS", "").strip()
    if not value:
        return DEFAULT_SLOTS
    if not (value.isascii() and value.isdigit()):
        sys.exit(
            f"TERN_CARGO_SLOTS is {value!r}. Set it to how many cargo builds may run at once, "
            "such as 2, or to 0 for no limit."
        )
    return int(value)


def slots_folder(env):
    """The folder every worktree shares. It comes from the account, not $HOME,
    since a test run on a scratch HOME still shares the machine."""
    if env.get("TERN_CARGO_SLOTS_DIR"):
        return env["TERN_CARGO_SLOTS_DIR"]
    caches = ("Library", "Caches") if sys.platform == "darwin" else (".cache",)
    return os.path.join(pwd.getpwuid(os.getuid()).pw_dir, *caches, "tern", "cargo-slots")


def performance_cores():
    """The performance cores, or every core where the system does not tell them apart."""
    if sys.platform == "darwin":
        for name in ("hw.perflevel0.physicalcpu", "hw.physicalcpu"):
            try:
                found = subprocess.run(
                    ["/usr/sbin/sysctl", "-n", name],
                    stdout=subprocess.PIPE,
                    stderr=subprocess.DEVNULL,
                )
                return int(found.stdout)
            except (OSError, ValueError):
                continue
    return os.cpu_count() or 1


def build_jobs(cores):
    return max(1, round(cores * JOBS_SHARE))


def worktree(folder):
    """The worktree that holds `folder`, or `folder` itself outside one."""
    folder = os.path.abspath(folder)
    parent = folder
    while not os.path.exists(os.path.join(parent, ".git")):
        if parent == os.path.dirname(parent):
            return folder
        parent = os.path.dirname(parent)
    return parent


def try_lock(file):
    try:
        fcntl.flock(file, fcntl.LOCK_EX | fcntl.LOCK_NB)
        return True
    except BlockingIOError:
        return False


def write_holder(file, holder):
    """Says who holds the slot. The lock is what counts, so a full disk stops nothing."""
    with contextlib.suppress(OSError):
        os.ftruncate(file, 0)
        os.pwrite(file, json.dumps(holder).encode() if holder else b"", 0)


def one_line(command):
    text = " ".join(" ".join(command).split())
    return text if len(text) <= 200 else text[:199] + "…"


def describe(file):
    """Who holds the slot, which can change or be half written while this reads it."""
    try:
        holder = json.loads(os.pread(file, 1 << 20, 0))
        return f"{holder['worktree']}: {holder['command']} (pid {holder['pid']})"
    except (OSError, ValueError, KeyError, TypeError):
        return "a run that just started or ended"


def take(files, queue):
    """The slot it got, as its file, once one is free.

    Whoever waits holds the queue's lock, so a run that takes slot after slot,
    as scripts/verify does, cannot keep getting ahead of it.
    """
    start, told, first = time.monotonic(), False, False
    while True:
        first = first or try_lock(queue)
        if first:
            for file in files:
                if try_lock(file):
                    if told:
                        print("cargo-slot: got a slot", file=sys.stderr, flush=True)
                    return file
        if not told and time.monotonic() - start >= TELL_AFTER_SECONDS:
            told = True
            lines = [f"cargo-slot: waiting for one of {len(files)} slots, held by"]
            lines += [f"  {describe(file)}" for file in files]
            print("\n".join(lines), file=sys.stderr, flush=True)
        time.sleep(POLL_SECONDS)


@contextlib.contextmanager
def held(command, folder, env=None):
    """Holds a slot for `command`, run in `folder`, and gives the variables to run it with."""
    env = os.environ if env is None else env
    count = slot_count(env)
    if count == 0 or env.get(HOLDING):
        yield {}
        return
    variables = {HOLDING: "1"}
    if not env.get("CARGO_BUILD_JOBS"):
        variables["CARGO_BUILD_JOBS"] = str(build_jobs(performance_cores()))
    if fcntl is None:
        print("cargo-slot: this system has no file locks, so it sets no limit", file=sys.stderr)
        yield variables
        return

    with contextlib.ExitStack() as opened:

        def lock_file(name):
            # Python keeps it from the command, whose leftover processes would hold the lock.
            file = os.open(os.path.join(slots, name), os.O_RDWR | os.O_CREAT, 0o600)
            opened.callback(os.close, file)
            return file

        slots = slots_folder(env)
        slot = None
        try:
            os.makedirs(slots, exist_ok=True)
            files = [lock_file(f"slot-{number}") for number in range(1, count + 1)]
            queue = lock_file("queue")
            slot = take(files, queue)
            fcntl.flock(queue, fcntl.LOCK_UN)
        except OSError as error:
            # A sandbox may keep an agent out of the folder. The build matters more.
            print(
                f"cargo-slot: could not use {slots} ({error.strerror}), so this build runs "
                "without a slot",
                file=sys.stderr,
            )
        if slot is not None:
            holder = {"pid": os.getpid(), "worktree": worktree(folder)}
            write_holder(slot, {**holder, "command": one_line(command)})
            opened.callback(write_holder, slot, None)
        yield variables
