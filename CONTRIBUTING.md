# Contributing

tern is an unofficial desktop client derived from T3 Code, for the macOS, Linux and Windows desktops alike. Work on it starts from an issue. An issue assigned to you is the brief for that work. If it leaves something out, or something blocks you, ask in a comment instead of guessing. Outside contributors work from a fork ([Outside contributions](docs/repository.md#outside-contributions)).

This page holds the rules every issue and pull request follows, whether a person or an agent writes it. The details live in the docs it links:

- [docs/git.md](docs/git.md): commits, size, stacks, merging and cleaning up after.
- [docs/ci.md](docs/ci.md): what CI checks.
- [docs/performance.md](docs/performance.md): how to benchmark a change, and what its numbers can be compared with.
- [docs/release.md](docs/release.md): how a release is cut and how the macOS app is signed.
- [docs/crates.md](docs/crates.md): where code goes.
- [SECURITY.md](SECURITY.md): credentials and trust boundaries.
- [docs/repository.md](docs/repository.md): who has access, outside contributions from a fork, and the rulesets that guard branches.

## License

Contributions to tern are licensed under [AGPL-3.0-only](LICENSE). Parts ported from T3 Code retain their [MIT notice](licenses/T3-CODE).

## Setup

- **Rust:** rustup picks the version from `rust-toolchain.toml`.
- **macOS:** Xcode, for the Metal shader compiler. `tern.app` is built on macOS.
- **Linux:** the app and the server crates build and run, as CI does, with the system libraries GPUI links against. The browser preview needs GTK 4.10 or later with its Wayland backend and WebKitGTK 6.0 (WebKitGTK 2.40 or later), including on an X11 desktop. `scripts/ci-gpui-packages.sh` lists the development packages by their Debian and Ubuntu names. Desktop parity and packaging are #490.
- **Windows:** Windows 11 x86_64 with rustup, Visual Studio Build Tools (the "Desktop development with C++" workload, for the MSVC linker and the Windows SDK) and Git. The workspace builds and its tests pass there, as the `windows-*` CI jobs check, except the ones `scripts/windows-test-skips.txt` lists as not ported yet (run them with `cargo nextest run --workspace -E "$(python scripts/windows-test-filter.py)"`). To try tern without developer tools, [verify the per-user installer](docs/windows-installer.md#verify-a-release) from a release that includes Windows or [test a branch build](docs/windows.md). Install Node 18.14 or later separately for the local server. To [build the installer](docs/windows-installer.md), use Python 3.11 or later and Inno Setup 7.1.
- **Platform code:** OS-specific APIs stay behind platform modules ([CLAUDE.md](CLAUDE.md#code)).
- **upstream:** fetch the reference checkout with `./scripts/fetch-upstream.sh` when you port. Treat `upstream/` as read-only. Building, checking and bundling tern need none of it: since step 18p the Claude adapter holds no upstream code.
- **Claude adapter:** `bridge/` needs Node 22.18 or later and npm to run from source and to check: `npm ci --omit=optional` in `bridge/`, then `scripts/check-bridge.sh`. The packed adapter that `tern.app` carries runs on Node 18.14 or later, the Claude Agent SDK's floor, and CI checks the pack there. The pack never holds the SDK, which the person installs ([integrations](docs/integrations.md#the-claude-agent-sdk)).
- **Tailnet helper:** `tailnet/` needs the version of Go its `go.mod` names and no C toolchain. Building a package of tern (`scripts/bundle-macos.sh`, `bundle-linux.sh`, `bundle-windows.sh`) or checking the helper needs it, and nothing else in the repository does. `TERN_GO` names Go when it is not on `PATH`. Always go through `scripts/check-tailnet.sh` and `scripts/bundle-tailnet.sh`: they pass the build options without which the helper would open ports, and it does not compile without them.
- **Run from source:** `cargo build -p tern-server`, then `cargo run -p tern`. With the Claude adapter, run `npm ci --omit=optional` in `bridge/` first. On Linux, saved server connections need a desktop keyring with Secret Service ([server](docs/server.md#credential-storage-on-linux)).
- **Server tests that need Node:** a few of `tern-server`'s tests run Node, and some of them the Claude adapter from source, so they need Node and the adapter's packages (`npm ci --omit=optional` in `bridge/`).

## Web client

Use Node 26.13.1 and npm. From the repository root, start a local server on
the loopback address the Vite proxy expects. Use an empty base folder.

```sh
scripts/cargo-slot cargo build -p tern-server --locked
target/debug/tern-server --own "$(mktemp -d)" --listen 127.0.0.1:4319 --no-dev-session
```

In another terminal, run `scripts/build-web-state`, which builds the desktop's
rules for the browser and [is run again](docs/web.md#build-it) when a crate under
`tern-web` changes. Then run `cd web && npm ci && npm run dev` and open the local
URL Vite prints. The [web client](docs/web.md) can pair with that server and list its threads. Stop both processes with Ctrl-C.

From `web/`, run `npm run lint`, `npm run typecheck`, `npm test` and
`npm run test:browser` before pushing. The last builds the client and uses it in
Chromium and WebKit without a window ([Tests](docs/web.md#tests)). Install those
once per Playwright version with
`npx playwright install --only-shell chromium webkit`.
`PLAYWRIGHT_BROWSERS_PATH` puts them in a folder of your choice.

## Build machine

On macOS, a few system settings cost more build and test time than most code changes. They are settings of the machine, not of the repository, so each person sets them once on each machine that runs builds or agents. Each one trades something away, so read what it does before you turn it on.

- **Developer Tools exemption.** macOS checks every newly linked executable the first time it runs (syspolicyd and XProtect). Each rebuilt test binary is new, and a workspace test run starts more than a hundred of them. Without the exemption, the first launch of a small fresh binary takes about 0.2 to 0.3 s instead of 3 ms, and larger binaries take longer.
	- Run `spctl developer-mode enable-terminal`. It adds Terminal to System Settings > Privacy & Security > Developer Tools.
	- In that pane, turn on the terminal you build in and add the app that starts the agents, then quit and reopen them. The exemption covers every process those apps start.
	- Exempt only apps you trust: whatever they run skips these checks.
	- To check, build a fresh binary and time its first and second runs. With the exemption, both take a few milliseconds:

	```sh
	dir=$(mktemp -d) && printf 'fn main() {}\n' > "$dir/m.rs" && rustc "$dir/m.rs" -o "$dir/m"
	time "$dir/m"; time "$dir/m"
	```

- **Spotlight and Time Machine.** Target folders take tens of gigabytes and change on every build, and neither index nor backup has any use for them.
	- Spotlight: on a volume that holds only build output, `sudo mdutil -i off <volume>`. Anywhere else, add the target folder under System Settings > Spotlight > Search Privacy. `mdutil -s <volume>` shows whether a volume is indexed.
	- Time Machine: `tmutil addexclusion <folder>`. The exclusion stays with the folder when it moves, and `tmutil isexcluded <folder>` shows it.
	- Keep every target folder under one excluded parent (`CARGO_TARGET_DIR=<parent>/<worktree>`), so new worktrees are covered without another step.
- **rust-analyzer in agent worktrees.** Each rust-analyzer instance that checks the whole workspace takes several gigabytes of memory and competes with the agent's own builds for the target folder lock. In a worktree an agent works in, turn it off, or set `rust-analyzer.check.workspace` to `false` and `rust-analyzer.cargo.targetDir` to `true` (or a folder of its own), so it checks only the open crate and builds into its own folder.
- **Target folder on an external drive.** An external drive frees the internal SSD, but a slow drive or a USB link can make linking slower. Measure before choosing: run `scripts/measure-loop.py` on a few crates with the target folder in each place ([Edit loop](#edit-loop)). Keep the place with the shorter edit loop, and give each worktree its own target folder wherever it is, since two builds sharing one folder wait on each other.

### Build slots

Several worktrees that build at once run out of memory and all slow down, so builds share a few slots on the machine. Put `scripts/cargo-slot` in front of a cargo command that builds, or of a script that does:

```sh
scripts/cargo-slot cargo test -p tern-git --locked
```

It waits for a free slot, naming the worktree and command that hold each one, and frees its own when the command ends or is stopped. `scripts/verify` takes a slot for each of its builds by itself.

- `TERN_CARGO_SLOTS` sets how many builds run at once: 2 by default, 0 for no limit. Set it to the same number everywhere.
- A build in a slot uses about 60% of the performance cores, unless `CARGO_BUILD_JOBS` is already set.
- `cargo run` would keep the slot until the app quits. Build through a slot, then run the app without one.
- The locks are in `~/Library/Caches/tern/cargo-slots` (`~/.cache/tern/cargo-slots` on Linux and Windows), where `~` is the account's own folder also when `HOME` or `USERPROFILE` is a scratch folder. Nothing there needs cleaning up.

### Seed target folder

A new worktree whose target folder is empty compiles every dependency first. On macOS, keep one built target folder, the seed, and start each worktree's from an APFS clone of it, which takes seconds and almost no space until its files change:

```sh
export TERN_SEED_DIR=<parent>/seed     # on the APFS volume that holds the worktrees' target folders
scripts/seed-target.py                 # build the seed, unless it is current
CARGO_TARGET_DIR=<parent>/<worktree> scripts/seed-target.py --clone
scripts/seed-target.py --check         # whether the seed fits this checkout (exit code 1: it does not)
```

- The seed is current while `Cargo.lock`, the toolchain, the `[profile.*]` sections of `Cargo.toml` and the compiler flags in the environment (`RUSTFLAGS`, `CARGO_PROFILE_*`) are the ones it was built with. When a merge changes one, update a checkout of `main` and run `scripts/seed-target.py` there again. It does nothing while the seed is current, so it can run after every merge.
- A rebuild starts from an empty folder and replaces the seed when it is done, so objects of old dependencies never pile up in it. It takes about 20 minutes and 30 GB on an external SSD, with the old seed kept until it is done, so clones go on meanwhile.
- It holds the workspace's build, lints and tests, and each crate's lints on their own, because Cargo picks other features for a dependency when a command names one crate. The first `cargo test -p <crate>` in a clone can still compile some dependencies.
- `--clone` fills only an empty or new folder. When there is no seed, the seed is for another toolchain, profile or flags, or the volume cannot clone, it says so and leaves the folder empty, and the first build compiles everything. A seed whose `Cargo.lock` alone is old is still cloned, since most dependencies in it are still good.

### Edit loop

`scripts/measure-loop.py` times what an edit costs in each crate, so a change meant to make builds faster has a number from before and after it. For each crate it adds a private function to a leaf module, times clippy and the tests, and takes the edit back. Then it times the builds of `tern` and `tern-server` after an edit to `tern-protocol`, and their build from an empty folder, whose `cargo --timings` report it keeps.

```sh
export CARGO_TARGET_DIR=<parent>/<worktree>    # one no other worktree uses
scripts/measure-loop.py                        # every crate, which takes hours
scripts/measure-loop.py tern-git tern-git-view # only these, without the builds of the apps
```

- It needs `cargo-nextest` (`cargo install cargo-nextest --locked`), and sets the scratch `HOME` and `TERN_KEYCHAIN=off` itself.
- It prints a Markdown table and keeps it with `results.json` and `timings.html` in `measure-loop/<time>` in the target folder. Put the numbers in the issue or pull request they are for, not in the repository.
- Compare runs from one machine, with the same target volume and build slots, and with nothing else building. Each number is one run, so measure again before trusting a small difference.
- Leave the worktree alone meanwhile: it edits a source file of each crate. When it is killed (`kill -9`), `git diff` shows the `tern_measure_loop_edit` function it left.

## Issues

An issue is the brief for the work it asks for, so write it to be done without further instructions. The templates in [.github/ISSUE_TEMPLATE](.github/ISSUE_TEMPLATE) lay out the body.

- **Title:** Conventional Commits with a crate or area scope, as a pull request's, for example `fix(ui): ...`, `feat(devices-view): ...` or `refactor(server): ...`. Use `docs`, `chore` or `test` for work that changes no behavior. Several scopes are separated by commas, as in `refactor(server,app): ...`.
- **Text:** in English, as pull requests.
- **Body:**
  - A bug: the steps to reproduce, what happens and what should, and the platform it shows on.
  - A feature or a change: a summary, the details with the files and lines involved, and how to verify it.
  - **Platform:** when the work needs macOS, a real device or one platform to check, say so under `## Platform`, for example macOS-only code signing, or Linux-only layout, so it goes to someone who can check it.
  - Name related issues and pull requests (`Follow-up to #<n>`).
- **Labels:** every issue gets at least one layer label and one kind label.
  - Layers, by the crates the work touches ([docs/crates.md](docs/crates.md)), as many as apply: `app` (`crates/app`), `feature` (`crates/<feature>`, `-view` and `-interface`), `core` (`crates/core`, `backend` and `command-output`), `foundation` (`crates/protocol`, `process-memory`, `l10n` and `ui`), `server` (`crates/server`, `crates/server-*` and `bridge/`) and `develop` (build, CI, scripts, release and the developer workflow).
  - Kinds: `bug` (something works wrongly), `enhancement` (new behavior), `refactor` (structure, cleanup, or build and code speed, with no change a user sees) and `documentation` (docs only). `accessibility` adds to them when the work affects people with disabilities.
  - `dependencies`, `github_actions` and `rust` are Dependabot's, for its pull requests. Do not put them on issues.
  - `duplicate`, `invalid`, `wontfix` and `question` say why an issue closes or waits. `good first issue` and `help wanted` mark issues open to anyone.
  - Pull requests take no labels of their own: the issue they close carries them. The one exception is `benchmark`, which has the change measured on every system ([docs/ci.md](docs/ci.md#the-benchmark-label)). Put it on a pull request that could change how fast tern is, what it allocates or what the server asks its database, and on no other: it takes runners for one to two hours. It blocks nothing.
- **Milestone:** an issue planned for a release goes in that release's milestone, named for its version, `1.YYYYMMDD.0`, with the Saturday (KST) it ships as its due date ([CLAUDE.md](CLAUDE.md#versions-and-releases)). A same-day fix ships as `1.YYYYMMDD.1` from the same milestone. What misses a release moves to the next one: the release workflow moves it and creates the next Saturday's milestone once the release is out ([Releases](docs/release.md#cutting-a-release)). Issues no release waits for have none.
- **Assignee:** when you start on an issue, assign it to yourself (`gh issue edit <n> --add-assignee @me`), so no one else starts it too, and open its pull request with `--assignee @me` as below. Leave issues nobody has started unassigned.

## Pull requests

### Size and stacks

- **Size:** a pull request aims at 1,500 to 2,000 changed lines and stays under 3,000. `Cargo.lock` and recorded fixtures do not count. Every review round reads the whole diff, so size is what a review costs. Keep an issue that fits under 3,000 changed lines in one pull request and split its steps as commits instead of opening many tiny per-file pull requests, unless the issue or user explicitly asks for separate pull requests.
- **Stacking:** a larger change becomes a stack, each pull request based on the one below it.
  - Keep at most three unmerged pull requests of a stack open.
  - Open the next one when the bottom one merges.
- **Merge order:**
  - Only the pull request whose base is `main` is merged or has auto-merge on. An upper one merged into the branch below folds both into one large pull request.
  - When the one below merges, GitHub retargets the next to `main`. Rebase it, then mark it ready.
- **Changes below:** when review changes something an upper pull request uses, rebase the upper branch locally if needed to catch conflicts or behavior shifts, and add a "Changed below this PR" section to its body when you push it. Do not push upper draft pull requests after every commit, fix or merge below; push an upper pull request once it becomes the next one on `main`, or once the changes below have settled, so CI does not re-run on every step.
- **Hub crates:** a change to the public API of a crate in `scripts/hubs.txt` goes in its own pull request, before the feature that needs it ([docs/crates.md](docs/crates.md#budgets)).
- **Replacing code:** new code that replaces old code can land dormant behind an opt-in that the tests set. A last, small pull request makes it the default and removes the old code.

### Commits

Split commits into logical steps, refactors first. Each commit builds and passes `cargo test`. [docs/git.md](docs/git.md) shows the usual steps for a UI feature and for a server change. Fixes from review go in new commits. Commit `Cargo.lock`.

### Names and body

- **Branches:** `feat/...`, `fix/...`, `refactor/...` or `chore/...`. The repository refuses other prefixes.
- **Titles:** Conventional Commits with a crate scope, for example `feat(server-vcs): read pull request checks`. A slice of a stack carries its step, for example `(step 18g-3)`.
- **Body:** fill in the [template](.github/pull_request_template.md).
  - Every slice of a stack except the last says `Part of #<issue>`; the last says `Closes #<issue>`.
  - Write pull request text in English.
  - For a change to what the UI shows, show light and dark screenshots at full resolution (2x), with a crop at 1:1 of the part that changed, to the user in the chat, put them in the body in a table, and go on once they answer with their review ([Git](docs/git.md#screenshots)).
  - While the user still asks for changes to how it looks, capture only the screens that changed and show them in the chat first. Do not run the whole `scripts/verify` or push for each round. Once they approve the final screens, run `scripts/verify`, push, update the body and its screenshots, and mark the pull request ready.
  - Never write `@codex` in a title, body or comment other than the `@codex review` comment in the flow below. Anywhere else, it asks for a cloud task instead of a review, and no review starts.
- **Assignee:** open the pull request with `--assignee @me`. For an agent's pull request, that is the account it runs as.

### Flow

1. Commit locally in logical steps and run the checks below locally. Before the first push, refine the whole diff once ([Rust rules](docs/rust.md#refine-before-you-push)). Do not push after each commit: every push to an open pull request runs CI again on Linux and Windows, and on macOS when it changes code only macOS builds.
2. Push once and open the pull request as a draft: `gh pr create --draft --assignee @me`.
3. When `check` passes and the base is `main`, run `gh pr ready`. This starts the first Codex review.
4. Fix every finding together locally, re-run the checks, and push once.
5. On each thread, reply with the fixing commit's link and resolve the thread.
6. Comment `@codex review` once.
7. Repeat until the review is clean.
8. Run `gh pr merge --auto`, without `--delete-branch`, which the merge queue refuses. The queue merges the pull request once CI passes again on top of the ones queued ahead of it ([Git](docs/git.md#merging)).
9. Once it shows as merged, clean up what you made for it: its local branch and worktree, its target folder, and any scratch folders and temporary patches, such as one for taking screenshots ([Git](docs/git.md#after-merging)).

Merging needs `check` and `codex-review`. `main` merges by squash only, through the merge queue: `gh pr merge --auto` queues the pull request once both pass, and it merges after CI passes again on top of the pull requests ahead of it ([Git](docs/git.md#merging)).

- A finding that matches upstream's behavior may stay while the port must match upstream. Answer it, resolve it, and mark the code `matches upstream on purpose`, saying when to revisit it.
- Security and data-loss bugs are fixed even when upstream has them.

## Checks

```sh
scripts/verify                             # every change: formats, lints and tests what it affects
HOME=<scratch dir> TERN_KEYCHAIN=off cargo test -p tern-server --locked -- --ignored  # when the server changes: the tests that need Node
./scripts/check-colors.sh                  # when a view changes: colors come from the theme
./scripts/check-layers.py                  # when a crate grows, its dependencies change or the window's structs change
./scripts/check-left-out-tests.py          # when a cfg keeps a test from macOS, Linux or Windows
./scripts/check-schema.py                  # when a wire type changes: --write updates the schema
./scripts/web-theme.py --check             # when crates/ui/themes/tern.json changes: without --check it updates the web client's colors
python3 -B -m unittest discover -s scripts -p 'test_*.py'  # when a script changes; needs Node 22.13 or later
./scripts/check-bridge.sh                  # when bridge/ changes
./scripts/check-tailnet.sh                 # when tailnet/ changes: on this computer alone, without a Tailscale account
```

`scripts/verify` compares the branch, with its uncommitted and untracked files, to where it left `origin/main`. It runs rustfmt on the changed files and clippy and the tests on the changed crates, with the tests on a scratch `HOME` (on Windows a scratch profile, `USERPROFILE`, `APPDATA` and `LOCALAPPDATA` too) and [a second clippy on the app](docs/ci.md#the-apps-second-check), and checks the crates that use them when a `pub` item, a `lib.rs` or a `Cargo.toml` changed. Then it lists what it left to CI. A file under `crates/` that is in no crate's folder fails it, unless the change deletes that file. It runs the tests with `cargo-nextest` when that is installed (`cargo install cargo-nextest --locked`), as CI does, and with `cargo test` otherwise. `--json` prints the report as JSON.

`--workspace` runs are CI's job ([docs/ci.md](docs/ci.md)): do not repeat them locally. In Claude Code, a hook (`.claude/settings.json`) denies them, along with `cargo clean` and a `RUSTFLAGS` or `CARGO_PROFILE_` variable set in front of a command, which rebuild everything. When one is really needed, put `TERN_FULL=1` in front of the command.

CI's `common-lint` job runs the format check, the colors, the layers, the wire schema and the scripts' tests on every change that needs it. Its `common-bridge` job also packs the Claude adapter, starts `tern-server` with the pack, and checks the pack on Node 18.14.0 ([docs/ci.md](docs/ci.md)). Run `actionlint` when a workflow changes.

`tern-server`'s tests that need Node are `#[ignore]`, so plain `cargo test` skips them, and CI's `linux-server` job runs them with Node. A test that runs turns without a model uses the provider in the test process (`crates/server/tests/it/common/fake_provider.rs`), which needs no Node.

- **Waiting:** wait on conditions, such as a row, a frame or a file, never on fixed sleeps.
- **macOS code:** CI compiles and tests `cfg(target_os = "macos")` code on macOS. A pull request runs `macos` only when it changes a file that holds such code, a dependency or the job itself; the merge queue skips `macos`, and pushes to `main` run it post-merge across the whole workspace ([docs/ci.md](docs/ci.md#macos-on-a-pull-request)). If you work on Linux or Windows, check its result on the pull request when it runs, and on `main` after merge when it does not.

## Code

- **Where code goes:** layers point down only, and behavior lives in the crate that owns it ([docs/crates.md](docs/crates.md)).
- **Platform parity:** keep OS-specific APIs and constants (such as native window chrome or `cmd-enter` vs. `ctrl-enter`) behind platform adapters, and keep features, UX/UI rules, and bug fixes shared across every supported OS unless a genuine OS or engine limitation prevents it. Do not implement or gate shared behavior for only one OS with `cfg!(target_os = ...)`.
- **Files:** split new code by responsibility as you write it, aiming under about 600 lines a file, tests included. Factor shared logic out once instead of copying it. Do not split cohesive code only to meet a number.
- **Processes:** spawn external processes through one bounded helper with a timeout, on tokio's process API. Never block the async runtime.
- **Shared state:** a check-then-act on shared state happens under one lock guard, or it re-checks identity before acting.
- **Porting:** port only what tern needs. When porting, keep upstream's behavior and its user-visible strings, with tern in place of T3 Code's name.
- **Branding:** do not use T3 Code's name, logos or icons in anything tern shows.

## Safety

- **Live data:** never run anything against a live T3 Code database (`~/.t3/userdata`), and never write under `~/.t3`. Give every server its own scratch `--base-dir`, and point `HOME` at a scratch folder.
- **Credentials:** tests set `TERN_KEYCHAIN=off`. They never read or change real credentials: `gh` auth, `~/.codex`, `~/.claude*`, `~/.ssh` keys and agent, and keychain items. Fakes stand in for them.
- **Paid services:** automated tests send no paid model messages and start no paid cloud sessions, such as Expo devices. A real run with a real account is manual.
- **Hooks:** do not add git hooks.
