# CI

CI is tern's last line of defense. Whatever can break what a user installs is caught by CI, not by the person who installs a build, and not by a thread remembering to run something locally. A kind of break CI cannot catch is written down below, with who checks it instead.

`.github/workflows/ci.yml` runs on pull requests targeting `main`, on each entry of `main`'s merge queue (`merge_group`), and on every push to `main`. It calls `.github/workflows/macos.yml` for its macOS checks, which also runs on `main` by itself once a day. Upper pull requests in a stack whose base is still a lower branch skip CI until they target `main`. `.github/workflows/release-bundle.yml` runs on `v*` release tags.

## The required check

`main` requires the CI status `check`. It needs every other job in `ci.yml`, and it passes when each job the change needs passed and each job it does not need was skipped. A job that failed or was cancelled fails it. CI jobs can be added, split or renamed without changing how the ruleset refers to `check`.

## The merge queue

Two pull requests that pass CI on their own can break `main` together. `main` takes pull requests through GitHub's merge queue, which tests each one on top of the ones ahead of it before it merges:

- A pull request joins the queue once `check` and `codex-review` pass on its head. `gh pr merge --auto` turns on auto-merge, which adds it when they pass; on a pull request whose checks already passed, `gh pr merge` adds it at once.
- For each entry, the queue writes a temporary commit on `gh-readonly-queue/main/pr-<number>-<sha>`: `main` at the queue's base with every pull request ahead of it and this one squashed on top, as each will land. CI runs on that commit with the `merge_group` event. Its jobs are the ones the commit needs from the queue's base ([When jobs run](#when-jobs-run)), so they cover every pull request in the entry, not only the last.
- `main` requires `check` and `codex-review` on the entry's commit too. CI gives it `check`; `codex-review` carries the pull request's own status over ([Codex review status](#codex-review-status)).
- When both pass, the pull request merges by squash with its title as the commit title, and its branch is deleted. When one fails, the pull request leaves the queue and the entries behind it are rebuilt without it. A status that never arrives fails the entry after 60 minutes.
- A new push to a queued pull request takes it out of the queue; turn auto-merge on again if it is off.
- Each entry has a ref of its own, named by its pull request and base, so CI's `concurrency` group, which cancels a ref's older run, never cancels one entry for another.

The queue's settings live in the `main` ruleset: squash merges, every entry must pass before it merges (`ALLGREEN`), up to five entries built and merged at a time, and no wait for a fuller group. Nobody bypasses it, so `gh pr merge --admin` does not merge around it either.

The `branch names` ruleset, which blocks creating a branch outside `feat/`, `fix/`, `chore/` and the few others it lists, also lists `gh-readonly-queue/main/`, where the queue writes its entries. Without it the queue cannot create an entry and removes every pull request at once with `branch_protection_failure`, before CI starts, as happened to #485 when the queue was first turned on.

## Codex review status

`codex-review.yml` uses GitHub Actions' built-in token to publish a separate `codex-review` status for the head commit of an open pull request targeting `main`. The workflow reads the versioned review state in the ChatGPT Codex Connector's summary. The status stays pending until the summary records a completed code review of the head SHA with no unresolved findings and no finding left on that commit. The summary's `has_any_findings` can stay true after a clean follow-up review once an earlier review had findings, so the workflow checks the reviewed commit's own Codex comments instead. A PR-level reaction can outlast the reviewed commit. A clean review of an earlier commit carries over to the head only when the pull request's own changes are the same: each commit's diff from where it left `main` is compared file by file, with each file's mode and the full patch, hunk positions included, and no file of the pull request may have changed on `main` in between. So a rebase past unrelated merges keeps the status, while any changed line, or a file that `main` also changed, needs a new review. Ask for that review only once the stack's rebases are done ([Git](git.md#size)). `main` does not require branches to be up to date, so a merge elsewhere never invalidates a review.

The workflow runs from `main` on three triggers, and it reads the pull request only through the API, never checking out or running its code:

- **CI starting for a pull request** (`workflow_run`, when `ci.yml` is requested). Each push, opening and reopening of a pull request into `main` starts CI, and this sets the new head's status to pending, or to success when an earlier clean review carries over. A draft's head gets only the success. GitHub blocks `pull_request_target` in public repositories by default, so every run on that trigger ended in `startup_failure`. `pull_request` would run the pull request's own copy of the workflow with a token that can write the status. CI's runs for pushes to `main` show up as skipped runs.
- **Codex's summary comment** (`issue_comment`). The job runs when the summary records a finished code review, or when the summary is deleted, which turns a clean status back to pending. GitHub starts a run for every comment on every pull request and only then reads the job's condition, so the summary's edits while a review runs, Codex's receipt comment, `@codex review` and other comments still each list a skipped run. A skipped run takes no runner; only a finished review, a deleted summary and CI starting run the job.
- **CI starting for a merge queue entry** (`workflow_run`, when `ci.yml` is requested for a `merge_group`). The queue requires `codex-review` on the entry's commit as well, and `merge_group` would run the queued code's copy of the workflow, so the entry is seen through CI too. The run finds the entry's pull request from its `gh-readonly-queue/main/pr-<number>-<sha>` branch and copies that pull request's own `codex-review` status from GitHub Actions to the entry's commit: success when its head has a clean review, which it needed to join the queue. Each pull request ahead in the entry has an entry of its own that carries its review. Anything else, such as a pull request no longer open against `main`, sets failure, and a run that cannot read the pull request sets error, so the queue never waits for a status that will not come. A queue entry's runs share a concurrency group of their own, so a review finishing on its pull request at the same moment does not cancel them.
- **Run workflow** (`workflow_dispatch`) with a pull request number, to publish the status again by hand.

Codex does not review a draft, so a draft gets no pending status of its own. A required status that stays pending never clears while the pull request stays a draft, and it holds everything that waits for the checks to pass: `watch_pull_request` never woke the threads of #500 and #501 after `check` passed, because it waits for every required check reported on the head. A draft still gets success when a clean review covers its head, as after a rebase that changes nothing, so the review holds once it is marked ready. It gets pending only in place of a status its head already has, such as a clean one whose summary was deleted. Marking a draft ready asks Codex for a review, and until that review's summary publishes the status, the ruleset holds the merge with `codex-review` expected. CI does not run on `ready_for_review`, and a separate trigger for it would only publish pending a few minutes earlier, so there is none. A pull request turned back into a draft keeps its head's status until its next push.

A fork's pull request is found by its head branch, because CI's payload names only pull requests from this repository.

Enable automatic code review for the repository in Codex settings with the trigger set to review when a pull request opens or becomes ready for review, and request follow-up reviews with `@codex review` only after batching fixes and verifying CI (see [Git](git.md#opening-and-updating-a-pull-request)). The `main` ruleset requires `codex-review` from GitHub Actions alongside `check`. If a pull request's status is missing, use **Run workflow** with its number.

## Jobs

Each job says what it guarantees once it passes.

- **changes** decides which jobs the change needs, from the paths it touches (`scripts/ci-changes.py`; see [When jobs run](#when-jobs-run)).
- **lint**: the code is formatted (`cargo fmt --check`), views take colors from the theme only (`scripts/check-colors.sh`, [ui](ui.md)), crates depend on lower layers only (`scripts/check-layers.py`, [crates](crates.md)), and every differential harness belongs to one named CI group matching `ci.yml` (`scripts/harness-groups.py --check`), and the scripts' own tests pass (`scripts/test_*.py`, with `unittest`). Nothing compiles.
- **server**: `tern-server` and its `tern-server-*` crates pass clippy with `-D warnings` and every test on Linux (`cargo nextest`, then the doc tests). They do not use GPUI, so this job needs no system libraries.
- **client-clippy** and **client-test**: the other crates do the same on Linux, as two jobs side by side, with the system libraries GPUI's Linux backend links against (`scripts/ci-gpui-packages.sh`, which installs them while the cache restores).
- **macos** (`.github/workflows/macos.yml`, which `ci.yml` calls): the whole workspace passes clippy with `-D warnings` on macOS, which compiles every `cfg(target_os = "macos")` block, and then the crates that have such code (`tern`, `tern-connections`, `tern-devices`, `tern-devices-view`, `tern-notifications-view`, `tern-ui`, `tern-server-files`) pass their tests on macOS, with `TERN_KEYCHAIN=off`. It does not run on pushes to `main` ([When jobs run](#when-jobs-run)).
- **bridge**: tern's Claude adapter (`bridge/`), with Node 26.13.1, its pinned packages and no upstream:
	- it type checks with its pinned TypeScript and its tests pass (`scripts/check-bridge.sh`, which installs with `npm ci --omit=optional`);
	- it packs with exactly the files it should, and the pack answers `initialize` with the pinned SDK version and exits on `shutdown` (`scripts/bundle-bridge.sh`, which runs `bridge/scripts/check-pack.mjs`);
	- `tern-server --own` starts on a scratch base folder with the pack, takes the app's session, and the provider registry answers `server.refreshProviders` with Claude checked through the adapter, against the adapter tests' fake Claude Code (`scripts/smoke-server.mjs`);
	- the pack answers its handshake again on Node 18.14.0, the SDK's floor and tern's.
- **harnesses**: the differential harnesses in `crates/server/tests` (the `#[ignore]` tests that start a scratch upstream server) find no difference between own mode and upstream (`scripts/run-harnesses.sh`). Own mode runs the Claude adapter from source, so each runner installs its packages in `bridge/`. They run across ten named domain groups on Linux runners (`scripts/harness-groups.py`), two tests at a time on each; each runner builds only the test targets of its group, in the background while it restores upstream. See [Harnesses](#harnesses).
- **bundle** (`.github/workflows/release-bundle.yml`, on `v*` release tags only): `scripts/bundle-macos.sh` builds `tern.app` in release, as it ships, and the `tern-server` and Claude adapter inside it start and answer (`scripts/smoke-server.mjs`).
- **check**: the required status above.

All Rust jobs build with `--locked`, and clippy runs with `-D warnings`.

## When jobs run

A push to `main` runs every job in `ci.yml` but **macos**: the merge queue already ran it on the same tree, since each entry's commit is what lands on `main`, and GitHub's macOS runners are the ones CI waits for. A pull request runs the jobs its paths need, from its merge commit's difference with its base, and a merge queue entry the jobs its commit's paths need from the queue's base (`scripts/ci-changes.py --event`):

| The change touches | Jobs |
| --- | --- |
| `docs/`, Markdown files (the issue and pull request templates too), `LICENSE`, `.github/dependabot.yml`, `.gitignore`, `scripts/bundle-macos.sh` | none; `check` passes at once |
| `crates/server`, `crates/server-*` | lint, server, macos, bridge, harnesses |
| any other crate | lint, client-clippy, client-test, macos |
| `bridge/` | bridge, harnesses |
| `scripts/bundle-bridge.sh`, `scripts/check-bridge.sh`, `scripts/smoke-server.mjs` | bridge |
| `scripts/fetch-upstream.sh`, `scripts/run-harnesses.sh`, `UPSTREAM_REF` | harnesses |
| `scripts/harness-groups.py`, `scripts/cargo-path.sh` | lint, harnesses |
| `scripts/check-colors.sh`, `scripts/check-layers.py`, `scripts/cargo_path.py`, `scripts/layers-allowed.txt`, `scripts/test_*.py` | lint |
| `Cargo.toml`, `Cargo.lock`, `rust-toolchain.toml`, `.github/workflows/`, `scripts/ci-changes.py`, `scripts/ci-gpui-packages.sh` | every job |
| anything else | every job |

The heavy jobs run beside the others, not after them. **bundle** builds in release on macOS, which takes several minutes, so it runs only on `v*` release tags in `.github/workflows/release-bundle.yml` rather than on pull requests or pushes to `main`. Install only a `main` commit or release tag whose CI passed.

## Harnesses

Each harness gets its own scratch `HOME`, XDG data directories and `T3CODE_HOME`. The rest of its environment carries only what it needs, including `PATH`, `TMPDIR`, `LANG`, the time zone `Asia/Seoul` and its own variables. A runner's environment otherwise reaches upstream but not own mode's bridge, or the other way: GitHub's runners set `ANDROID_HOME`, which upstream's device support reads, and on Linux, Node names the UTC zone `UTC` where tern reads `Etc/UTC`. GitHub's Linux runners have no zsh, so a harness's scratch servers run bash there (`harness::login_shell`); with a login shell that does not exist, a terminal's first output depended on upstream's fallback and on timing.

A harness compares two servers that each run turns on their own clocks, so it compares them only where both hold still, and a busy runner changes nothing it compares. A harness that fails fails the run; there is no second try, since a failure that goes away on its own is either a harness that waits on time instead of a condition or a race in own mode, and either is fixed the day it is seen. What keeps them still:

- **A condition, not a sleep, before what it compares.** A harness waits for what the next step needs written: a runtime request together with its card, which lands after it and is where the turn holds until it is answered; a stream's opening snapshot before it writes anything, and the thread's last event before it stops reading. A call on a socket that also carries a stream keeps reading the stream while it waits (`harness::call_beside`): a stream sends its next chunk only once the client acknowledged the last, so a chunk that landed during the call and went unanswered stopped the stream, as a terminal's first prompt did when it landed during the write.
- **Turns that hold.** Stop and steering need the turn they interrupt at a known point. `fixtures/hold-replay-agent.mjs` puts upstream's Replay agent behind a proxy whose turns hold at their plan, or before their first frame, until the client cancels them, as the message's text says (`HOLD_AFTER_PLAN`, `HOLD_FROM_START` in `harness::replay`).
- **Writes both servers race.** Once the provider took a turn's prompt, the start records the context handoffs it delivered while the session's stream ingests the turn's first events, in upstream as in own mode, so either lands first. The table dumps put such a handoff ahead of the ingested events it landed among (`harness::order_delivered_handoffs`); every other event keeps its place. A fake agent that would race itself does one thing after the other: the fake Claude CLI runs its MCP tool before it reports the call, and ends an interrupted turn before it answers the interrupt, after which a server closes the query. A session's status (`provider-session.updated`) lands among a run's events by timing, so the event log is compared with those events numbered apart (`harness::session_status_apart`).
- **Nothing that hangs on one millisecond.** A provider adapter stamps what it reads with the time it reads it, and a busy server reads a backlog of frames in one millisecond, however far apart the agent sent them. A write that changes nothing is skipped, so a write whose only change is such a stamp happens or not by the server's speed. The fake ACP agent sends one reply a turn: with two, the turn's end writes the first again as an answer, which a busy upstream skipped when it read the second reply and the end in the same millisecond.
- **Each own server starts with its own memory.** A harness may start several own servers in one test process, as `own_restart_note` does for each of its cases, where upstream starts a process for each. What upstream keeps in a server's memory own mode keeps for that server, never for the process: the subagent prompt hints (`promptHints`) were once process-wide, so a later case's server took an earlier one's sequences as its own and stored a prompt by reference only when another database's sequence happened to land on a row with the same prompt.

None is skipped.

### Groups

CI runs the harnesses in ten named matrix jobs (`harnesses (<group>)`), defined in `scripts/harness-groups.py` and mirrored in `.github/workflows/ci.yml`:

| Group | Covers |
| --- | --- |
| `turns & sessions` | Core turns, launch titles, idle session release, manual continuation, fresh contexts, provider switches |
| `steering & commands` | Slash commands and live turn steering |
| `requests & limits` | Approvals, questions, queued turns, Stop, usage-limit stops and config stream updates |
| `threads & forks` | Projects, thread commands, forks, side chats, and V1 transcript imports |
| `thread & shell reads` | Thread subscriptions, history, search, and shell snapshots |
| `agents & mcp` | MCP tool server, agent thread tools, session MCP setup, and provider-native subagents |
| `restart recovery` | Crash/restart recovery and interrupted background work notes |
| `background & schedules` | Scheduled tasks, pull-request watch wakes, and background commands/timers |
| `git & checkpoints` | Git status/refs, Git actions, source control reads, checkpoints, rollbacks, and tracked folders/submodules |
| `workspace & assets` | Terminals, worktree launches, automatic settlement, devices, attachments, rendered files, composer context, and document extraction |

When adding a new `#[ignore]` test under `crates/server/tests/own*.rs` (other than `measure`), assign it to a group (and add its timing to `TAKES` once measured) in `scripts/harness-groups.py`. Both `lint` (`scripts/harness-groups.py --check`) and `scripts/run-harnesses.sh` fail if a test is unassigned, duplicated, or missing, or if `.github/workflows/ci.yml`'s `matrix.group` list or `save-if` group drifts from `scripts/harness-groups.py`.

Locally, `./scripts/run-harnesses.sh --list-groups` shows the groups and estimated durations, and `./scripts/run-harnesses.sh --group "<name>"` (or `TERN_HARNESS_GROUP="<name>"`) runs one group.

## What stays manual

- **How the UI looks.** CI runs the views' logic, not their pixels. The coordinator compares the pull request's light and dark screenshots ([Git](git.md#screenshots)) with T3 Code before a UI pull request merges.
- **The harnesses' `measure` tests**, which time own mode and upstream in release builds and compare nothing, and runs with `TERN_RECORD`, which rewrite fixtures.
- **The two tests that write fixtures to `TERN_SEED_DIR`** (`crates/server-files/tests/reads.rs` and `refs.rs`), which record a seed rather than check one.
- **Recorded sessions** (`own_recorded`), which replay the user's own provider sessions and so run only on the user's Mac ([Recorded sessions](bridge-to-rust.md#recorded-sessions)).
- **Real providers.** No job signs in to a provider or sends a paid model message; the harnesses run upstream's Replay agent and stand-ins.
- **Signing.** The bundle is signed ad hoc; signing with a certificate needs the developer's Keychain.

## Speed

A pull request's CI is the wall clock from its push to `check` passing. Jobs that do not depend on each other run on their own runners, so a change waits for its slowest job, not for the sum. A change to tern-server waits about two and a half minutes, for the harnesses: a harness runner restores Rust's cache (about 15 s) and upstream (about 35 s, while its tests build), then runs its share, which the longest harnesses (about 75 s each) set; the other jobs are done within two minutes.

- Rust jobs restore a cache only `main` saves (`Swatinem/rust-cache`): each is hundreds of megabytes and the repository keeps 10 GB, so caches pull requests saved would push `main`'s out. Pushes to `main` do not run **macos**, so `macos.yml` saves its cache from its daily run on `main`; after a change to it, or to the dependencies, run it on `main` by hand (**Run workflow**) so pull requests restore a fresh cache.
- The upstream checkout, installed, is cached by `UPSTREAM_REF` and saved by `main` too, by the `turns & sessions` harness runner.
- Tests run with `cargo nextest`, which runs test binaries side by side.
- Clippy and the tests of the client run as separate jobs, and the harnesses across ten named domain groups, so no job waits for another's build. Each harness runner builds only the test targets of its group, while it restores upstream, and runs its group longest first, two at a time. `scripts/harness-groups.py` holds the group assignments and CI durations (`TAKES`); update it when a harness is added or grows so no group becomes a bottleneck.
- macOS runs clippy and its tests in one job. GitHub's macOS runners are scarce: when they run short, a job waits about 15 minutes and is cancelled without starting ("The job was not acquired by Runner of type hosted even after multiple attempts"), and a run that needs two of them fails when either never comes. One job also keeps the merge queue's five entries within the five macOS jobs GitHub's Free plan runs at once for the organization, where two each would leave half of them waiting.
- The toolchain installs with the minimal profile (`rust-toolchain.toml`).
- Debug info is set in `Cargo.toml`, not by CI: `[profile.dev]` keeps line tables for tern's own crates, so a panic still names the file and line of tern's frames, and `[profile.dev.package."*"]` drops debug info for dependencies. Full debug info was most of what test binaries took to link and what the cache took to restore. CI and local builds use the same profile, so do not set `CARGO_PROFILE_DEV_DEBUG` or other profile variables in a workflow or by hand: a different profile rebuilds the whole graph.

## Adding a check

When something broke that CI let through:

1. Find the cheapest check that fails on it: a test in the crate when it is logic, a script in `scripts/` when it is packing, shipping or a property of the repository.
2. Put it in the job whose inputs it needs, or in a new job when none fits; a new job goes in `check`'s `needs`.
3. Give the paths that can break it a rule in `scripts/ci-changes.py`, so pull requests that touch them run it.
4. Show it fails: push a commit that breaks it on the pull request, see the job fail, then drop the commit.
5. Say what it guarantees in [Jobs](#jobs) above.

A check that fails now and then is fixed or taken out the day it is seen: a last line of defense that cries wolf gets ignored.
