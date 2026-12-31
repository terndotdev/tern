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
import functools
import json
import os
import subprocess
import sys
import time

if sys.platform == "win32":
    import ctypes
    import msvcrt
    from ctypes import wintypes
else:
    import fcntl
    import pwd

DEFAULT_SLOTS = 2
JOBS_SHARE = 0.6
POLL_SECONDS = 0.2
# Another run's turn at the files takes no time, so only a longer wait is told.
TELL_AFTER_SECONDS = 1
# Set for the command that holds a slot, so a build it starts takes no second
# one: with every slot taken by such commands, none would ever go on.
HOLDING = "TERN_CARGO_SLOT_HELD"

# What each system does in a way of its own: the lock on a file, the account's
# folder, and what becomes of the command when this process is killed. The rest
# of the module is the same everywhere.
if sys.platform == "win32":
    # Windows lets nobody else read a locked byte, so the lock is on one far
    # behind the text that names the holder. The file does not grow to hold it.
    LOCKED_BYTE = 1 << 30
    KILL_ON_JOB_CLOSE = 0x2000
    EXTENDED_LIMIT_INFORMATION = 9
    # What GetCurrentProcessToken, which is only in the C headers, returns.
    OWN_TOKEN = wintypes.HANDLE(-4)

    kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel32.GetCurrentProcess.restype = wintypes.HANDLE
    kernel32.CreateJobObjectW.argtypes = [ctypes.c_void_p, wintypes.LPCWSTR]
    kernel32.CreateJobObjectW.restype = wintypes.HANDLE
    kernel32.AssignProcessToJobObject.argtypes = [wintypes.HANDLE, wintypes.HANDLE]
    kernel32.SetInformationJobObject.argtypes = [
        wintypes.HANDLE,
        ctypes.c_int,
        ctypes.c_void_p,
        wintypes.DWORD,
    ]
    userenv = ctypes.WinDLL("userenv", use_last_error=True)
    userenv.GetUserProfileDirectoryW.argtypes = [
        wintypes.HANDLE,
        wintypes.LPWSTR,
        ctypes.POINTER(wintypes.DWORD),
    ]

    class JobLimits(ctypes.Structure):
        """JOBOBJECT_EXTENDED_LIMIT_INFORMATION, with the structures in it laid out flat."""

        _fields_ = [
            ("PerProcessUserTimeLimit", ctypes.c_int64),
            ("PerJobUserTimeLimit", ctypes.c_int64),
            ("LimitFlags", wintypes.DWORD),
            ("MinimumWorkingSetSize", ctypes.c_size_t),
            ("MaximumWorkingSetSize", ctypes.c_size_t),
            ("ActiveProcessLimit", wintypes.DWORD),
            ("Affinity", ctypes.c_size_t),
            ("PriorityClass", wintypes.DWORD),
            ("SchedulingClass", wintypes.DWORD),
            ("IoInfo", ctypes.c_uint64 * 6),
            ("ProcessMemoryLimit", ctypes.c_size_t),
            ("JobMemoryLimit", ctypes.c_size_t),
            ("PeakProcessMemoryUsed", ctypes.c_size_t),
            ("PeakJobMemoryUsed", ctypes.c_size_t),
        ]

    def succeeded(result):
        if not result:
            raise ctypes.WinError(ctypes.get_last_error())
        return result

    def try_lock(file):
        os.lseek(file, LOCKED_BYTE, os.SEEK_SET)
        try:
            msvcrt.locking(file, msvcrt.LK_NBLCK, 1)
            return True
        except PermissionError:
            return False

    def unlock(file):
        os.lseek(file, LOCKED_BYTE, os.SEEK_SET)
        msvcrt.locking(file, msvcrt.LK_UNLCK, 1)

    def account_folder():
        """The account's own folder, also when USERPROFILE names another."""
        size = wintypes.DWORD(0)
        # Without a buffer it fails and says how long the path is.
        userenv.GetUserProfileDirectoryW(OWN_TOKEN, None, ctypes.byref(size))
        path = ctypes.create_unicode_buffer(size.value)
        succeeded(userenv.GetUserProfileDirectoryW(OWN_TOKEN, path, ctypes.byref(size)))
        return path.value

    @functools.lru_cache(maxsize=None)
    def own_job():
        """A job object with this process in it, and so all that it starts from now on.

        A process cannot leave a job, so there is one for all its builds: one for
        each would nest them. Nothing closes the handle but the end of the process.
        """
        job = succeeded(kernel32.CreateJobObjectW(None, None))
        succeeded(kernel32.AssignProcessToJobObject(job, kernel32.GetCurrentProcess()))
        return job

    def limit(job, flags):
        limits = JobLimits(LimitFlags=flags)
        succeeded(
            kernel32.SetInformationJobObject(
                job, EXTENDED_LIMIT_INFORMATION, ctypes.byref(limits), ctypes.sizeof(limits)
            )
        )

    @contextlib.contextmanager
    def command_ends_with_this_process():
        """Has Windows end what this process starts once it is killed.

        A terminal or an agent often kills this process alone, and the build
        would go on with its slot free. Afterwards the limit is off again, so
        what the command left running on purpose goes on.

        No process may leave the job. With JOB_OBJECT_LIMIT_BREAKAWAY_OK, which
        allows it, Git Bash would start every program of a script outside.
        """
        job = own_job()
        limit(job, KILL_ON_JOB_CLOSE)
        try:
            yield
        finally:
            limit(job, 0)

else:

    def try_lock(file):
        try:
            fcntl.flock(file, fcntl.LOCK_EX | fcntl.LOCK_NB)
            return True
        except BlockingIOError:
            return False

    def unlock(file):
        fcntl.flock(file, fcntl.LOCK_UN)

    def account_folder():
        """The account's own folder, also when HOME names another."""
        return pwd.getpwuid(os.getuid()).pw_dir

    # Whoever kills a run here kills its process group, which holds the command too.
    command_ends_with_this_process = contextlib.nullcontext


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
    since a test run on a scratch HOME still shares the machine. On Windows it is
    not in %LOCALAPPDATA%\\tern, which a person deletes to start tern over."""
    if env.get("TERN_CARGO_SLOTS_DIR"):
        return env["TERN_CARGO_SLOTS_DIR"]
    caches = ("Library", "Caches") if sys.platform == "darwin" else (".cache",)
    return os.path.join(account_folder(), *caches, "tern", "cargo-slots")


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


def write_holder(file, holder):
    """Says who holds the slot. The lock is what counts, so a full disk stops nothing."""
    with contextlib.suppress(OSError):
        os.ftruncate(file, 0)
        os.lseek(file, 0, os.SEEK_SET)
        os.write(file, json.dumps(holder).encode() if holder else b"")


def one_line(command):
    text = " ".join(" ".join(command).split())
    return text if len(text) <= 200 else text[:199] + "…"


def describe(file):
    """Who holds the slot, which can change or be half written while this reads it."""
    try:
        os.lseek(file, 0, os.SEEK_SET)
        holder = json.loads(os.read(file, 1 << 20))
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

    with contextlib.ExitStack() as opened:

        def lock_file(name):
            # Python keeps it from the command, whose leftover processes would hold the lock.
            file = os.open(os.path.join(slots, name), os.O_RDWR | os.O_CREAT, 0o600)
            opened.callback(os.close, file)
            return file

        slots, slot = "the folder of the locks", None
        try:
            slots = slots_folder(env)
            os.makedirs(slots, exist_ok=True)
            files = [lock_file(f"slot-{number}") for number in range(1, count + 1)]
            queue = lock_file("queue")
            slot = take(files, queue)
            unlock(queue)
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
            try:
                opened.enter_context(command_ends_with_this_process())
            except OSError as error:
                print(
                    f"cargo-slot: could not tie the build to this run ({error.strerror}), so if "
                    "this run is killed, the build goes on without a slot",
                    file=sys.stderr,
                )
        yield variables
