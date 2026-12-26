<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/icons/tern-dark.svg">
    <img src="assets/icons/tern-light.svg" width="80" height="80" alt="tern logo">
  </picture>
</p>

<h1 align="center">tern</h1>

<p align="center">A native desktop app that runs several coding agents side by side.</p>

<p align="center">
  <a href="https://github.com/terndotdev/tern/releases/latest/download/tern-macos-arm64.dmg"><strong>Download</strong></a> |
  <a href="https://github.com/terndotdev/tern/releases">Releases</a> |
  <a href="https://github.com/terndotdev/tern/issues">Issues</a>
</p>

<p align="center"><a href="README.md">한국어</a> | English</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset=".github/readme/hero-dark.en.webp">
    <img src=".github/readme/hero-light.en.webp" width="100%" alt="The tern desktop app. The sidebar lists Codex threads that are working, waiting for approval and done, each with its branch. The middle shows a finished thread that added a rate limit to a search API, with its summary, code and a table of checks. The right panel shows the diff of the three files it changed.">
  </picture>
</p>

tern runs the coding agents installed on your computer and brings their work into one fast window. Fix a bug in one thread while another builds a feature, and get a notification when each one finishes.

It works with Codex, Claude Code and Antigravity. If an agent is installed and signed in on your computer, tern uses it as it is.

> tern is an **unofficial** project built from the [T3 Code](https://github.com/pingdotgg/t3code) source code. It is not affiliated with, endorsed by or maintained with T3 Tools, Inc.

## What you get

- **Your subscriptions.** tern runs the agents you are already signed in to.
- **Every agent in one place.** Pick a different agent and model for each thread. Add several Claude accounts and, when one reaches its usage limit, switch to another and carry on in the same conversation.
- **Git built in.** Each thread can work in its own worktree, so threads in the same repository never mix their changes. Review the changes file by file, commit, and open a pull request. The pull request and issue pages show at a glance whether the thread on each item is waiting for you or has failed.
- **Your tools beside it.** Open a terminal, a browser in the right panel, and the iOS Simulator or Android Emulator screen without leaving the app. The iOS Simulator needs macOS.
- **Fast.** Built with Rust and [GPUI](https://gpui.rs), not Electron. The server is Rust too and runs alongside the app on your computer.
- **Open source.** The source code is available under [AGPL-3.0](LICENSE).

## Install

| OS | How |
| --- | --- |
| macOS | Download [tern-macos-arm64.dmg](https://github.com/terndotdev/tern/releases/latest/download/tern-macos-arm64.dmg) |
| Ubuntu 24.04, 26.04 | Install the `.deb` package from the [latest release](https://github.com/terndotdev/tern/releases/latest) |
| Arch Linux, CachyOS | Install the `.pkg.tar.zst` package from the [latest release](https://github.com/terndotdev/tern/releases/latest) |
| Windows 11 x86_64 | Download `tern-windows-x86_64.exe` from the [latest release](https://github.com/terndotdev/tern/releases/latest) ([installation guide](#install-on-windows)) |

On macOS, tern runs on Apple silicon Macs. The app is notarized by Apple, so it opens right after you download it. The Linux packages are for x86_64. [Installing on Linux](docs/linux-release.md) has the details.

When a new version comes out, install it the same way. Your saved connections and threads stay.

tern runs the Codex, Claude Code and Antigravity installed on your computer, with the accounts you signed in to. The first time you open it, the `Providers` section of Settings can install each agent and sign you in.

### Install on Windows

You can install tern for your Windows account without administrator privileges. Install [Node.js](https://nodejs.org) 18.14 or later separately to run the local server.

1. Download `tern-windows-x86_64.exe` from the [latest release](https://github.com/terndotdev/tern/releases/latest). Get `SHA256SUMS-windows`, `SHA256SUMS-windows.sig` and `tern-release.asc` from the same release.
2. [Verify the OpenPGP signature](docs/windows-installer.md#verify-a-release) on `SHA256SUMS-windows`. In PowerShell, run `Get-FileHash .\tern-windows-x86_64.exe -Algorithm SHA256` and check that the hash matches the installer's entry in `SHA256SUMS-windows`.
3. Run the installer. It has no Authenticode signature. If SmartScreen warns you, choose **More info → Run anyway** only after checking the source and the file. Once installed, open tern from the Start menu.

## Code map

Built with Rust and [GPUI](https://gpui.rs). The [Rust server](docs/server.md) manages threads, Git and terminals, and runs Codex and Antigravity. Claude Code runs through a [Node.js adapter](bridge/) on the [Claude Agent SDK](docs/integrations.md#the-claude-agent-sdk). The [web client](web/) uses React and TypeScript.

[![tern code map](https://raw.githubusercontent.com/terndotdev/tern/crate-map/crate-map.svg)](https://raw.githubusercontent.com/terndotdev/tern/crate-map/crate-map.svg)

Each block's area is its number of lines of code, and each thin line inside a file is one line of code. Read the map alongside [what each crate does and depends on](docs/crates.md). CI redraws it with [its script](scripts/crate-map.py) each time a change lands on `main`.

## Feedback

Found a bug or want a feature? Tell us in [Issues](https://github.com/terndotdev/tern/issues). If you want to contribute code, read [CONTRIBUTING.md](CONTRIBUTING.md) first.

## License

tern is licensed under [AGPL-3.0-only](LICENSE). Code ported from T3 Code keeps its [MIT notice](licenses/T3-CODE).

## Trademarks

The T3 Code name, wordmark, logos and app icons belong to T3 Tools, Inc., and tern does not use them ([T3 Code trademark policy](https://github.com/pingdotgg/t3code/blob/main/TRADEMARK.md)). The tern name and logo belong to this project. If you fork and distribute tern, use your own name and logo, and make it clear that your project is not the official tern.
