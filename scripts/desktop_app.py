"""One launch of tern for scripts/benchmark-desktop.py: when it reached each milestone,
how much memory it holds, and its end with every process it started.

tern says what it does in its frame log (crates/app/src/perf.rs), and opens a thread
and scrolls it when asked on standard input. A time since the start is taken as a line
of that log arrives, in nanoseconds since just before the process was started, so it
holds what happens before tern's own first line too. What a thread takes to open and a
frame to draw is as tern timed it, in milliseconds.
"""

import collections
import contextlib
import json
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
# All that one launch does, of which the most is some 1,500 frames, each drawn in software.
LAUNCH_SECONDS = 10 * 60
STOP_SECONDS = 20
OTHER_SECONDS = 30

MARK = r"tern-mark ([\d.]+) "
FRAME = re.compile(r"tern-frame ([\d.]+) ")
FIRST_FRAME = re.compile(MARK + "first frame$")
# A build from before #1213 does not say how many.
THREAD_LIST = re.compile(MARK + r"sidebar filled(?:, (\d+) threads)?$")
TAKES_REQUESTS = re.compile(MARK + "takes requests$")
CLOSED = re.compile(MARK + "asked to close$")
SNAPSHOT = re.compile(MARK + r"thread snapshot, (\d+) rows$")
# What a build from before #1214 does not say.
TAKES_SCROLLS = re.compile(MARK + "takes scrolls$")
ASKED = re.compile(MARK + "asked to ")
VIEW_FILLED = re.compile(MARK + "view filled$")
FILLED = re.compile(MARK + "conversation filled$")
SCROLLED = re.compile(MARK + "scrolled$")
# The end of a scroll to the first message, or why there is none.
READ = re.compile(MARK + "(?:scrolled|could not read the older messages: (.+))$")
# After a frame on the way there that ended at the first row loaded so far. What a build from
# before #1736 does not say, and every other one does at the first message at the latest.
AT_FIRST_ROW = re.compile(MARK + "at the first loaded row$")
OLDER_ASKED = re.compile(MARK + "older page asked for$")
OLDER_CAME = re.compile(MARK + r"older page, \d+ rows$")
STEP = re.compile(r"tern-step ([\d.]+) ([\d.]+) (-?[\d.]+) (\d+)$")
VIEW = re.compile(r"tern-view (.+)$")

# A frame of a scroll: when its paint ended, how long since the wheel turned for it, how
# far the conversation went up in it, and how many rows showed less than they hold.
Step = collections.namedtuple("Step", "at work moved missing")

LOG_LINES = 15

# GPUI looks for this setting as it starts, and saves one in the person's own Preferences
# when there is none, since macOS keeps those apart from HOME. An argument answers it for
# the one launch, and nothing is saved.
ARGUMENTS = ["-NSAutoFillHeuristicControllerEnabled", "NO"] if sys.platform == "darwin" else []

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
        self.ends = time.monotonic() + LAUNCH_SECONDS
        started = time.perf_counter_ns()
        try:
            self.child = subprocess.Popen(
                [program, *ARGUMENTS],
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

    def wait(self, what, pattern, after=0, seconds=None):
        """The first line from `after` on that `pattern` matches, as the index of the next
        one, the time it came and the match."""
        # No longer than the launch still has, however many scrolls it is asked for.
        seconds = min(seconds or MILESTONE_SECONDS, max(self.ends - time.monotonic(), 0))
        deadline = time.monotonic() + seconds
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
                    raise self.failed(f"it did not show {what} in {seconds:.0f} seconds")
                # What it printed last may still be on its way when it is gone already.
                last_look = self.child.poll() is not None
                self.changed.wait(min(left, 1))

    def failed(self, why):
        noise = re.compile("tern-(frame|step|span|view) ")
        said = [text for _, text in self.lines if not noise.match(text)][-LOG_LINES:]
        return benchmark.Invalid(f"tern failed: {why}. It printed last: {' / '.join(said) or '-'}")

    def first_frame(self):
        """When the first frame was drawn, right before it goes to the screen."""
        return self.wait("a frame", FIRST_FRAME)[1]

    def thread_list(self, threads):
        """When the first frame with the server's threads was drawn, which are `threads`."""
        after, _, found = self.wait("the thread list", THREAD_LIST)
        if found.group(2) not in (None, str(threads)):
            raise benchmark.Invalid(f"tern listed {found.group(2)} threads, not {threads}")
        return self.wait("a frame with the thread list", FRAME, after)[1]

    def open(self, thread):
        """Opens the thread, and says when the first frame with it was drawn and how many
        rows of conversation it has."""
        after, _, found = self.wait("the thread", SNAPSHOT, self.ask(f"open {thread}"))
        rows = int(found.group(2))
        if rows < desktop_profile.LEAST_ROWS:
            raise benchmark.Invalid(
                f"tern showed {rows} rows of the thread, fewer than {desktop_profile.LEAST_ROWS}"
            )
        return self.wait("a frame with the thread", FRAME, after)[1], rows

    def close(self):
        """Goes back to the start screen."""
        after = self.wait("the start screen", CLOSED, self.ask("close"))[0]
        self.wait("a frame with the start screen", FRAME, after)

    # --- A conversation it scrolls ---

    def open_filled(self, thread):
        """Opens the thread, and says how long tern took to the first frame in which every
        row in view shows all it holds. Then waits for the rest of the conversation."""
        after = self.ask(f"open {thread}", TAKES_SCROLLS, "scrolls no thread", "#1214")
        after, _, asked = self.wait("what it was asked", ASKED, after)
        after, _, filled = self.wait_filled("the thread", VIEW_FILLED, after)
        self.wait_filled("the whole conversation", FILLED, after)
        return float(filled.group(1)) - float(asked.group(1))

    def unfold(self):
        """Opens every turn and step of the thread."""
        self.wait_filled("every step", FILLED, self.ask("unfold"))

    def wait_filled(self, what, pattern, after):
        try:
            return self.wait(what, pattern, after)
        except benchmark.Invalid as problem:
            # What it shows instead says what did not come, if it still says anything.
            missing = "unknown"
            with contextlib.suppress(benchmark.Invalid):
                rows = [row for row in self.shown()["rows"] if not row["whole"]]
                missing = "; ".join(map(lacking, rows)) or "nothing"
            raise benchmark.Invalid(f"{problem}. Not whole in view: {missing}") from None

    def scroll(self, pixels, frames):
        """Turns the wheel over the conversation by so many pixels in each of so many frames,
        and gives what tern says of each."""
        after = self.ask(f"scroll {pixels} {frames}")
        end = self.wait("the end of the scroll", SCROLLED, after, LAUNCH_SECONDS)[0]
        return [step for _, text in self.lines[after:end] if (step := read_step(text))]

    def scroll_to_top(self, pixels):
        """Scrolls up to the first message of the thread, and gives how long each page of
        older ones took, from tern asking for it to the first frame with it, and each frame
        with whether it ended at the first row loaded by then, or None if tern does not say
        which did."""
        after = self.ask(f"scroll {pixels} top")
        end, _, read = self.wait("the first message", READ, after, LAUNCH_SECONDS)
        if read.group(2):
            raise self.failed(f"it could not read the older messages: {read.group(2)}")
        # When tern asked for the page on its way, and for the one no frame shows yet. The frame
        # that shows a page may ask for the next one before it is done.
        took, asked, landed = [], None, None
        steps, says = [], False
        for _, text in self.lines[after:end]:
            if step := read_step(text):
                steps.append((step, False))
            elif AT_FIRST_ROW.match(text):
                steps[-1] = (steps[-1][0], True)
                says = True
            elif found := OLDER_ASKED.match(text):
                asked = float(found.group(1))
            elif OLDER_CAME.match(text):
                asked, landed = None, asked
            elif landed is not None and (found := FRAME.match(text)):
                took.append(float(found.group(1)) - landed)
                landed = None
        if not took:
            raise benchmark.Invalid("tern read no older messages on the way to the first")
        return took, steps if says else None

    def shown(self):
        """What the conversation shows now (`shown` in crates/app/src/thread_view/perf.rs)."""
        said = self.wait("what it shows", VIEW, self.ask("look"))[2].group(1)
        try:
            return json.loads(said)
        except ValueError as error:
            raise benchmark.Invalid(f"what tern showed is not JSON: {error}") from None

    def ask(self, request, takes=TAKES_REQUESTS, lacks="opens no thread", since="#1213"):
        """Sends the request, and says from which line on its answer comes."""
        with self.changed:
            after = len(self.lines)
            if not any(takes.match(text) for _, text in self.lines):
                raise Unsupported(
                    f"this build {lacks} when asked, as every one from before {since}"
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
            if not self.gone(pid, name, deadline):
                raise self.failed(f"its {name} still ran {STOP_SECONDS} seconds after it ended")
            del self.started_too[pid]

    def kill(self):
        """Ends what still runs, and waits until it is gone: the next launch empties the home
        it has open. After `stop` nothing runs."""
        if self.child.poll() is None:
            with contextlib.suppress(benchmark.Invalid):
                self.look()
        self.child.kill()
        self.child.wait()
        deadline = time.monotonic() + STOP_SECONDS
        for pid, name in self.started_too.items():
            with contextlib.suppress(benchmark.Invalid, OSError):  # It ended by itself.
                if self.runs(pid, name):
                    os.kill(pid, getattr(signal, "SIGKILL", signal.SIGTERM))
                    if not self.gone(pid, name, deadline):
                        print(f"{name} ({pid}) still runs though it was killed", file=sys.stderr)
        with contextlib.suppress(OSError):
            self.child.stdin.close()
        self.reader.join(STOP_SECONDS)

    def gone(self, pid, name, deadline):
        """Waits for the process it started to be gone, and says whether it was by `deadline`."""
        while self.runs(pid, name):
            if time.monotonic() >= deadline:
                return False
            time.sleep(0.05)
        return True

    def runs(self, pid, name):
        """Whether the process it started still runs. The system may have given its id to
        another program since."""
        return [reading[pid][1] for reading in self.processes.read(pid)] == [name]


def read_step(text):
    """The frame of a scroll a line of the log tells of, or None for another line."""
    if found := STEP.match(text):
        at, work, moved, missing = found.groups()
        return Step(float(at), float(work), float(moved), int(missing))
    return None


def lacking(row):
    """The items of a row that does not show all it holds, and why a page has no picture."""
    names = ", ".join(item.rpartition("~")[2] for item in row["items"])
    why = (row.get("page") or {}).get("lacks")
    return f"{names} ({why})" if why else names


def is_server(name):
    return name.startswith("tern-server")


def run_quietly(command):
    with contextlib.suppress(OSError, subprocess.TimeoutExpired):
        subprocess.run(command, capture_output=True, timeout=OTHER_SECONDS)
