# tern

tern is an unofficial Rust + GPUI desktop client derived from the T3 Code source code. It targets the macOS, Linux and Windows desktops alike. The systems it installs on are in `README.md` ("설치") and `docs/install.md`. Never use T3 Code's name, wordmark, logos or icons in the app or its assets (see the upstream TRADEMARK.md).

## Layout

Crates follow four layers as µFeatures, and dependencies point down only. What each crate holds, the rules, the graph (`docs/crates.svg`) and what stays where it is are in `docs/crates.md`; `scripts/check-layers.py` checks the layers in CI.

- **App**, `crates/app` (`tern`), `crates/state` and `crates/web`: the GPUI app, which composes the features in its window (`Desk`, with what needs GPUI in `Stage`), what the window knows, without GPUI, and what gives a page in a browser the same. UI comes from `gpui-kit`, which bundles a Zed GPUI snapshot and `gpui-component`.
- **Feature**, `crates/<feature>`, `<feature>-view` and `<feature>-interface`: one feature each: its GPUI-free logic, with fakes behind a `testing` feature where other crates need them; its views and text, with an example where it can run alone (`cargo run -p tern-<feature>-view --example <name>`); and what other features use of it.
- **Core**, `crates/core`, `backend` and `command-output`: the connection to a server and the state kept from it, ported from `upstream/packages/client-runtime`, and the small types several features share.
- **Foundation**, `crates/protocol`, `process-memory`, `mermaid`, `l10n` and `ui`: wire types ported from `upstream/packages/contracts`, how much memory a process uses, the drawing of Mermaid diagrams, the languages tern speaks, and the design system.
- `crates/server` and `crates/server-<area>`: the Rust port of `upstream/apps/server`, the server tern runs on this Mac on its own database, split by area into crates with tiers of their own (`docs/crates.md`); how tern runs it and the plan are in `docs/server.md`.
- `bridge/`: tern's Claude adapter, the Node program on the Claude Agent SDK that `tern-server` runs for Claude, with no upstream code. How it runs and ships is in `docs/server-orchestration.md` ("Provider bridge"); how the bridge moved into Rust is `docs/bridge-to-rust.md`.
- `tailnet/`: the Go helper, `tern-tailnet`, that joins the user's tailnet beside `tern-server`, without opening a port. Nothing starts it yet (`docs/remote-access.md`, "The helper"). Build and test it only through `scripts/bundle-tailnet.sh` and `scripts/check-tailnet.sh`.
- `UPSTREAM_REF`: the `opficdev/t3code` commit SHA that is the porting baseline.
- `upstream/`: gitignored shallow checkout of that commit. Fetch it with `./scripts/fetch-upstream.sh`. It is not a submodule, because upstream carries gitlinks without `.gitmodules` entries and a recursive submodule clone fails.

## Code

- Write code that is kind to the people who use it and read it, leaving no loose ends: handle every failure and edge case, and tell the user plainly what went wrong and what to do next. Someone who opens the code for the first time a year from now should understand it from the code and its comments alone. Take the extra time rather than cutting corners.
- A change that works is not finished. Before you push it, read the whole diff once as if someone else wrote it, and refine it. How to refine, and what comments and test names say, is in `docs/rust.md`.
- Keep OS-specific APIs (AppKit and WKWebView, GTK and WebKitGTK, Win32 and WebView2, Keychain, Secret Service and Credential Manager, Unix process groups and sockets) in a platform module behind `cfg(target_os = ...)`, `cfg(unix)` or `cfg(windows)`, so shared logic and the UI crates build on every platform, and give the platforms without one a fallback that says plainly what is missing.
- Keep features, UX, and UI behavior consistent across platforms: never implement or guard a shared feature, UX rule, or bug fix (such as shortcut remapping, input fallbacks, focus, or layout behavior) behind `cfg!(target_os = ...)` / `#[cfg(target_os = ...)]` for only one OS unless there is a genuine OS or engine limitation. Abstract only the platform-specific value or adapter (such as `cmd-enter` vs. `ctrl-enter` or native window chrome) and run the shared behavior identically on every supported OS.
- Put a module in `<module>.rs` beside its folder, never in `<module>/mod.rs`. Clippy's `mod_module_files` lint enforces it.
- Name what tern writes, sends or shows tern, not T3 Code. The former names it still reads are in `docs/server.md` ("Former names").
- How errors are handled, when a dependency or `unsafe` is acceptable, what a finished change has run and how it is reported are in `docs/rust.md`.
- How the window takes inputs, keeps state and gives views what they draw is in `docs/state.md`.

## Porting

- Treat `upstream/` as read-only reference. Never edit files in it.
- Port a type or feature only when tern needs it. Do not mirror whole upstream packages up front.
- Never run an upstream server against `~/.t3/userdata`. It is the developer's live T3 Code database. Use a separate base dir for test data.
- To run the upstream server for a test, install once in `upstream/` with Node 26.13.1 and pnpm 12.14.0 (`pnpm install --frozen-lockfile`), then run `node apps/server/src/bin.ts serve --base-dir <scratch dir> --host 127.0.0.1 --port <port>`. Get a bearer token with `node apps/server/src/bin.ts auth session issue --base-dir <same dir> --token-only`.
- `TERN_SERVER=ws://127.0.0.1:<port> TERN_TOKEN=<token> cargo run -p tern-core --example shell` prints that server's projects and threads.
- Files under `crates/protocol/tests/fixtures` are frames recorded from a real upstream server. Record new ones instead of writing JSON by hand, and replace local paths before committing.
- Bump the baseline in its own commit: `./scripts/fetch-upstream.sh --bump`, then `chore(upstream): bump to <sha>`.

## UI

- Build the UI as T3 Code does. Follow the Orca app only where `docs/ui.md` says the user asked for it.
- External tools and SDKs are found automatically, and the user can always set their path. See `docs/integrations.md`.
- Claude accounts and switching between them are in `docs/accounts.md`. Never touch the real Claude credential while testing.
- What a backup file takes to another computer, and that it never holds a credential, is in `docs/backup.md`.
- When a thread sounds, notifies and counts on the Dock icon is in `docs/notifications.md`.
- What a crash leaves for the next launch and what a crash report may hold are in `docs/crash-reports.md`.
- Korean text reads as a Korean app would say it, not as a translation. The rules are in `docs/l10n.md`.

## Commands

- Run: `cargo run -p tern` (build `tern-server` first, `cargo build -p tern-server`). It runs `tern-server` on its own folder as this Mac's server, with Node for the agents, and reads nothing of T3 Code's (`docs/server.md`). Servers on other machines are added from the connect form with a pairing link or an address and code. To test it, point `HOME` (on Windows `USERPROFILE` and `LOCALAPPDATA`) at a scratch folder, never the live one, with no `XDG_*_HOME` set to a live one, and set `TERN_KEYCHAIN=off` so it keeps tokens in that folder. Saved connection tokens normally use Keychain on macOS and Secret Service on Linux. The saved servers and this computer's server data are in tern's folder, which on macOS is `~/Library/Application Support/tern`; every OS's is in `docs/server.md` ("Where tern keeps its files"). For development, `TERN_SERVER` (such as `ws://127.0.0.1:3773`) and `TERN_TOKEN` override it.
- Check before pushing: `scripts/verify`. It formats, lints and tests only the crates the change affects. `--workspace` runs are CI's job: do not repeat them locally.
- In a round of feedback on the UI, show only the screens that changed in the chat first. Run `scripts/verify`, push, update the pull request and mark it ready once the user approved the final screens (`CONTRIBUTING.md`, "Names and body").
- Build through `scripts/cargo-slot cargo ...`, which caps the builds running on this machine at once (`CONTRIBUTING.md`, "Build slots").
- There are no git hooks, on purpose. Do not add any.

## CI

- CI is the last line of defense: what can break what a user installs is caught there. What each job guarantees, when it runs, what stays manual and how to add a check are in `docs/ci.md`; `check` is the one required status.
- CI runs on Linux, macOS and Windows, with clippy at `-D warnings`. A pull request runs macOS only when it changes code only macOS builds, the merge queue skips macOS so runner shortages do not stall merges, and pushes to `main` verify macOS across the whole workspace (`docs/ci.md`, "macOS on a pull request").
- If CI needs another system library for GPUI's Linux backend, add it to `scripts/ci-gpui-packages.sh`.
- Dependabot opens grouped monthly PRs for cargo and GitHub Actions. `gpui-kit` gets its own group because its API can change between releases.

## Versions and releases

- Versions are `1.YYYYMMDD.N`: the release date in Korea (KST), then the release count for that day starting at 0, so a same-day fix after `1.20261212.0` is `1.20261212.1`. Tags add a `v` prefix (`v1.20261212.0`).
- Releases go out on Saturdays (KST). Each has a milestone named for its version, which holds the issues planned for it (`CONTRIBUTING.md`, "Issues").
- Releases are tagged on `main`, with no release branches. How a release is cut, and how the macOS app is signed before and after notarization ends in March 2027, are in `docs/release.md`.
- Bump with **Release: Cut** in Actions, which runs `./scripts/bump-version.sh` and opens the release pull request (`docs/release.md`). The script updates `Cargo.toml` and `Cargo.lock`. Do not edit the version by hand.
- `.github/workflows/release.yml` smoke-tests the macOS bundle, Linux packages and Windows installer on manual runs from `main` without uploading. On a validated tag all three platforms must pass testing and checksum signing before the workflow publishes the latest release. Approval of the `release` environment is the last human step. A release that lacks a platform goes out as a prerelease, since the README links to every platform's installer in the latest release. Keep what `install-linux.sh` downloads pinned to the tag ([release workflow](docs/ci.md#release-workflow)). `./scripts/bundle-macos.sh --install` builds and copies `tern.app` to `/Applications` locally.

## Git

- `main` takes changes through PRs only, squashed in through the merge queue. The PR title becomes the commit title. Organization access, visibility, outside contributions and the rulesets are in `docs/repository.md`.
- Split a PR's commits into logical steps. See `docs/git.md`.
- The rules every PR follows, for people and agents, are in `CONTRIBUTING.md`.
- Branches: `feat/...`, `fix/...`, `chore/...`.
- PR titles follow Conventional Commits with a crate scope, like upstream: `feat(app): ...`, `fix(protocol): ...`.
- Issues take the same titles, with layer and kind labels and a release milestone. The rules are in `CONTRIBUTING.md` ("Issues").
- Write `@codex` only in a `@codex review` comment, never in a PR or issue title, body or other comment.
- Commit `Cargo.lock`. CI builds with `--locked`.
- Do not create remote repositories, push, or change repository settings unless explicitly asked.

## Delegated fixes and review rounds

- Treat a subagent's or delegate's fix as a draft, not a finished change. Do not push it or request a re-review (such as `@codex review`) as soon as it comes back.
- Before pushing, review it yourself:
	- Read the whole diff and check that it fixes the finding without changing behavior that should stay.
	- Search the codebase for the same class of problem in other places: sibling call sites, other hooks or implementations of the same trait, the same pattern in lower or upper stacked branches. Do not stop at the line the reviewer pointed to.
	- Look for new problems the change introduces (ordering, races, error paths, lock scope).
- Fix what you find yourself. Delegate only work that is large or needs a context you do not have, and then review its result the same way.
- Run the checks (format, lint, tests, and the integration tests the change touches), then push once and request one re-review that covers everything.
- In the reply on the review thread, list the other places you fixed, so the reviewer does not report them again.
