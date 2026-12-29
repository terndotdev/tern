"""The scratch profile scripts/benchmark-desktop.py starts tern on (docs/performance.md,
"Desktop benchmarks"): an empty home folder, programs that stand in for the agents',
and the projects and threads of someone who has used tern.

tern gets a home, a temporary folder and a PATH made here, of the person's own
variables only those in KEPT, and a proxy that answers nothing, so it fetches nothing
either. What still reaches the person's own is in docs/performance.md too.
"""

import contextlib
import json
import os
import re
import shutil
import sqlite3
import sys
import time

import benchmark
import desktop_threads

WINDOWS = os.name == "nt"

# What upstream's server recorded for tern-server's tests, and a Claude Code that
# reaches no model, which the Claude adapter's tests run.
RECORDING = "crates/server/tests/fixtures/own-thread-reads.json"
FAKE_CLAUDE = "bridge/test/fixtures/fake-claude.mjs"

PROJECTS = 10
THREADS = 200
# The thread a benchmark opens, copied from the recorded one with 12 turns. tern shows
# the 10 newest of any thread it opens, each with a question and an answer.
LONG_THREAD = "t-long"
LONG_SOURCE = "t-paged"
LEAST_ROWS = 20
# The recorded threads the others are copies of, by turns.
SOURCES = ("t-show", "t-command", "t-paged", "t-empty")
# The recording's own project and its folder.
PROJECT, FOLDER = "p-main", "/W/main"
# Rows of a thread that the server's triggers write, or that only its worker reads.
LEFT_OUT = {
    "orchestration_command_receipts",
    "orchestration_events",
    "orchestration_v2_effect_outbox",
    "orchestration_v2_projection_thread_item_counts",
    "orchestration_v2_projection_turn_item_counts",
}
# The recording's own ids, which hold no name of their thread.
UUID = re.compile(r"[0-9a-f]{8}(?=-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})")

# Nothing is fetched, and no thread leaves the sidebar for its age, which would make
# a run depend on its day.
SERVER_SETTINGS = {
    "enableProviderUpdateChecks": False,
    "sidebarAutoSettleAfterDays": None,
    "sidebarAutoSettleOnMerge": False,
}

# What tern keeps of the person's variables: what names the machine, the language and the
# display. Any other could lead to their own programs and files, such as ZDOTDIR, where
# the login shell tern-server asks for its PATH would read their profile.
KEPT = {
    *("DBUS_SESSION_BUS_ADDRESS", "DISPLAY", "LANG", "LANGUAGE", "LOGNAME", "TZ", "USER"),
    *("VK_DRIVER_FILES", "VK_ICD_FILENAMES", "XAUTHORITY"),
    *("XDG_CURRENT_DESKTOP", "XDG_SESSION_TYPE"),
    # Windows programs look these up, and some do not start without them.
    *("ALLUSERSPROFILE", "COMMONPROGRAMFILES", "COMMONPROGRAMFILES(X86)", "COMMONPROGRAMW6432"),
    *("COMPUTERNAME", "COMSPEC", "NUMBER_OF_PROCESSORS", "OS", "PATHEXT"),
    *("PROCESSOR_ARCHITECTURE", "PROGRAMDATA", "PROGRAMFILES", "PROGRAMFILES(X86)"),
    *("PROGRAMW6432", "PUBLIC", "SESSIONNAME", "SYSTEMDRIVE", "SYSTEMROOT", "USERDOMAIN"),
    *("USERNAME", "WINDIR"),
}

# The files a login shell reads, from which tern-server takes its PATH outside Windows.
SHELL_PROFILES = (".zshenv", ".zprofile", ".zshrc", ".profile", ".bash_profile", ".bashrc")

REMOVE_SECONDS = 20


class Profile:
    """The home folder tern runs on, emptied or put back between launches."""

    def __init__(self, scratch, node, bridge, display=None):
        # The real path, since macOS's temporary folder is behind a link.
        scratch = os.path.realpath(scratch)
        self.scratch = scratch
        self.home = os.path.join(scratch, "home")
        self.programs = os.path.join(scratch, "bin")
        # Sockets live here, which cannot be copied with the home.
        self.volatile = os.path.join(scratch, "tmp")
        self.bridge = bridge
        self.display = display
        self.env = None
        os.mkdir(self.programs)
        self.add_programs(node)

    def add_programs(self, node):
        own = os.path.join(self.programs, "node.exe" if WINDOWS else "node")
        if WINDOWS:
            shutil.copyfile(node, own)  # A link needs rights a person may not have.
        else:
            os.symlink(os.path.realpath(node), own)
        fake = os.path.join(benchmark.ROOT, *FAKE_CLAUDE.split("/"))
        claude = f'"{own}" "{fake}" %*' if WINDOWS else f'exec "{own}" "{fake}" "$@"'
        absent = "exit /b 1" if WINDOWS else "exit 1"
        for name, runs in (("claude", claude), ("codex", absent), ("agy", absent)):
            path = os.path.join(self.programs, f"{name}.cmd" if WINDOWS else name)
            text = f"@echo off\r\n{runs}\r\n" if WINDOWS else f"#!/bin/sh\n{runs}\n"
            with open(path, "w", encoding="utf-8", newline="") as file:
                file.write(text)
            os.chmod(path, 0o755)

    def empty(self):
        """Leaves the home as tern finds it the first time it starts."""
        self.clear()
        os.mkdir(self.home)
        self.env = self.environment()
        if not WINDOWS:
            for name in SHELL_PROFILES:
                with open(os.path.join(self.home, name), "w", encoding="utf-8") as file:
                    file.write(f'export PATH="{self.env["PATH"]}"\n')
        self.place_window()

    def keep(self, name="existing"):
        """Has `restore` put back the home as it is now."""
        shutil.copytree(self.home, os.path.join(self.scratch, f"kept-{name}"), symlinks=True)

    def restore(self, name="existing"):
        self.clear()
        shutil.copytree(os.path.join(self.scratch, f"kept-{name}"), self.home, symlinks=True)
        self.place_window()

    def clear(self):
        for folder in (self.home, self.volatile):
            remove(folder)
        os.makedirs(os.path.join(self.volatile, "run"), mode=0o700)

    def environment(self):
        env = {
            name: value
            for name, value in benchmark.isolated(self.home).items()
            # Beside those kept, the folders it made in the home.
            if name.upper() in KEPT or name.startswith("LC_") or value.startswith(self.home)
        }
        windows = os.environ.get("SystemRoot", r"C:\Windows")
        system = [os.path.join(windows, "System32"), windows] if WINDOWS else ["/usr/bin", "/bin"]
        nowhere = "http://127.0.0.1:9"
        env.update(
            PATH=os.pathsep.join([self.programs, *system]),
            TERN_KEYCHAIN="off",
            TERN_NOTIFICATIONS="off",
            TERN_FRAME_LOG="1",
            TERN_BRIDGE=self.bridge,
            TMPDIR=self.volatile,
            TEMP=self.volatile,
            TMP=self.volatile,
            HTTP_PROXY=nowhere,
            HTTPS_PROXY=nowhere,
            ALL_PROXY=nowhere,
            NO_PROXY="127.0.0.1,localhost",
        )
        if not WINDOWS:
            env["SHELL"] = "/bin/zsh" if os.path.exists("/bin/zsh") else "/bin/bash"
        # A name of Wayland's socket is looked up in the folder that moves here.
        wayland = os.environ.get("WAYLAND_DISPLAY")
        if wayland:
            env["WAYLAND_DISPLAY"] = os.path.join(os.environ.get("XDG_RUNTIME_DIR", ""), wayland)
        env["XDG_RUNTIME_DIR"] = os.path.join(self.volatile, "run")
        return env

    def place_window(self):
        """Has tern open its window on the display, as if it was left there, and at the same
        place each time. Without a display to name it is as if that one was gone: tern then opens
        in the middle of the main one, no larger than it is. Left to itself, tern opened larger
        than the display of a runner, and each build kept another size of what the system made
        of that."""
        folder = os.path.join(self.home, *data_folder())
        os.makedirs(folder, exist_ok=True)
        left = {"mode": "windowed", "x": 0, "y": 0, "width": 1200, "height": 800, "display": None}
        if self.display is not None:
            left.update(x=self.display.x + 40, y=self.display.y + 60, display=self.display.id)
        with open(os.path.join(folder, "window.json"), "w", encoding="utf-8") as file:
            json.dump(left, file)

    def database(self):
        """The database tern made here."""
        found = [
            os.path.join(folder, "statev2.sqlite")
            for folder, _, files in os.walk(self.home)
            if "statev2.sqlite" in files
        ]
        if len(found) != 1:
            raise benchmark.Invalid(f"tern left {len(found)} databases in its home, not one")
        return found[0]

    def folder(self):
        """What the folder of each project is named from, which does not exist."""
        return os.path.splitdrive(self.home)[0] + FOLDER

    def converse(self, conversations):
        """Adds the long conversations to the threads of the first project."""
        database = self.database()

        def add(insert, recorded):
            desktop_threads.add(insert, recorded, conversations, "p-0", f"{self.folder()}-0")

        write(database, add)
        kept = os.path.join(os.path.dirname(database), "attachments")
        desktop_threads.write_files(conversations, kept)

    def fill(self):
        """Adds the projects and threads to what tern made here."""
        database = self.database()
        write(database, lambda insert, recorded: add_threads(insert, recorded, self.folder()))
        path = os.path.join(os.path.dirname(database), "settings.json")
        settings = {}
        with contextlib.suppress(FileNotFoundError), open(path, encoding="utf-8") as file:
            settings = json.load(file)
        with open(path, "w", encoding="utf-8") as file:
            json.dump({**settings, **SERVER_SETTINGS}, file)


def data_folder():
    """Where tern keeps `window.json` in its home (docs/server.md, "Where tern keeps its files")."""
    if sys.platform == "darwin":
        return "Library", "Application Support", "tern"
    return ("AppData", "Local", "tern") if WINDOWS else ("xdg", "data", "tern")


def remove(folder):
    """Removes the folder, once Windows lets go of files a program that ended had open."""
    deadline = time.monotonic() + REMOVE_SECONDS
    while True:
        try:
            shutil.rmtree(folder)
            return
        except FileNotFoundError:
            if not os.path.exists(folder):
                return
        except OSError:
            if time.monotonic() >= deadline:
                raise
        time.sleep(0.1)


# --- The threads ------------------------------------------------------------


def write(path, add):
    """Puts the rows that `add` makes from the recording into the database tern-server made
    at `path`."""
    with open(os.path.join(benchmark.ROOT, *RECORDING.split("/")), encoding="utf-8") as file:
        recorded = json.load(file)["seed"]
    try:
        with contextlib.closing(sqlite3.connect(path)) as database:
            with database:

                def insert(table, row):
                    columns = ", ".join(f'"{column}"' for column in row)
                    values = ", ".join("?" for _ in row)
                    asked = f'INSERT INTO "{table}" ({columns}) VALUES ({values})'
                    database.execute(asked, list(row.values()))

                add(insert, recorded)
            # So the one file holds all of it.
            database.execute("PRAGMA wal_checkpoint(TRUNCATE)")
    except sqlite3.Error as error:
        raise benchmark.Invalid(
            f"this build's database does not take the recorded threads: {error}"
        ) from None


def add_threads(insert, recorded, folder):
    """Hands `insert` copies of the recorded rows as their table and columns.

    The projects' folders are named from `folder` and do not exist, so no time of Git's
    is in a number.
    """
    project = recorded["projection_projects"][0]
    threads = [(SOURCES[number % len(SOURCES)], f"t-{number}") for number in range(1, THREADS)]
    threads.append((LONG_SOURCE, LONG_THREAD))
    for number in range(PROJECTS):
        named = {"project_id": f"p-{number}", "title": f"Project {number}"}
        insert("projection_projects", {**project, **named, "workspace_root": f"{folder}-{number}"})
    for number, (source, thread) in enumerate(threads):
        home = number % PROJECTS
        names = {source: thread, PROJECT: f"p-{home}", FOLDER: f"{folder}-{home}"}
        for table, row in copied(recorded, source, names, number):
            insert(table, row)


def copied(recorded, source, names, number):
    """The rows of the recorded thread `source` with every name in `names` replaced and ids
    of their own, as `(table, row)`. Every id of a row holds its thread's name or a UUID."""
    for table, rows in recorded.items():
        own = [row for row in rows if row.get("thread_id") == source]
        if not own or table in LEFT_OUT:
            continue
        text = json.dumps(own)
        for old, new in names.items():
            text = text.replace(old, new)
        for row in json.loads(UUID.sub(f"{number:08x}", text)):
            if names[source] == LONG_THREAD:
                lengthen(row)
            yield table, row


def lengthen(row):
    """Gives an answer of the long thread the text an agent would write."""
    payload = json.loads(row.get("payload_json", "{}"))
    if payload.get("role") == "assistant" or payload.get("type") == "assistant_message":
        payload["text"] = answer(row["run_id"].rpartition(":")[2])
        row["payload_json"] = json.dumps(payload)


def answer(turn):
    """Markdown of about 3.5 kB. tern draws up to 4 kB with the frame that shows its row,
    and parses more beside it, so the first frame of the thread has all its text."""
    steps = "\n".join(
        f"{step}. Read `crates/store/src/part_{step}.rs` and note where step {step} of turn "
        f"{turn} **writes** before it *checks*, since a retry then sees half of a change."
        for step in range(1, 11)
    )
    rows = "\n".join(
        f"| `part_{number}` | {number * 37} | {number * 11}.{number} ms | kept |"
        for number in range(1, 9)
    )
    code = "\n".join(
        f"    let part_{number} = store.read(turn, {number})?; // {number * 128} rows"
        for number in range(1, 25)
    )
    return (
        f"## What turn {turn} changed\n\n"
        "The store took a lock for each row it wrote, so a long import held every reader up. "
        "It now takes one for the batch, and lets go of it before it tells the subscribers.\n\n"
        f"{steps}\n\n"
        "| Part | Rows | Median | Result |\n| --- | ---: | ---: | --- |\n"
        f"{rows}\n\n"
        f"```rust\nfn turn_{turn}(store: &Store, turn: u32) -> Result<Summary, Error> {{\n"
        f"{code}\n    Ok(Summary::of(turn))\n}}\n```\n\n"
        "> The readers' tests pass, and the import of the largest project went from 4.1 s to "
        "1.6 s.\n\n"
        "What is left is the search index, which still reads each row again.\n"
    )
