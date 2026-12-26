# Installing tern

[한국어](install.md) | English

tern runs a local server alongside the app. On macOS and Windows, install [Node.js](https://nodejs.org) 18.14 or later separately for that server. On Linux, the package manager installs Node.js with tern.

## macOS

tern runs on Apple silicon Macs.

1. Download [tern-macos-arm64.dmg](https://github.com/terndotdev/tern/releases/latest/download/tern-macos-arm64.dmg).
2. Open the file and move tern to the Applications folder.
3. Open tern from the Applications folder. The app is notarized by Apple, so it opens right away. If macOS says the app was downloaded from the internet, choose **Open**.

## Linux

The packages are for x86_64.

**Ubuntu 24.04, 26.04**

1. Download [tern-linux-amd64.deb](https://github.com/terndotdev/tern/releases/latest/download/tern-linux-amd64.deb).
2. Install the package from the folder you downloaded it to.

	```bash
	sudo apt install ./tern-linux-amd64.deb
	```

**Arch Linux, CachyOS**

1. Download [tern-linux-x86_64.pkg.tar.zst](https://github.com/terndotdev/tern/releases/latest/download/tern-linux-x86_64.pkg.tar.zst).
2. Install the package from the folder you downloaded it to.

	```bash
	sudo pacman -U ./tern-linux-x86_64.pkg.tar.zst
	```

Once installed, open tern from the application menu or run `tern-desktop` in a terminal.

You can [verify the package's OpenPGP signature and checksum](linux-release.md#verify-a-package-you-downloaded) before you install it. [Linux packages](linux-release.md) also has a script that verifies and installs in one go, and how to remove tern.

## Windows

You can install tern for your Windows account on Windows 11 x86_64 without administrator privileges.

1. Download [tern-windows-x86_64.exe](https://github.com/terndotdev/tern/releases/latest/download/tern-windows-x86_64.exe). Get `SHA256SUMS-windows`, `SHA256SUMS-windows.sig` and `tern-release.asc` from [the same release](https://github.com/terndotdev/tern/releases/latest).
2. [Verify the OpenPGP signature](windows-installer.md#verify-a-release) on `SHA256SUMS-windows`, then run this in PowerShell. The hash must match the installer's entry in `SHA256SUMS-windows`.

	```powershell
	Get-FileHash .\tern-windows-x86_64.exe -Algorithm SHA256
	```

3. Run the installer. It has no Authenticode signature, so SmartScreen may warn you. Choose **More info → Run anyway** only after checking the source and the file.
4. If the finish page shows **Download Node.js**, Setup could not confirm Node.js 18.14 or later. If you do not have it, follow the link to install it. If you do, open tern and choose its path in the `Local server` section of Settings.
5. Open tern from the Start menu.

[Windows installer](windows-installer.md#try-install-upgrade-and-uninstall) says where tern is installed and how to remove it.

## First launch

tern runs the Codex, Claude Code and Antigravity installed on your computer, with the accounts you signed in to. If one is missing, the `Providers` section of Settings can install it and sign you in.

## Updates

The `About` section of Settings checks for a new version and installs it. To install one yourself, quit tern and follow the same steps as the first time. Your saved connections and threads stay.
