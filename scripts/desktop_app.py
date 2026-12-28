"""One launch of tern for scripts/benchmark-desktop.py: when it reached each milestone,
how much memory it holds, and its end with every process it started.

tern says what it does in its frame log (crates/app/src/perf.rs), and opens a thread
when asked on standard input. A time here is taken as a line of that log arrives, in
nanoseconds since just before the process was started, so it holds what happens before
tern's own first line too.
"""

import collections
import contextlib
import glob
import os
import re
import signal
import statistics
import subprocess
import sys
import threading
import time

import benchmark
import desktop_profile

# Each is many times what the slowest runner takes, so only a stall reaches it.
MILESTONE_SECONDS = 120
STOP_SECONDS = 20
OTHER_SECONDS = 30

MARK = r"tern-mark [\d.]+ "
FRAME = re.compile(r"tern-frame ")
FIRST_FRAME = re.compile(MARK + "first frame$")
# A build from before #1213 does not say how many.
THREAD_LIST = re.compile(MARK + r"sidebar filled(?:, (\d+) threads)?$")
TAKES_REQUESTS = re.compile(MARK + "takes requests$")
CLOSED = re.compile(MARK + "asked to close$")
SNAPSHOT = re.compile(MARK + r"thread snapshot, (\d+) rows$")

LOG_LINES = 15

START_MENU = ("Microsoft", "Windows", "Start Menu", "Programs")

# Whose memory is told apart: tern's, its server's, that of what else runs under them,
# such as the Claude adapter, and the sum of all.
PARTS = ("app", "server", "helpers", "all")


class Unsupported(Exception):
    """What a build from before a request cannot do."""


class Processes:
    """Reads the memory of a process and those it started, with the program
    crates/process-memory/examples/process_tree.rs."""

    def __init__(self, program):
        self.program = program
        self.measure = None

    def read(self, root, readings=1, between=0):
        """`readings` of them, `between` milliseconds apart, each `{id: (bytes, name)}`.
        None when `root` does not run."""
        command = [*self.program, str(root), str(readings), str(between)]
        try:
            result = subprocess.run(
                command,
                stdin=subprocess.DEVNULL,
                capture_output=True,
                encoding="utf-8",
                errors="replace",
                timeout=OTHER_SECONDS + readings * between / 1000,
            )
        except (OSError, subprocess.TimeoutExpired) as error:
            raise benchmark.Invalid(f"could not read tern's processes: {error}") from None
        if result.returncode != 0:
            if result.stderr.startswith("no process"):
                return []
            raise benchmark.Invalid(f"could not read tern's processes: {result.stderr.strip()}")
        header, _, body = result.stdout.partition("\n")
        self.measure = header.split("\t")[1]
        found = []
        for reading in body.strip().split("\n\n"):
            lines = [line.split("\t") for line in reading.splitlines()]
            found.append({int(pid): (int(size), name) for pid, size, name in lines})
        return found


class App:
    """A tern that runs. Leaving its `with` block ends it, however it went."""

    def __init__(self, program, profile, processes):
        self.processes = processes
        self.started_too = {}
        self.lines = []
        self.changed = threading.Condition()
        self.closed = False
        started = time.perf_counter_ns()
        try:
            self.child = subprocess.Popen(
                [program],
                cwd=profile.home,
                env=profile.env,
                stdin=subprocess.PIPE,
                stdout=subprocess.PIPE,
                stderr=subprocess.STDOUT,
            )
        except OSError as error:
            raise benchmark.Invalid(f"could not start {program}: {error}") from None
        self.reader = threading.Thread(target=self.follow, args=(started,), daemon=True)
        self.reader.start()

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.kill()

    def follow(self, started):
        with self.child.stdout as output:
            for line in output:
                now = time.perf_counter_ns() - started
                with self.changed:
                    self.lines.append((now, line.decode("utf-8", "replace").rstrip()))
                    self.changed.notify_all()
        with self.changed:
            self.closed = True
            self.changed.notify_all()

    # --- What it says ---

    def wait(self, what, pattern, after=0):
        """The first line from `after` on that `pattern` matches, as the index of the next
        one, the time it came and the match."""
        deadline = time.monotonic() + MILESTONE_SECONDS
        index, last_look = after, False
        with self.changed:
            while True:
                for index in range(index, len(self.lines)):
                    at, text = self.lines[index]
                    found = pattern.match(text)
                    if found:
                        return index + 1, at, found
                index = len(self.lines)
                if self.closed or last_look:
                    raise self.failed(f"it ended ({self.child.poll()}) before it showed {what}")
                left = deadline - time.monotonic()
                if left <= 0:
                    raise self.failed(f"it did not show {what} in {MILESTONE_SECONDS} seconds")
                # What it printed last may still be on its way when it is gone already.
                last_look = self.child.poll() is not None
                self.changed.wait(min(left, 1))

    def failed(self, why):
        said = [text for _, text in self.lines if not FRAME.match(text)][-LOG_LINES:]
        return benchmark.Invalid(f"tern failed: {why}. It printed last: {' / '.join(said) or '-'}")

    def first_frame(self):
        """When the first frame was drawn, right before it goes to the screen."""
        return self.wait("a frame", FIRST_FRAME)[1]

    def thread_list(self, threads):
        """When the first frame with the server's threads was drawn, which are `threads`."""
        after, _, found = self.wait("the thread list", THREAD_LIST)
        if found.group(1) not in (None, str(threads)):
            raise benchmark.Invalid(f"tern listed {found.group(1)} threads, not {threads}")
        return self.wait("a frame with the thread list", FRAME, after)[1]

    def open(self, thread):
        """Opens the thread, and says when the first frame with it was drawn and how many
        rows of conversation it has."""
        after, _, found = self.wait("the thread", SNAPSHOT, self.ask(f"open {thread}"))
        rows = int(found.group(1))
        if rows < desktop_profile.LEAST_ROWS:
            raise benchmark.Invalid(
                f"tern showed {rows} rows of the thread, fewer than {desktop_profile.LEAST_ROWS}"
            )
        return self.wait("a frame with the thread", FRAME, after)[1], rows

    def close(self):
        """Goes back to the start screen."""
        after = self.wait("the start screen", CLOSED, self.ask("close"))[0]
        self.wait("a frame with the start screen", FRAME, after)

    def ask(self, request):
        """Sends the request, and says from which line on its answer comes."""
        with self.changed:
            after = len(self.lines)
            if not any(TAKES_REQUESTS.match(text) for _, text in self.lines):
                raise Unsupported(
                    "this build opens no thread when asked, as every one from before #1213"
                )
        try:
            self.child.stdin.write(f"{request}\n".encode())
            self.child.stdin.flush()
        except OSError as error:
            raise self.failed(f"it took no request: {error}") from None
        return after

    # --- Its processes ---

    def look(self, readings=1, between=0):
        """Its processes as `Processes.read` gives them, with tern-server among them."""
        found = self.processes.read(self.child.pid, readings, between)
        for reading in found:
            self.started_too.update({pid: name for pid, (_, name) in reading.items()})
        self.started_too.pop(self.child.pid, None)
        if not found:
            raise self.failed("it ended while its processes were read")
        if not any(map(is_server, self.started_too.values())):
            raise self.failed("no tern-server runs under it")
        return found

    def memory(self, readings, between):
        """The median bytes of each of PARTS. A reading taken as a process ended does not
        count."""
        whole = []
        for reading in self.look(readings, between):
            if any(size == 0 for size, _ in reading.values()):
                continue
            sums = collections.Counter()
            for pid, (size, name) in reading.items():
                app = pid == self.child.pid
                sums["app" if app else "server" if is_server(name) else "helpers"] += size
                sums["all"] += size
            whole.append(sums)
        if len(whole) <= readings / 2:
            raise benchmark.Invalid(
                f"the memory of tern's processes could be read {len(whole)} of {readings} times"
            )
        found = {part: statistics.median(sums[part] for sums in whole) for part in PARTS}
        # Nothing but the two may run, or only for some of the readings.
        return {part: size for part, size in found.items() if size > 0}

    def stop(self):
        """Asks tern to end, and waits for all it started to end too."""
        self.look()
        if os.name == "nt":
            run_quietly(["taskkill", "/PID", str(self.child.pid)])  # Closes its window.
        else:
            self.child.terminate()
        deadline = time.monotonic() + STOP_SECONDS
        try:
            self.child.wait(STOP_SECONDS)
        except subprocess.TimeoutExpired:
            raise self.failed(f"it did not end in {STOP_SECONDS} seconds") from None
        for pid, name in list(self.started_too.items()):
            while self.runs(pid, name):
                if time.monotonic() >= deadline:
                    raise self.failed(f"its {name} still ran {STOP_SECONDS} seconds after it ended")
                time.sleep(0.05)
            del self.started_too[pid]

    def kill(self):
        """Ends what still runs. After `stop` nothing does."""
        if self.child.poll() is None:
            with contextlib.suppress(benchmark.Invalid):
                self.look()
        self.child.kill()
        self.child.wait()
        if os.name == "nt":
            remove_shortcut(self.child.pid)
        for pid, name in self.started_too.items():
            with contextlib.suppress(benchmark.Invalid, OSError):  # It ended by itself.
                if self.runs(pid, name):
                    os.kill(pid, getattr(signal, "SIGKILL", signal.SIGTERM))
        with contextlib.suppress(OSError):
            self.child.stdin.close()
        self.reader.join(STOP_SECONDS)

    def runs(self, pid, name):
        """Whether the process it started still runs. The system may have given its id to
        another program since."""
        return [reading[pid][1] for reading in self.processes.read(pid)] == [name]


def remove_shortcut(pid):
    """Removes what a tern that is not installed keeps in the person's Start menu for its
    notifications while it runs (crates/notifications-view/src/windows/identity.rs), and
    takes away itself only when it ends well."""
    menu = os.path.join(os.environ.get("APPDATA", ""), *START_MENU)
    for folder in glob.glob(os.path.join(glob.escape(menu), f"tern - Portable ({pid}-*)")):
        try:
            with contextlib.suppress(FileNotFoundError):
                os.remove(os.path.join(folder, "tern.lnk"))
            os.rmdir(folder)
        except OSError as error:
            print(f"Could not remove {folder}: {error}. Delete it by hand.", file=sys.stderr)


def is_server(name):
    return name.startswith("tern-server")


def run_quietly(command):
    with contextlib.suppress(OSError, subprocess.TimeoutExpired):
        subprocess.run(command, capture_output=True, timeout=OTHER_SECONDS)
