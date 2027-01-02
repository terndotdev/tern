#!/usr/bin/env python3
"""Exercise install, upgrade and uninstall on a fresh, disposable Windows profile."""

import argparse
import contextlib
import ctypes
import filecmp
import hashlib
import json
import os
import runpy
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

APP_ID = "dev.tern.tern"
KEY = rf"Software\Microsoft\Windows\CurrentVersion\Uninstall\{APP_ID}_is1"
SILENT = ("/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART")
HERE = Path(__file__).resolve().parent
TIMEOUT = 180


def shell_folder(csidl):
    path = ctypes.create_unicode_buffer(260)
    if ctypes.windll.shell32.SHGetFolderPathW(None, csidl, None, 0, path):
        raise RuntimeError(f"Windows could not find shell folder {csidl:#x}")
    return Path(path.value)


def registration(hive, view):
    import winreg

    try:
        key = winreg.OpenKey(hive, KEY, 0, winreg.KEY_READ | view)
    except FileNotFoundError:
        return None
    with key:
        values = {
            name: winreg.QueryValueEx(key, name)[0]
            for name in ("DisplayVersion", "InstallLocation")
        }
        for name in ("LegacyShortcutLog", "ShortcutHash"):
            with contextlib.suppress(FileNotFoundError):
                values[name] = winreg.QueryValueEx(key, name)[0]
        return values


def install(exe, log, *options, succeeds=True):
    result = subprocess.run(
        [str(exe), *SILENT, "/SP-", f"/LOG={log}", *options], timeout=TIMEOUT
    )
    if (result.returncode == 0) != succeeds:
        raise RuntimeError(f"{exe.name} exited {result.returncode}. See {log}")
    return result.returncode


def check_node_detection(compiler, scratch):
    # Compile Setup's detector into an empty installer that returns its
    # decision as an exit code. Copies also serve as versioned PE fixtures.
    source = (HERE / "windows-installer.iss").read_text(encoding="utf-8")
    detector = source[source.index("function DriveType("):source.index("procedure DownloadNode(")]
    # Windows can restore ProgramFiles when starting an executable. Feed
    # the probe private inputs so it never sees the runner's installed Node.
    detector = detector.replace("GetEnv('", "GetEnv('TERN_PROBE_")
    script = scratch / "probe.iss"
    for version in ("18.13.9", "18.14.0"):
        folder = scratch / f"v{version}"
        folder.mkdir()
        script.write_text(f"""[Setup]
AppName=Node detection test
AppVersion={version}
VersionInfoVersion={version}
SetupArchitecture=x64
PrivilegesRequired=lowest
CreateAppDir=no
Uninstallable=no
OutputBaseFilename=probe
[Code]
{detector}
function GetCustomSetupExitCode: Integer;
begin
  if HasCompatibleNode then Result := 20 else Result := 21;
end;
""", encoding="utf-8")
        subprocess.run([str(compiler), f"/O{scratch}", str(script)], timeout=TIMEOUT, check=True)
        shutil.copyfile(scratch / "probe.exe", folder / "node.exe")

    old, current = scratch / "v18.13.9", scratch / "v18.14.0"
    shim = scratch / "shim"
    shim.mkdir()
    marker = shim / "executed"
    (shim / "node.cmd").write_text('@echo ran > "%~dp0executed"\n', encoding="ascii")
    # Both fnm folders hold a compatible version, the second under a default
    # that is too old.
    fnm_current, fnm_old = scratch / "fnm-current", scratch / "fnm-old"
    for fnm, default in ((fnm_current, current), (fnm_old, old)):
        shutil.copytree(default, fnm / "aliases/default")
    shutil.copytree(current, fnm_old / "node-versions/v18.14.0/installation")
    # Put a compatible Node on the real PATH even in the missing case.
    env = dict(os.environ, PATH=str(current), TERN_PROBE_PATHEXT=".COM;.EXE;.BAT;.CMD",
               TERN_PROBE_PROGRAMFILES=str(scratch), TERN_PROBE_LOCALAPPDATA=str(scratch),
               TERN_PROBE_APPDATA=str(scratch), TERN_PROBE_NVM_SYMLINK="")
    for path, manager, fnm, expected in (
        ("", "", "", 21),
        (f"{old};{current}", "", "", 21),
        (f'relative;"{current}"', "", "", 20),
        (f"{shim};{current}", "", "", 21),
        ("", str(scratch), "", 20),
        ("", "", str(fnm_current), 20),
        ("", "", str(fnm_old), 20),
        (str(old), "", str(fnm_current), 21),
    ):
        result = subprocess.run(
            [str(scratch / "probe.exe"), *SILENT, "/SP-"], cwd=scratch, timeout=TIMEOUT,
            env=dict(env, TERN_PROBE_PATH=path, TERN_PROBE_NVM_HOME=manager,
                     TERN_PROBE_FNM_DIR=fnm),
        )
        if result.returncode != expected or marker.exists():
            raise RuntimeError(f"Node detection failed for PATH={path}, NVM_HOME={manager}, "
                               f"FNM_DIR={fnm}: exit {result.returncode}, shim executed={marker.exists()}")


def failure_installer(compiler, bundle, scratch, key, name):
    # Compile a throwaway copy with an overlong registry key component for
    # this write alone. Exercise the real error path without changing ACLs.
    script = scratch / "scripts/windows-installer.iss"
    icon = Path("crates/app/windows/tern.ico")
    script.parent.mkdir(parents=True)
    (scratch / icon).parent.mkdir(parents=True)
    shutil.copyfile(HERE.parent / icon, scratch / icon)
    source = (HERE / script.name).read_text(encoding="utf-8")
    target = f"RegWriteStringValue(HKCU64, {key}, '{name}',"
    if source.count(target) != 1:
        raise RuntimeError("could not inject the shortcut ownership failure")
    invalid = target.replace(key, key + " + '\\" + "x" * 300 + "'")
    script.write_text(source.replace(target, invalid), encoding="utf-8")
    subprocess.run(
        [str(compiler), f"/O{scratch}", str(script)], timeout=600, check=True,
        env={**os.environ, "TERN_INSTALLER_BUNDLE": str(bundle), "TERN_INSTALLER_VERSION": "0.0.1"},
    )
    return scratch / "tern-windows-x86_64.exe"


def check_ownership_failure(exe, shortcut, log):
    import winreg

    original = shortcut.read_bytes() if shortcut.exists() else None
    code = install(exe, log, succeeds=False)
    account = registration(winreg.HKEY_CURRENT_USER, winreg.KEY_WOW64_64KEY)
    if code != 10 or not account or "ShortcutHash" in account:
        raise RuntimeError(f"did not reproduce the failed ownership write. See {log}")
    if original is None:
        if os.path.lexists(shortcut):
            raise RuntimeError(f"failed install left an orphaned shortcut. See {log}")
    else:
        check_shortcut_contents(shortcut, original)


def check_install_script(exe, installed):
    script = exe.with_name("install-windows.ps1")
    command = ["pwsh", "-NoProfile", "-NonInteractive", "-File", str(script), "-Silent", "-Sha256"]
    with exe.open("rb") as stream:
        digest = hashlib.file_digest(stream, "sha256").hexdigest()
    result = subprocess.run([*command, "0" * 64], timeout=TIMEOUT, capture_output=True)
    if not result.returncode or b"does not match" not in result.stderr or installed.exists():
        raise RuntimeError("the PowerShell installer did not reject a mismatched checksum")
    subprocess.run([*command, digest], timeout=TIMEOUT, check=True)


def uninstall(installed, log):
    uninstaller, = installed.glob("unins[0-9][0-9][0-9].exe")
    subprocess.run([str(uninstaller), *SILENT, f"/LOG={log}"], check=True, timeout=TIMEOUT)
    smoke = runpy.run_path(str(HERE / "smoke-windows.py"))
    smoke["wait_for"]("uninstaller still exists", 30, lambda: not uninstaller.exists())


def check_shortcut_contents(shortcut, expected):
    if shortcut.read_bytes() != expected:
        raise RuntimeError("setup changed the user's Start menu shortcut")


def check_shortcut_ownership(shortcut, account):
    if not shortcut.is_file():
        raise RuntimeError("the current user's Start menu shortcut is missing")
    digest = hashlib.sha256(shortcut.read_bytes()).hexdigest()
    if account.get("LegacyShortcutLog") != 0 or account.get("ShortcutHash", "").lower() != digest:
        raise RuntimeError("Setup did not record ownership of the Start menu shortcut")


def check_payload(bundle, installed):
    for source in bundle.rglob("*"):
        relative = source.relative_to(bundle)
        if source.is_file() and relative.parts[0] in (
                "bridge", "licenses", "web", "tern.exe", "tern-server.exe", "tern-tailnet.exe"):
            target = installed / relative
            if not target.is_file() or not filecmp.cmp(source, target, shallow=False):
                raise RuntimeError(f"installed payload differs: {relative}")
    # The names of the web client's files change with each build.
    for target in (installed / "web").rglob("*"):
        relative = target.relative_to(installed)
        if not (bundle / relative).exists():
            raise RuntimeError(f"Setup left a file of another build: {relative}")


def check_registration(installed, shortcut):
    import winreg

    account = registration(winreg.HKEY_CURRENT_USER, winreg.KEY_WOW64_64KEY)
    if account is None or Path(account["InstallLocation"]) != installed:
        raise RuntimeError("the current user's Installed apps entry is missing or points elsewhere")
    if any(registration(winreg.HKEY_LOCAL_MACHINE, view) for view in
           (winreg.KEY_WOW64_64KEY, winreg.KEY_WOW64_32KEY)):
        raise RuntimeError("an all-users Installed apps entry exists")
    check_shortcut_ownership(shortcut, account)

    powershell = Path(os.environ["SystemRoot"]) / "System32/WindowsPowerShell/v1.0/powershell.exe"
    command = (
        '$ErrorActionPreference="Stop"; '
        '[Console]::OutputEncoding=[Text.UTF8Encoding]::new($false); '
        '$link=$env:TERN_SMOKE_SHORTCUT; '
        '$target=(New-Object -ComObject WScript.Shell).CreateShortcut($link).TargetPath; '
        '$folder=(New-Object -ComObject Shell.Application).NameSpace((Split-Path -LiteralPath $link)); '
        '$item=$folder.ParseName([IO.Path]::GetFileName($link)); '
        '@{target=$target; appId=$item.ExtendedProperty("System.AppUserModel.ID")} | ConvertTo-Json -Compress'
    )
    output = subprocess.run(
        [str(powershell), "-NoProfile", "-NonInteractive", "-Command", command],
        env={**os.environ, "TERN_SMOKE_SHORTCUT": str(shortcut)},
        check=True, capture_output=True, encoding="utf-8", timeout=30,
    ).stdout.strip()
    properties = json.loads(output)
    if Path(properties["target"]) != installed / "tern.exe":
        raise RuntimeError("the Start menu shortcut does not open the installed tern.exe")
    if properties["appId"] != APP_ID:
        raise RuntimeError(f"the Start menu shortcut does not specify AppUserModelID {APP_ID}")
    return tuple(map(int, account["DisplayVersion"].split(".")))


def check_launch(installed, scratch):
    smoke = runpy.run_path(str(HERE / "smoke-windows.py"))
    for problem in smoke["problems"](installed):
        raise RuntimeError(problem)
    if smoke["servers"]():
        raise RuntimeError("a tern-server.exe already runs in this profile")
    node = shutil.which("node")
    if node is None:
        raise RuntimeError("Node is not on PATH")

    local = scratch / "AppData" / "Local"
    roaming = scratch / "AppData" / "Roaming"
    temporary = local / "Temp"
    for directory in (roaming, temporary):
        directory.mkdir(parents=True, exist_ok=True)
    root = Path(os.environ["SystemRoot"])
    env = {
        name: os.environ[name]
        for name in ("SystemRoot", "WINDIR", "ComSpec", "PATHEXT")
        if name in os.environ
    }
    env.update(
        HOME=str(scratch), USERPROFILE=str(scratch), LOCALAPPDATA=str(local), APPDATA=str(roaming),
        TEMP=str(temporary), TMP=str(temporary), TERN_KEYCHAIN="off",
        XDG_CONFIG_HOME=str(scratch / "config"), XDG_DATA_HOME=str(scratch / "data"),
        XDG_CACHE_HOME=str(scratch / "cache"), XDG_STATE_HOME=str(scratch / "state"),
        T3CODE_HOME=str(scratch / "t3code"),
        PATH=os.pathsep.join(map(str, (Path(node).parent, root / "System32", root))),
    )
    log = local / "tern" / "tern-server.log"
    previous = log.stat().st_size if log.is_file() else 0
    with (scratch / "tern.log").open("ab") as output:
        tern = subprocess.Popen(
            [str(installed / "tern.exe")], cwd=scratch, env=env, stdin=subprocess.DEVNULL,
            stdout=output, stderr=output,
        )
    try:
        def logged():
            if not log.is_file():
                return ""
            with log.open("rb") as stream:
                stream.seek(previous)
                return stream.read().decode("utf-8", errors="replace")

        def listening():
            if tern.poll() is not None:
                raise RuntimeError(f"installed tern.exe exited ({tern.returncode})")
            return smoke["LISTENING"] in logged()

        smoke["wait_for"]("installed server did not listen", smoke["START_TIMEOUT"], listening)
        if not (local / "tern/server/userdata/statev2.sqlite").is_file() or not smoke["servers"]():
            raise RuntimeError("the installed server did not keep running with its scratch database")
        smoke["check_web"](logged())
    finally:
        tern.kill()
        tern.wait(timeout=smoke["STOP_TIMEOUT"])
    smoke["wait_for"]("installed server did not stop", smoke["STOP_TIMEOUT"], lambda: not smoke["servers"]())


def run(args):
    import winreg

    local = shell_folder(0x001C)  # CSIDL_LOCAL_APPDATA, also used by the installer.
    shortcut = shell_folder(0x0002) / "tern.lnk"  # CSIDL_PROGRAMS.
    installed = local / "Programs" / "tern"
    data = local / "tern"
    if (any(os.path.lexists(path) for path in (installed, shortcut, data))
            or registration(winreg.HKEY_CURRENT_USER, winreg.KEY_WOW64_64KEY)
            or any(registration(winreg.HKEY_LOCAL_MACHINE, view) for view in
                   (winreg.KEY_WOW64_64KEY, winreg.KEY_WOW64_32KEY))):
        raise RuntimeError("tern data or an installation already exists. Use a fresh Windows profile")

    packager = runpy.run_path(str(HERE / "package-windows.py"))
    for bundle in (args.old_bundle, args.bundle):
        packager["validate_bundle"](bundle)

    args.logs.mkdir()
    with tempfile.TemporaryDirectory(prefix="tern-installer 김 ") as directory:
        scratch = Path(directory)
        foreign = b"user-owned shortcut fixture"
        shortcut.write_bytes(foreign)
        install(args.installer, args.logs / "refuse-shortcut.log", succeeds=False)
        check_shortcut_contents(shortcut, foreign)
        if installed.exists():
            raise RuntimeError("setup began installing despite the existing Start menu shortcut")
        shortcut.unlink()

        wrong = scratch / "wrong destination"
        install(args.old_installer, args.logs / "refuse-dir.log", f"/DIR={wrong}", succeeds=False)
        if wrong.exists() or installed.exists():
            raise RuntimeError("Setup wrote files despite the invalid installation path")

        installed.mkdir(parents=True)
        unrelated = installed / "unrelated.txt"
        unrelated.write_text("folder already in use", encoding="utf-8")
        install(args.old_installer, args.logs / "refuse-existing.log", succeeds=False)
        if not unrelated.is_file() or (installed / "tern.exe").exists():
            raise RuntimeError("Setup adopted a folder it does not own")
        unrelated.unlink()
        installed.rmdir()

        data.mkdir()
        settings = data / "settings.json"
        settings.write_bytes(b'{"fixture":"preserve me"}\n')
        state = data / "server" / "userdata" / "statev2.sqlite"
        state.parent.mkdir(parents=True)
        state.write_bytes(b"fake database")
        saved = {path: path.read_bytes() for path in (settings, state)}

        if args.iscc:
            check_node_detection(args.iscc, scratch)
            failure = failure_installer(args.iscc, args.bundle, scratch / "ownership",
                                        "UninstallKey", "ShortcutHash")
            backup_failure = failure_installer(args.iscc, args.bundle, scratch / "backup",
                                               "RecoveryKey", "PreviousShortcut")
            check_ownership_failure(failure, shortcut, args.logs / "ownership.log")
            install(args.old_installer, args.logs / "retry.log")
            version = check_registration(installed, shortcut)
            install(backup_failure, args.logs / "refuse-backup.log", succeeds=False)
            if check_registration(installed, shortcut) != version:
                raise RuntimeError("failed backup changed the existing installation")
            check_ownership_failure(failure, shortcut, args.logs / "direct-removal.log")
            uninstall(installed, args.logs / "remove-after-failure.log")
            if os.path.lexists(shortcut) or installed.exists():
                raise RuntimeError("uninstall after a failed upgrade left files behind")

        install(args.old_installer, args.logs / "install.log")
        old_version = check_registration(installed, shortcut)
        check_payload(args.old_bundle, installed)
        profile = scratch / "app smoke"
        check_launch(installed, profile)
        if args.iscc:
            check_ownership_failure(failure, shortcut, args.logs / "upgrade-ownership.log")

        # The CI baseline and current packages contain the same binaries. Prove
        # replacement independently of the version in the uninstall registry.
        (installed / "licenses" / "LICENSE.txt").write_bytes(b"old package contents")
        # Nor do they differ in the names of the web client's files, as two releases do.
        (installed / "web/dist/assets/index-00000000.js").write_bytes(b"script of an older build")
        install(args.installer, args.logs / "upgrade.log")
        if check_registration(installed, shortcut) <= old_version:
            raise RuntimeError("the upgrade did not register a newer version")
        check_payload(args.bundle, installed)
        check_launch(installed, profile)
        if any(path.read_bytes() != original for path, original in saved.items()):
            raise RuntimeError("installation or upgrade changed existing user data")

        unrelated.write_bytes(b"unmanaged program-directory file")
        uninstall(installed, args.logs / "uninstall.log")
        if shortcut.exists() or registration(winreg.HKEY_CURRENT_USER, winreg.KEY_WOW64_64KEY):
            raise RuntimeError("uninstall left a Start menu shortcut or Installed apps entry")
        if list(installed.iterdir()) != [unrelated]:
            raise RuntimeError("uninstall left managed files or removed the unmanaged file")
        if unrelated.read_bytes() != b"unmanaged program-directory file":
            raise RuntimeError("uninstall changed the unmanaged file")
        if any(path.read_bytes() != original for path, original in saved.items()):
            raise RuntimeError("uninstall changed existing user data")

        unrelated.unlink()
        installed.rmdir()
        if args.check_script:
            check_install_script(args.old_installer, installed)
            check_registration(installed, shortcut)
        else:
            install(args.old_installer, args.logs / "replacement-install.log")
        if args.iscc:
            check_ownership_failure(failure, shortcut, args.logs / "replacement-ownership.log")
        # Replace the owned shortcut and leave the replacement in place across both operations.
        shortcut.write_bytes(foreign)
        install(args.installer, args.logs / "replacement-upgrade.log")
        check_shortcut_contents(shortcut, foreign)
        uninstall(installed, args.logs / "replacement-uninstall.log")
        check_shortcut_contents(shortcut, foreign)
        if registration(winreg.HKEY_CURRENT_USER, winreg.KEY_WOW64_64KEY):
            raise RuntimeError("leaving the user's shortcut prevented the installer from being removed")
        # The installed app scenario runs after this, and starts without one.
        shortcut.unlink()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("old-installer", "old-bundle", "installer", "bundle", "logs"):
        parser.add_argument(f"--{name}", type=lambda path: Path(path).resolve(), required=True)
    parser.add_argument("--disposable-profile", action="store_true", required=True)
    parser.add_argument("--iscc", type=Path, help="also test Node detection and shortcut registry failures")
    parser.add_argument("--check-script", action="store_true",
                        help="also test install-windows.ps1 beside the old installer using pwsh")
    args = parser.parse_args()
    if os.name != "nt":
        parser.error("a disposable Windows 11 x86_64 environment is required")
    try:
        run(args)
    except (OSError, RuntimeError, ValueError, subprocess.SubprocessError) as error:
        sys.exit(f"smoke-windows-installer: {error}")
    print("smoke-windows-installer: install, launch, upgrade, uninstall and data preservation passed")


if __name__ == "__main__":
    main()
