#!/usr/bin/env python3
"""Checks the folder scripts/bundle-windows.sh made, as a person's PC runs it:

- it holds what tern needs, and no program asks for a Visual C++ runtime
  DLL, which a PC without developer tools does not have;
- copied to a folder whose path has a space and Hangul, `tern.exe` starts,
  finds Node, and starts its `tern-server.exe`, which listens and keeps its
  files in `%LOCALAPPDATA%\\tern`;
- that server answers with the web client, and a script its page names loads,
  compressed for who takes that;
- when tern ends, the server ends too.

tern runs on a scratch profile, so nothing of the machine's own is read or
written, with a `PATH` of only Node and Windows.

usage: python scripts/smoke-windows.py <bundle-windows output>
"""

import gzip
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
import urllib.request
from pathlib import Path

PROGRAMS = ("tern.exe", "tern-server.exe", "tern-tailnet.exe")
NEEDED = (
    *PROGRAMS,
    "bridge/bin.mjs",
    "licenses/LICENSE.txt",
    "web/dist/index.html",
    "web/dist/.vite/manifest.json",
)
START_TIMEOUT = 120
STOP_TIMEOUT = 20
LISTENING = "tern-server listening on http://127.0.0.1:"

# The Visual C++ runtime a dynamically linked MSVC program imports, which Windows
# does not include, unlike the C runtime under it. An import names its DLL in ASCII.
RUNTIME = re.compile(rb"(?:vcruntime\d+\w*|msvcp\d+\w*|concrt\d+\w*)\.dll", re.IGNORECASE)


def runtime_dlls(program):
    """The Visual C++ runtime DLLs the program's bytes name."""
    return sorted({name.decode().lower() for name in RUNTIME.findall(program)})


def problems(folder):
    """What is wrong with the folder before anything runs."""
    found = [f"{name} is missing" for name in NEEDED if not (folder / name).is_file()]
    for name in PROGRAMS:
        if (folder / name).is_file():
            dlls = runtime_dlls((folder / name).read_bytes())
            if dlls:
                found.append(f"{name} needs {', '.join(dlls)}, which a clean PC does not have")
    return found


def wait_for(what, timeout, met):
    deadline = time.monotonic() + timeout
    while not met():
        if time.monotonic() >= deadline:
            raise RuntimeError(f"{what} in {timeout} s")
        time.sleep(0.2)


def check_web(log):
    """Opens the web client at the address the server's log named last."""
    _, found, tail = log.rpartition(LISTENING)
    # Without the line, `tail` is the whole log, which can start with a date.
    port = re.match(r"\d+", tail) if found else None
    if port is None:
        raise RuntimeError("the server's log names no address")
    origin = f"http://127.0.0.1:{port[0]}"
    # A proxy of the machine has no way to this address.
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))

    def get(path, content_type, encoding=None):
        asked = {"Accept-Encoding": encoding or "identity"}
        request = urllib.request.Request(origin + path, headers=asked)
        with opener.open(request, timeout=30) as response:
            found = response.headers.get_content_type()
            if found != content_type:
                raise RuntimeError(f"{path} answered {found}, not the web client's {content_type}")
            found = response.headers["Content-Encoding"]
            if found != encoding:
                raise RuntimeError(f"{path} came as {found}, where {encoding} was asked for")
            return response.read()

    script = re.search(rb'src="(/assets/[^"]+\.js)"', get("/", "text/html"))
    if script is None:
        raise RuntimeError("the web client's page names no script")
    path = script[1].decode()
    whole = get(path, "text/javascript")
    if not whole:
        raise RuntimeError(f"{path} is empty")
    if gzip.decompress(get(path, "text/javascript", "gzip")) != whole:
        raise RuntimeError(f"{path} is another file in gzip")
    # Python reads no Brotli, so this one is only asked for.
    get(path, "text/javascript", "br")


def servers():
    """The process ids of every tern-server that runs."""
    listed = subprocess.run(
        ["tasklist", "/FI", "IMAGENAME eq tern-server.exe", "/FO", "CSV", "/NH"],
        check=True,
        capture_output=True,
        text=True,
        errors="replace",
        timeout=30,
    ).stdout
    return re.findall(r'^"tern-server\.exe","(\d+)"', listed, re.MULTILINE)


def run(folder, scratch):
    """Starts tern from a copy of the folder on a scratch profile, and stops it."""
    installed = scratch / "김 조" / "tern test"
    shutil.copytree(folder, installed)
    profile = scratch / "profile 김"
    local = profile / "AppData" / "Local"
    roaming = profile / "AppData" / "Roaming"
    temporary = local / "Temp"
    for made in (roaming, temporary):
        made.mkdir(parents=True)
    node = shutil.which("node")
    if node is None:
        raise RuntimeError("Node is not on PATH")
    system = os.environ["SystemRoot"]
    env = {
        name: value
        for name, value in os.environ.items()
        if not name.upper().startswith(("TERN_", "CLAUDE", "CODEX")) and name.upper() != "HOME"
    }
    env.update(
        USERPROFILE=str(profile),
        LOCALAPPDATA=str(local),
        APPDATA=str(roaming),
        TEMP=str(temporary),
        TMP=str(temporary),
        TERN_KEYCHAIN="off",
        PATH=os.pathsep.join([str(Path(node).parent), rf"{system}\System32", system]),
    )
    data = local / "tern"
    log = data / "tern-server.log"
    output = scratch / "tern.log"

    def logged():
        return log.read_text(encoding="utf-8", errors="replace") if log.is_file() else ""

    if servers():
        raise RuntimeError("a tern-server.exe already runs here; stop it first")
    try:
        with open(output, "wb") as said:
            tern = subprocess.Popen(
                [str(installed / "tern.exe")],
                cwd=scratch,
                env=env,
                stdin=subprocess.DEVNULL,
                stdout=said,
                stderr=said,
            )
        try:

            def listens():
                if tern.poll() is not None:
                    raise RuntimeError(f"tern.exe exited ({tern.returncode})")
                return LISTENING in logged()

            wait_for("tern-server did not listen", START_TIMEOUT, listens)
            if not (data / "server" / "userdata" / "statev2.sqlite").is_file():
                raise RuntimeError(f"the server's database is not in {data}")
            check_web(logged())
            if (profile / "Library").exists():
                raise RuntimeError("tern made macOS's Library folder")
            # Long enough for a window that cannot be drawn to end tern.
            time.sleep(5)
            if tern.poll() is not None:
                raise RuntimeError(f"tern.exe exited ({tern.returncode}) once it had started")
            if not servers():
                raise RuntimeError("tern-server.exe exited once it had started")
        finally:
            tern.kill()
            tern.wait(timeout=STOP_TIMEOUT)
        wait_for(
            "tern-server.exe did not end after tern", STOP_TIMEOUT, lambda: not servers()
        )
    except Exception:
        for name, text in (
            ("tern", output.read_text(encoding="utf-8", errors="replace")),
            ("tern-server", logged()),
        ):
            print(f"--- {name}'s output ---\n{text[-8000:]}", file=sys.stderr)
        raise


def main():
    if len(sys.argv) != 2:
        sys.exit("usage: python scripts/smoke-windows.py <bundle-windows output>")
    folder = Path(sys.argv[1]).resolve()
    found = problems(folder)
    for problem in found:
        print(f"smoke: {problem}", file=sys.stderr)
    if not all((folder / name).is_file() for name in NEEDED):
        sys.exit(1)
    # What a killed program still holds open is left for the system to clear.
    with tempfile.TemporaryDirectory(prefix="tern-smoke-", ignore_cleanup_errors=True) as scratch:
        try:
            run(folder, Path(scratch).resolve())
        except (OSError, RuntimeError, subprocess.SubprocessError) as error:
            sys.exit(f"smoke: {error}")
    # A build takes half an hour, so one run reports every break.
    if found:
        sys.exit(1)
    print(
        "smoke: tern.exe started its server from a folder with a space and Hangul,"
        " the web client answered, and both ended"
    )


if __name__ == "__main__":
    main()
