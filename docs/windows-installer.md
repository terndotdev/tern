# Windows installer development

To install tern, start from [Installing tern](install.en.md#windows). This page
covers verifying a release, building the setup program and testing it.

The unsigned setup program targets Windows 11 x86_64. It packages the folder
from [the Windows ZIP build](windows.md), including the three executables, the
Claude adapter, the web client and licenses. Setup and removal work without
Node. Install Node 18.14 or later separately for the desktop app to start the
local server. Setup does not download Node or start tern.

On the interactive finish page, Setup offers **Download Node.js** if it
cannot confirm a compatible Node. The link opens the official download page
only when selected. You can finish without following it and select an
existing installation in **Settings → Local server**. Silent installs and
updates skip the check. A shortcut error takes precedence over the offer.

Setup follows the local server's automatic search order on fixed local drives,
including PATH, nvm-windows, Program Files, mise, Volta and fnm. It checks the
first candidate's Windows file version without running it or reading saved
settings.
A wrapper or a build without version metadata can therefore prompt the offer
even if it works in tern.

Inno Setup provides a non-elevated install mode, a Start menu shortcut, an
Installed apps entry, an uninstall log and silent operation. Using these
features keeps Windows registration and removal in the installer tool and adds
no Rust dependency. The stable application identifier lets the same installer
upgrade an existing installation in place.

## Verify a release

Choose a [release](https://github.com/terndotdev/tern/releases) that includes
Windows files. The installer has no Authenticode signature. The OpenPGP
signature covers the checksums of both the installer and the PowerShell
script. For branch builds, follow [Windows](windows.md).

Download `tern-windows-x86_64.exe`, `SHA256SUMS-windows`,
`SHA256SUMS-windows.sig` and `tern-release.asc` from the same release.
For the optional PowerShell installer, download `install-windows.ps1` too.
Use GnuPG in a new directory for keys. In PowerShell, run each command
separately and stop on any error.

```powershell
$keys = New-Item -ItemType Directory -Path (Join-Path $env:TEMP ([guid]::NewGuid().ToString()))
gpg --homedir $keys.FullName --import .\tern-release.asc
gpg --homedir $keys.FullName --no-auto-key-retrieve --verify .\SHA256SUMS-windows.sig .\SHA256SUMS-windows
Get-Content .\SHA256SUMS-windows
Get-FileHash .\tern-windows-x86_64.exe -Algorithm SHA256
```

Require a good signature and compare the signer's full primary fingerprint
with the [release key pin](release.md#platform-contract) from a trusted
checkout. Check the installer hash against its line in the signed file.
Verify the script the same way with `Get-FileHash .\install-windows.ps1`
before using it. The script runs the installer beside it and checks the
installer hash again. Pass the 64 hex digits from the installer's line as
`-Sha256`. Use `-Silent` for unattended installation.

## Build the setup program

On Windows, use Python 3.11 or later, Inno Setup 7.1 and an unpacked
`scripts/bundle-windows.sh` output. For example, from PowerShell:

```powershell
python scripts/package-windows.py .\tern-windows-x86_64 .\installer --iscc 'C:\Program Files\Inno Setup 7\ISCC.exe'
```

The output directory is new and contains `tern-windows-x86_64.exe`. The packager
checks that the app uses the GUI subsystem and the server uses the console
subsystem. A release build of the app opens without a console. Debug builds
keep their console for diagnostics.

## Try install, upgrade and uninstall

Run the installer as the current user and open tern from Start. It installs
under `%LOCALAPPDATA%\Programs\tern`. Quit tern before running a newer installer
or removing it from **Settings → Apps → Installed apps**. The uninstaller uses
its log to remove installed files. The web client's files have new names in each
build, so an upgrade deletes the `web` folder there before it copies the new one.
Settings, the project list and server data under
`%LOCALAPPDATA%\tern` stay on disk. To discard that data, quit tern and remove
that separate data folder yourself.

If a ZIP build or another app already uses the Start menu name `tern`, rename
that shortcut before the first install. Upgrades keep existing shortcuts.
Uninstall removes the shortcut only when it still matches the one Setup created.
Some earlier development installers logged unconditional shortcut removal. After
upgrading one of those builds, rename any remaining unverified `tern` shortcut
before removing the app.

If Setup cannot create the Start menu shortcut or save its ownership, it
reports an incomplete installation and exits with code `10`. The files and
Installed apps entry are already in place. Run Setup again to retry, or use
Installed apps to remove tern. Inno Setup replaces the uninstall key during
an upgrade, so Setup first saves the installation path, shortcut path and
verified shortcut hash under `HKCU\Software\dev.tern.tern.setup`. If that
write fails, the upgrade stops before replacing files. A retry or removal
uses this record only when the normal hash is missing and both paths and
the shortcut bytes still match. Successful registration, removal and a
fresh install clear the record.

Use a disposable Windows 11 x86_64 VM or runner with a fresh profile for the
unattended check. Give it two versions of the installer with shortcut ownership
tracking and their original bundles. Install Node first. Keep any provider
accounts outside the VM.

```powershell
python scripts/smoke-windows-installer.py --disposable-profile `
  --old-installer .\old-setup\tern-windows-x86_64.exe --old-bundle .\old-bundle `
  --installer .\installer\tern-windows-x86_64.exe --bundle .\tern-windows-x86_64 `
  --logs .\installer-smoke-logs --iscc 'C:\Program Files\Inno Setup 7\ISCC.exe'
```

The check reads the current user's shortcut and uninstall registration, compares
installed files to the bundles, starts the GUI and its local server on the same
scratch profile across the upgrade, opens the web client each time, checks that
no file of an older client is left, and checks that upgrade and removal preserve
fake data separately in the disposable Windows profile. It also checks that
Setup refuses a shortcut collision and preserves a replaced shortcut.
With `--iscc`, the check compiles throwaway installers that fail the
recovery or ownership write. It checks refusal before upgrade, exit code
`10` after a failed ownership write, removal with and without a retry,
fresh installation and preservation of a shortcut replaced between attempts.
It also checks Node detection with versioned fixtures, including an older
Node first on PATH, the minimum supported version, a script shim, nvm and
fnm.
The shortcut uses `dev.tern.tern` as its AppUserModelID, matching Windows notifications.
It leaves the fake data and logs for inspection. Also try the interactive
installer from a standard-user account on Windows 11, confirm the UAC and
SmartScreen behavior and verify that launching tern leaves no console window.

To test a shortcut failure in a disposable profile, build a second installer
from a scratch copy of the script with the `[Icons]` entry omitted. Run it with
`/VERYSILENT /SUPPRESSMSGBOXES /NORESTART` and check for exit code `10` and
no Start menu shortcut. Run the unmodified installer over it. Check for exit
code `0`, a working shortcut and removal of that shortcut on uninstall.
