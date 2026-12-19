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

- **Your subscriptions.** tern does not sell tokens. It runs the agents you are already signed in to.
- **Every agent in one place.** Pick a different agent and model for each thread. Add several Claude accounts and, when one reaches its usage limit, switch to another and carry on in the same conversation.
- **Git built in.** Each thread can work in its own worktree, so threads in the same repository never mix their changes. Review the changes file by file, commit, and open a pull request. The pull request and issue pages show at a glance whether the thread on each item is waiting for you or has failed.
- **Your tools beside it.** Open a terminal, a browser in the right panel, and the iOS Simulator or Android Emulator screen without leaving the app. The iOS Simulator needs macOS.
- **Remote work.** Connect to a tern server running on another computer with a pairing link, or an address and a code, and work with that computer's projects and threads.
- **Fast.** Built with Rust and [GPUI](https://gpui.rs), not Electron. The server is Rust too and runs alongside the app on your computer.
- **Open source.** The source code is available under [AGPL-3.0](LICENSE).

## Install

| Platform | How |
| --- | --- |
| macOS | Open [tern-macos-arm64.dmg](https://github.com/terndotdev/tern/releases/latest/download/tern-macos-arm64.dmg) and drag `tern.app` to `Applications` |
| Linux | From the [latest release](https://github.com/terndotdev/tern/releases/latest), install the `.deb` on Ubuntu 24.04 or 26.04, or the `.pkg.tar.zst` on Arch Linux or CachyOS. [Installing on Linux](docs/linux-release.md) has an installer that checks the signature first |
| Windows | Not supported yet |

On macOS, tern runs on Apple silicon Macs. The app is notarized by Apple, so it opens right after you download it. The Linux packages are for x86_64.

When a new version comes out, install it the same way: replace the app on macOS, or install the new package on Linux. Your saved connections and threads stay.

tern runs the Codex, Claude Code and Antigravity installed on your computer, with the accounts you signed in to. The first time you open it, the `Providers` section of Settings can install each agent and sign you in.

### Verify your download

Each release carries a checksum file per platform (`SHA256SUMS-macos`, `SHA256SUMS-linux`), its signature (`.sig`) and the signing key `tern-release.asc`. Check that your file matches the checksums and that the checksum file is signed by the key with this fingerprint:

```text
B796 37B7 0295 E3DE 97E0  E815 729C 5633 9AF5 D111
```

## Feedback

Found a bug or want a feature? Tell us in [Issues](https://github.com/terndotdev/tern/issues). If you want to contribute code, read [CONTRIBUTING.md](CONTRIBUTING.md) first.

## License

tern is licensed under [AGPL-3.0-only](LICENSE). Code ported from T3 Code keeps its [MIT notice](licenses/T3-CODE).

## Trademarks

The T3 Code name, wordmark, logos and app icons belong to T3 Tools, Inc., and tern does not use them ([T3 Code trademark policy](https://github.com/pingdotgg/t3code/blob/main/TRADEMARK.md)). The tern name and logo belong to this project. If you fork and distribute tern, use your own name and logo, and make it clear that your project is not the official tern.
