# CI

CI is tern's last line of defense. Whatever can break what a user installs is caught by CI, not by the person who installs a build, and not by a thread remembering to run something locally. A kind of break CI cannot catch is written down below, with who checks it instead.

`.github/workflows/ci.yml` runs on pull requests targeting `main`, on each entry of `main`'s merge queue (`merge_group`), and on every push to `main`. It calls `.github/workflows/ci-macos.yml` for its macOS checks, which also runs on `main` by itself once a day. `.github/workflows/repo-merge-queue-cleanup.yml` cancels its runs for queue entries that are gone ([Runs of destroyed entries](#runs-of-destroyed-entries)). Upper pull requests in a stack whose base is still a lower branch skip CI until they target `main`. `.github/workflows/release.yml` and the platform workflows it calls run on `v*` release tags and by hand ([Release workflow](#release-workflow)). `.github/workflows/release-cut.yml` runs by hand and `.github/workflows/release-tag.yml` after a push to `main` ([Release: Cut and Release: Tag](#release-cut-and-release-tag)). `.github/workflows/ci-benchmarks.yml` runs by hand and calls `.github/workflows/ci-benchmark-tries.yml` ([CI: Benchmarks](#ci-benchmarks)). `.github/workflows/ci-benchmark-label.yml` calls it for a pull request with the `benchmark` label, and `.github/workflows/repo-benchmark-comment.yml` comments there what it showed ([The benchmark label](#the-benchmark-label)). `.github/workflows/ci-benchmark-history.yml` calls it once a day for `main` and keeps the numbers ([The benchmark history](#the-benchmark-history)). `.github/workflows/ci-installed-app.yml` uses the installed app once a day on `main`, by hand, and on a pull request that changes what it checks ([The installed app scenario](#the-installed-app-scenario)).

## Workflow names

Every workflow under `.github/workflows/` belongs to one of three categories, which its filename and its display name (`name:`) both start with:

| Category | File | `name:` | Workflows |
| --- | --- | --- | --- |
| CI: checks, builds and measurements of a change | `ci-<role>.yml` | `CI: <Role>` | `ci-macos.yml`, `ci-installed-app.yml`, `ci-windows-package.yml`, `ci-benchmarks.yml`, `ci-benchmark-tries.yml`, `ci-benchmark-label.yml`, `ci-benchmark-history.yml` |
| Release: cutting a release and building what it ships | `release-<role>.yml` | `Release: <Role>` | `release-cut.yml`, `release-tag.yml`, `release-macos.yml`, `release-linux.yml`, `release-windows.yml` |
| Repo: automation that keeps the repository itself in order | `repo-<role>.yml` | `Repo: <Role>` | `repo-codex-review.yml`, `repo-merge-queue-cleanup.yml`, `repo-crate-map.yml`, `repo-benchmark-comment.yml` |

- **Role.** The filename has it in lowercase words joined by hyphens, and the display name in the same words, with a capital first letter unless the word is a name such as macOS: `repo-merge-queue-cleanup.yml` is `Repo: Merge queue cleanup`. The colon makes YAML need quotes around the display name.
- **Entry points.** `ci.yml` (`CI`) and `release.yml` (`Release`) start their category and have no role. Keep both display names: `repo-codex-review.yml` and `repo-merge-queue-cleanup.yml` start on `workflows: [CI]`, and under another name CI would no longer start them. `repo-benchmark-comment.yml` starts on `CI: Benchmark label` the same way.
- **Platform releases.** `release-<id>.yml` takes the platform's `id` from `.github/release-platforms.json` ([Releases](release.md#platform-contract)).
- **Concurrency groups.** A workflow's group is its filename without `.yml`, followed by what tells its runs apart when they may run side by side, such as `ci-windows-package-${{ github.ref }}`.
- **Required statuses.** The ruleset requires `check`, a job in `ci.yml`, and `codex-review`, a commit status `repo-codex-review.yml` publishes. Neither is a workflow's name, so renaming a workflow leaves both as they are.

## The required check

`main` requires the CI status `check`. It needs every other job in `ci.yml`, and it passes when each check the change needs passed. Merge queue entries skip **macos** (which runs post-merge on pushes to `main`), while a pull request that selects **macos** still requires it to pass. A macOS job that ran and failed always fails `check`. CI jobs can be added, split or renamed without changing how the ruleset refers to `check`.

## The merge queue

Two pull requests that pass CI on their own can break `main` together. `main` takes pull requests through GitHub's merge queue, which tests each one on top of the ones ahead of it before it merges:

- A pull request joins the queue once `check` and `codex-review` pass on its head. `gh pr merge --auto` turns on auto-merge, which adds it when they pass; on a pull request whose checks already passed, `gh pr merge` adds it at once.
- For each entry, the queue writes a temporary commit on `gh-readonly-queue/main/pr-<number>-<sha>`: the pull request squashed onto `<sha>`, which is the commit of the entry ahead, or `main`'s head for the first one. So the commit holds every pull request ahead of it too, each as it will land. CI runs on that commit with the `merge_group` event, whose `base_sha` is that same `<sha>`, not `main`. Its jobs are the ones the entry's own pull request needs ([When jobs run](#when-jobs-run)); what the ones ahead need runs on their own entries. An entry on whose exact code CI already passed runs none ([Code CI already passed on](#code-ci-already-passed-on)).
- `main` requires `check` and `codex-review` on the entry's commit too. CI gives it `check`; `codex-review` carries the pull request's own status over ([Codex review status](#codex-review-status)).
- When both pass, the pull request merges by squash with its title as the commit title, and its branch is deleted. When one fails, the pull request leaves the queue and the entries behind it are rebuilt without it ([Runs of destroyed entries](#runs-of-destroyed-entries)). A status that never arrives fails the entry after 60 minutes.
- A new push to a queued pull request takes it out of the queue; turn auto-merge on again if it is off.
- Each entry has a ref of its own, named by its pull request and base, so CI's `concurrency` group, which cancels a ref's older run, never cancels one entry for another.

The queue's settings live in the `main` ruleset: squash merges, every entry must pass before it merges (`ALLGREEN`), up to two entries built at a time and up to five merged together, and no wait for a fuller group. Nobody bypasses it, so `gh pr merge --admin` does not merge around it either.

`ALLGREEN` has to stay as long as an entry's jobs come from its own pull request alone. The other strategy, `HEADGREEN`, merges a group of entries once the last one passes, and that run skips every job that only the pull requests ahead of it need: with a change to `tern-server` ahead of one to `docs/`, the last entry runs nothing. Before a change to `HEADGREEN`, `scripts/ci-changes.py` would have to compare an entry with `main` instead of `base_sha`, and each entry would run the jobs of every one ahead of it again.

The `branch names` ruleset, which blocks creating a branch outside `feat/`, `fix/`, `chore/` and the few others it lists, also lists `gh-readonly-queue/main/`, where the queue writes its entries. Without it the queue cannot create an entry and removes every pull request at once with `branch_protection_failure`, before CI starts, as happened to #485 when the queue was first turned on.

### Code CI already passed on

A pull request that enters the queue first, with nothing merged since its CI ran, holds exactly the code that run passed on. CI does not test it again: the `changes` job selects nothing, `check` passes, and the entry waits only for `codex-review`. Of the 106 queue runs that passed from 2026-12-28 to 31, at least 41 would have been such entries, which took 5 hours and 19 minutes together. The run's summary says which it was, with a link to the run the entry relies on, or why everything runs.

`scripts/ci_tested.py` looks for that run once `scripts/ci-changes.py` has selected the entry's jobs. It counts only when all of this holds, and in every other case, such as when Git and GitHub take over 8 seconds to answer, all of the jobs run:

- **The same code.** The commit the run tested has the same tree as the entry's, on a base with the same tree. The place in the queue, the times and the pull request's head say nothing about this: on 2026-12-31 #1818 was first in the queue with its CI passed, and failed there, because #1851 had come to `main` in between. With the same two trees `scripts/ci-changes.py` selects the same crates.
- **The same pull request.** The run is one of `ci.yml` in this repository, for this pull request (`pull_request`) or an earlier entry of it (`merge_group`).
- **A full pass.** The run ended in success, and each job the entry needs ran and passed in its latest attempt. So an entry that itself relied on a run is never relied on. **macos** is not asked for, since the queue skips it.
- **Not older than a day**, counted from when the run was first started, since the runners' images and the tools they install change. Starting a run again keeps the jobs that had passed, so it does not make them newer.

A pull request's run tests GitHub's merge commit, and neither the run nor its `head_sha` names it. But `ci.yml` calls `ci-macos.yml` from its own commit (`uses: ./...`), which [GitHub takes from the same commit as the caller](https://docs.github.com/en/actions/how-tos/reuse-automations/reuse-workflows), and the API names that commit in the run's `referenced_workflows`, also when the job is skipped. In the 60 pull request runs that passed last before 2026-12-31 it was the commit the `changes` job checked out each time. GitHub's docs list the field without saying what it holds. If it goes away or looks different, no run is found and everything runs, so a queue where no entry is skipped any more is the sign to look here.

Nothing here lets a pull request past a test it could not avoid before, when the queue already ran the queued code's own workflow:

- **A pull request that changes CI itself**, which is anything in `.github/` or `scripts/` but the `.txt` lists there, always runs everything. The queue is the first to run its change as a queue entry, so its own CI has not shown that this works.
- **A pull request that changed `ci.yml` in an earlier push** could have made that push pass and name another commit in the call. The path has to end in the commit, the ref has to be the pull request's merge ref, and the commit has to be a merge of the head that ran. GitHub fills that in for a local call alone: a call that names a branch or a ref ends in that name, and one that names a commit has no ref.
- **A pull request from a fork** always runs everything unless an earlier entry of it passed. GitHub writes the record, and [a fork's token can only read](https://docs.github.com/en/actions/reference/workflows-and-actions/events-that-trigger-workflows#pull_request), so it could not make one up, but this repository has had no fork's run to show it on.
- The token only reads: the `changes` job has `actions: read` for this, for the runs and their jobs, and `contents: read` for the commits. GitHub's answers are never printed.

### Runs of destroyed entries

When an entry fails, or its pull request leaves the queue, GitHub deletes the refs of that entry and of those behind it and builds the rest again under new names. The runs on the old refs go on by themselves, and nothing waits for their result: 26 of the 100 queue runs before 2026-12-22 11:25 UTC outlived their ref, by up to 14 minutes. Meanwhile they hold runners the rebuilt entries need, which were macOS's until the queue stopped running **macos**.

`repo-merge-queue-cleanup.yml` cancels them. Each time CI starts, for a queue entry, a pull request or a push to `main`, it lists CI's unfinished `merge_group` runs, then the refs under `gh-readonly-queue/`, and cancels each run whose commit no ref holds. The rebuilt entries start CI seconds after GitHub deletes the old refs, so the old runs give their runners back then. When the queue's only entry leaves it and nothing is rebuilt, its run goes on until the next CI run starts. A run of a destroyed entry that someone re-runs is cancelled the same way.

- GitHub sends `merge_group` with the action `destroyed` for this, but only to webhooks. [Actions starts workflows](https://docs.github.com/en/actions/reference/workflows-and-actions/events-that-trigger-workflows#merge_group) for `checks_requested` alone, so a workflow on `types: [destroyed]` would never run.
- `merge_group` would also run the queued code's copy of the workflow with a token that can cancel runs. `workflow_run` runs `main`'s, and the job checks out nothing and runs no action. Its token has `actions: write` and `contents: read`.
- If it cannot read the runs or the refs, it cancels nothing and fails. It is not part of `check`, so a failure holds no pull request, and CI's next run tries again.
- A change to it takes effect only once it is on `main`. `scripts/test_merge_queue_cleanup.py` runs its decisions without GitHub.

## Codex review status

`repo-codex-review.yml` uses GitHub Actions' built-in token to publish a separate `codex-review` status for the head commit of an open pull request targeting `main`. The workflow reads the versioned review state in the ChatGPT Codex Connector's summary. The status stays pending until the summary records a completed code review of the head SHA with no unresolved findings and no finding left on that commit. The summary's `has_any_findings` can stay true after a clean follow-up review once an earlier review had findings, so the workflow checks the reviewed commit's own Codex comments instead. A PR-level reaction can outlast the reviewed commit. A clean review of an earlier commit carries over to the head only when the pull request's own changes are the same: each commit's diff from where it left `main` is compared file by file, with each file's mode and the full patch, hunk positions included, and no file of the pull request may have changed on `main` in between. So a rebase past unrelated merges keeps the status, while any changed line, or a file that `main` also changed, needs a new review. Ask for that review only once the stack's rebases are done ([Git](git.md#size)). `main` does not require branches to be up to date, so a merge elsewhere never invalidates a review.

Codex keeps one summary comment on a pull request. Once that comment is deleted, Codex does not post a new one, and a later clean review leaves only its receipt comment (`<!-- codex-review-receipt:v1 -->`), as on #1759. So when a pull request has no summary, the workflow reads Codex's latest receipt, and the status is success only when all of this holds:

- The ChatGPT Codex Connector app wrote the receipt, and it says that Codex found no major issues.
- The commit it names is the head. The receipt gives the first ten digits of the SHA, and GitHub has to find the head, and no other commit, by them. A receipt of an earlier commit never carries over to a new head, unlike a summary.
- Codex left no finding on that commit, and no review thread that Codex opened is unresolved.

While there is a summary, it alone decides, so an older receipt never overrules a summary that has findings or is still running.

Without a summary, two changes start no run by themselves. Use **Run workflow** with the pull request's number after them:

- A thread is resolved after the receipt came. The status stays pending until then.
- Another review of the same commit leaves findings after a clean receipt. Codex posts findings as a pull request review, and that event would run the pull request's own copy of the workflow, so the success stays until then.

The workflow runs from `main` on three triggers, and it reads the pull request only through the API, never checking out or running its code:

- **CI starting for a pull request** (`workflow_run`, when `ci.yml` is requested). Each push, opening and reopening of a pull request into `main` starts CI, and this sets the new head's status to pending, or to success when an earlier clean review carries over. A draft's head gets only the success. GitHub blocks `pull_request_target` in public repositories by default, so every run on that trigger ended in `startup_failure`. `pull_request` would run the pull request's own copy of the workflow with a token that can write the status. CI's runs for pushes to `main` show up as skipped runs.
- **Codex's summary and receipt comments** (`issue_comment`). The job runs when the summary records a finished code review, when the summary is deleted, and on every receipt. Deleting the summary, or the receipt that stood in for it, turns a clean status back to pending, unless a receipt that is left meets the conditions above. The job's condition cannot tell whether a pull request has a summary, so a receipt beside one runs the job too, and the summary still decides. GitHub starts a run for every comment on every pull request and only then reads the job's condition, so the summary's edits while a review runs, `@codex review` and other comments still each list a skipped run. A skipped run takes no runner.
- **CI starting for a merge queue entry** (`workflow_run`, when `ci.yml` is requested for a `merge_group`). The queue requires `codex-review` on the entry's commit as well, and `merge_group` would run the queued code's copy of the workflow, so the entry is seen through CI too. The run finds the entry's pull request from its `gh-readonly-queue/main/pr-<number>-<sha>` branch and copies that pull request's own `codex-review` status from GitHub Actions to the entry's commit: success when its head has a clean review, which it needed to join the queue. Each pull request ahead in the entry has an entry of its own that carries its review. Anything else, such as a pull request no longer open against `main`, sets failure, and a run that cannot read the pull request sets error, so the queue never waits for a status that will not come. A queue entry's runs share a concurrency group of their own, so a review finishing on its pull request at the same moment does not cancel them.
- **Run workflow** (`workflow_dispatch`) with a pull request number, to publish the status again by hand. It reads a summary or a receipt that is already there, so it needs no new review.

Codex does not review a draft, so a draft gets no pending status of its own. A required status that stays pending never clears while the pull request stays a draft, and it holds everything that waits for the checks to pass: `watch_pull_request` never woke the threads of #500 and #501 after `check` passed, because it waits for every required check reported on the head. A draft still gets success when a clean review covers its head, as after a rebase that changes nothing, so the review holds once it is marked ready. It gets pending only in place of a status its head already has, such as a clean one whose summary was deleted. Marking a draft ready asks Codex for a review, and until that review's verdict publishes the status, the ruleset holds the merge with `codex-review` expected. CI does not run on `ready_for_review`, and a separate trigger for it would only publish pending a few minutes earlier, so there is none. A pull request turned back into a draft keeps its head's status until its next push.

A fork's pull request is found by its head branch, because CI's payload names only pull requests from this repository.

The pull request **Release: Cut** opens gets success without a review. The release app opens it, and Codex does not review a pull request an app opened, so it would wait for an `@codex review` comment. The workflow gives success only when the release app opened it from `chore/release-1.YYYYMMDD.N` in this repository and its own changes are `version = "1.YYYYMMDD.N"` lines in `Cargo.toml` and `Cargo.lock` alone, every one from the same old version to the same new one. Any other change, or any other author, is reviewed as usual. The release workflow builds and tests the commit on its tag before anything ships.

Enable automatic code review for the repository in Codex settings with the trigger set to review when a pull request opens or becomes ready for review, and request follow-up reviews with `@codex review` only after batching fixes and verifying CI (see [Git](git.md#opening-and-updating-a-pull-request)). The `main` ruleset requires `codex-review` from GitHub Actions alongside `check`. If a pull request's status is missing, use **Run workflow** with its number.

## Jobs

Each job says what it guarantees once it passes. Its name starts with the platform it checks (`linux-`, `macos`, `windows-`), or with `common-` when no platform makes a difference. `check` and `changes` have no prefix: the ruleset requires `check` by that name, and `changes` only selects the others.

- **changes** decides which jobs the change needs and which crates they check, from the paths it touches (`scripts/ci-changes.py`; see [When jobs run](#when-jobs-run)). For a queue entry on whose exact code CI already passed, that is none ([Code CI already passed on](#code-ci-already-passed-on)).
- **common-lint**: the code is formatted (`cargo fmt --check`), views take colors from the theme only (`scripts/check-colors.sh`, [ui](ui.md)), crates depend on lower layers only and stay within their size budgets and build one integration test binary each, and the window gains no state outside `tern-state` (`scripts/check-layers.py`, [crates](crates.md#the-check)), each test that a system leaves out says why (`scripts/check-left-out-tests.py`, [Tests on each system](#tests-on-each-system)), the wire schema is current and the change keeps the protocol compatible (`scripts/check-schema.py`, [The wire schema](#the-wire-schema)), the generated TypeScript types match the wire schema and what `tern-web` hands a page (`scripts/protocol-ts.py --check`), the web client's colors are the desktop's (`scripts/web-theme.py --check`), and the scripts' own tests pass (`scripts/test_*.py`, with `unittest`, and Node for the ones that run it). Nothing compiles.
- **linux-server**: the affected crates of `tern-server` and its `tern-server-*` areas pass clippy with `-D warnings`, their tests (`cargo nextest`) and their doc tests on Linux, and then, when `tern-server` is affected or the Claude adapter changed, `tern-server`'s tests that need Node pass with Node 26.13.1 and the adapter's packages installed in `bridge/` ([Tests that need Node](#tests-that-need-node)). They do not use GPUI, so this job needs no system libraries.
- **linux-client-clippy** and **linux-client-test**: the affected crates of the client do the same on Linux, as two jobs side by side, with the system libraries GPUI's Linux backend links against (`scripts/ci-gpui-packages.sh`, which installs them while the cache restores). Now and then a mirror takes minutes for what takes seconds otherwise: of 554 jobs up to 2026-12-22, 14 waited 6 to 20 minutes for the packages after their cache, where the median was 12 seconds. So the script stops a slow download, goes on from the next mirror, and fails with the install's log when it is not done after 11 minutes.
- **macos** (`.github/workflows/ci-macos.yml`, which `ci.yml` calls with the selection): the affected crates of both sides pass the same checks on macOS in one job, which compiles their `cfg(target_os = "macos")` blocks, with `TERN_KEYCHAIN=off`, and the tests that need Node pass there too when they run on Linux. A pull request runs it only when it changes code macOS alone builds, a dependency or the job itself ([macOS on a pull request](#macos-on-a-pull-request)). The merge queue skips it so GitHub's hosted macOS runner shortages do not stall merges; instead, pushes to `main` run it post-merge across the whole workspace (and save `main`'s Rust cache), and its daily run on `main` checks the whole workspace as well ([When jobs run](#when-jobs-run)).
- **windows-client-clippy**, **windows-client-test**, **windows-server-clippy** and **windows-server-test**: the affected crates pass the same checks on Windows 11 x86_64 (`windows-latest`), which compiles every `cfg(windows)` block, with clippy and the tests of each side as jobs side by side, each job with a cache of its own and `TERN_KEYCHAIN=off` for the tests. The tests that do not pass on Windows yet, because the feature they check is not ported there, are left out by `scripts/windows-test-skips.txt`, which says for each group why and which slice of #1167 makes it pass; that slice takes its lines out when it lands, and `scripts/windows-test-filter.py` makes the list into the jobs' filter. Git checks out text there without CRLF line ends, since the fixtures and the formatter read bytes. What Windows lacks so far says so plainly instead of running (#1167). Tests that check what only Unix has (file modes, links any user can make, signals, shell-script stand-ins) are gated on `cfg(unix)` one by one.
- **common-web-module**: builds the desktop's rules as the WebAssembly the web client runs on (`scripts/build-web-state`), once for the jobs that build the client, which take it as an artifact: common-web, common-web-browser and common-bridge. It fails when the module is over its limit (`scripts/check-web-module.mjs`, [Web client](web.md#the-modules-size)).
- **common-web**: Node 26.13.1 installs the locked packages in `web/` with `npm ci`. Biome checks formatting, lint rules and the order of Tailwind classes ([Styles](web.md#styles)), TypeScript checks the client, Vitest runs its tests and Vite builds the production files. The required `check` job includes this result.
- **common-web-browser**: what a user does in the web client works in Chromium and in WebKit, on the built files and under the content security policy `tern-server` sends, which the job reads from `web_client.rs`: pairing, opening a thread by its address, answering an approval, replying, losing the connection and coming back, and going back on a phone. axe finds nothing of WCAG A and AA broken on any screen at three widths in light and dark ([Tests](web.md#tests)). It installs the browsers the locked Playwright names. When a test fails, its screenshot and trace are in the run's `web-browser-failures` artifact for 7 days; open a trace with `npx playwright show-trace <file>`.
- **common-tailnet**: the Go helper that joins a tailnet (`tailnet/`, [Remote access](remote-access.md#the-helper)), with the version of Go and the checksums its `go.mod` and `go.sum` pin (`scripts/check-tailnet.sh`). It is formatted and passes `go vet` for macOS, Linux and Windows, and it builds for all three without a C toolchain. In the program of each, Tailscale's code asks the helper before it opens a port. On Linux its tests then run it against the control server and relay of Tailscale's own tests: signing in, the same device after a restart or a crash, the visitor's address, the limit for each visitor, Funnel opening and closing, and its end with its parent. After each of them it had opened no port, had connected to nobody else, and no file held a page to sign in or the secret. No step has a Tailscale account or reaches its network. The release builds run the same tests on macOS and Windows, on the helper in the package ([Release workflow](#release-workflow)), and **CI: Installed app** calls them for a pull request that changes `tailnet/`.
- **common-wasm**: `tern-web`, `tern-listings` and every crate under them, which are the desktop's rules, and `tern-mermaid`, which draws diagrams, build for a browser (`wasm32-unknown-unknown`) with no warning, and the tests of `tern-state`, `tern-web`, `tern-mermaid`, `tern-listings`, `tern-scheduled` and `tern-usage` pass there ([Web client](web.md#what-builds-for-a-browser)). `scripts/wasm-test-runner.mjs` runs Rust's own test harness in Node, so the tests are the ones that run natively, with nothing to mark. `scripts/fetch-web-tools.sh` gets the `wasm-bindgen` for it. Last it builds the module that draws diagrams (`scripts/build-web-mermaid`), which no client loads yet, and `scripts/check-mermaid-module.mjs` draws with it and holds its limit ([Web client](web.md#mermaid-diagrams)).
- **common-bridge**: tern's Claude adapter (`bridge/`), with Node 26.13.1, its pinned packages and no upstream:
	- it type checks with its pinned TypeScript and its tests pass (`scripts/check-bridge.sh`, which installs with `npm ci --omit=optional`);
	- it packs with exactly the files it should and no Claude Agent SDK, and the pack answers `initialize` without an SDK, then with the pinned one named in `TERN_CLAUDE_SDK`, and exits on `shutdown` (`scripts/bundle-bridge.sh`, which runs `bridge/scripts/check-pack.mjs`);
	- `tern-server --own` starts on a scratch base folder with the pack, takes the app's session, and the provider registry answers `server.refreshProviders` with Claude checked through the adapter: once with no SDK installed, where Claude's check says to install it, and once with the SDK copied into the base folder's install folder, against the adapter tests' fake Claude Code (`scripts/smoke-server.mjs`);
	- the pack answers its handshake again on Node 18.14.0, the SDK's floor and tern's.
- **try 1 on macOS** (`.github/workflows/release-macos.yml`, called by `release.yml`), and tries 2 and 3 when GitHub had no runner for the one before: `scripts/bundle-macos.sh` builds `tern.app` in release, as it ships, signed ad hoc with the hardened runtime, `tern.app` holds no file of `@anthropic-ai/claude-agent-sdk`, and the bundled `tern-server` and Claude adapter start and answer with the SDK installed as a person installs it (`scripts/stage-claude-sdk.sh` fetches it before the smoke, which then reaches no registry; `scripts/smoke-server.mjs`). It ends with [the installed app scenario](#the-installed-app-scenario), as the builds in `release-linux.yml` and `release-windows.yml` do.
- **macos**, **linux** and **windows** of `.github/workflows/ci-installed-app.yml`, not part of `check`: the builds of those three workflows, before the day of a release.
- **package** (`.github/workflows/ci-windows-package.yml`), not part of `check`: a release build of tern for Windows with the packed adapter, as a folder to try on a PC ([Windows](windows.md)). No program needs a Visual C++ runtime DLL, and `tern.exe`, started from a folder with a space and Hangul in its path on a scratch profile, starts its server, keeps its files in `%LOCALAPPDATA%\tern`, answers with the web client and a script its page names, and takes the server down with it (`scripts/smoke-windows.py`). A release build takes much longer than the jobs `check` waits for, so it runs by hand on a branch, and by itself only when a pull request changes how the folder or installer is made. The same job builds and tests two installer versions and keeps them in a separate test artifact for 14 days.
- **check**: the required status above.

Every job that builds crates runs its checks through `scripts/ci-rust.sh` (`clippy`, `test`, `doc`, `node`), so Linux, macOS and Windows run the same commands. All Rust jobs build with `--locked`, and clippy runs with `-D warnings`. When the crates include the app, `clippy` checks it twice ([The app's second check](#the-apps-second-check)).

`common-bridge` also loads the packaged web build through `tern-server`'s HTTP
listener. It packs that build in a temporary folder behind a symlink, as macOS's
is, since npm can fail there and no pull request packs the app on macOS. The
macOS release smoke reads the client from the app bundle, and the Linux smoke
reads it from each installed package. These checks open the entry, load its
scripts and styles in each encoding, follow an SPA route, and check that the
descriptor, auth, API and WebSocket routes keep their responses.

## The app's second check

rustc says nothing of a `pub` item of a library that no other crate uses. `tern-state` holds what the window knows ([Window state](state.md)), and there an input nobody sends or a method nobody calls is a mistake. So the app is checked twice:

- **As it ships**, with its default feature `split`: `tern-state` is a crate, and an edit to it rebuilds only that crate and the app.
- **With `--no-default-features`:** `crates/app/src/main.rs` takes the source of `tern-state` as a private module, `state`. There rustc reports what nobody uses of it, and `-D warnings` fails.

`scripts/ci-rust.sh clippy` runs the second right after the first whenever the crates it is given include `tern`, on Linux, macOS and Windows, and `scripts/verify` does so before a push. A change to `tern-state` selects `tern`, which uses it.

What this asks of the code:

- `crates/app` says `crate::state::...`, never `tern_state`.
- Paths inside `crates/state` start with `super::`, not `crate::`, and what it depends on is in the `Cargo.toml` of `crates/app` too.
- A lint that fires on a public item of `tern-state` in only one of the two checks, and has to be silenced, takes `#[allow]` with its reason. `#[expect]` would be unfulfilled in the other check.
- What only one system uses is reported on the others. Put it behind the same `cfg` as its caller.

The second check names the same crates and targets as the first and only turns the default features off, which no crate but the app has. So Cargo finds everything else built and checks the app alone again, which takes 8 to 10 seconds on an M-series Mac. Naming only the app, or leaving out the tests, makes Cargo choose other features for what the app uses and check 42 to 55 more crates, in 16 to 59 seconds. The tests hide nothing, since Cargo checks the app without them too. Each build keeps its own files in the target folder, so neither makes the other start over.

## Tests on each system

macOS, Linux and Windows run the same tests, and one that a system leaves out says why beside it ([Rust](rust.md#tests-a-system-leaves-out)). `scripts/check-left-out-tests.py` keeps it so. It reads the source in a few seconds and builds nothing: it follows the modules of each crate as rustc does, and works out on which systems each `cfg` can hold, with and without `test`. It fails, with the file, the line and what to write there, when:

- **A `cfg` leaves a test or a module of tests out of a system** and the line right above it does not say why, or does not name exactly the systems that the `cfg` cannot hold on. `#[cfg_attr(windows, ignore)]` counts as well.
- **A reason is left over**, above a test that no `cfg` leaves out any more.
- **A group in `scripts/windows-test-skips.txt`** does not start with a comment that says why.
- **The installed app's scenario asks which system it runs on**, in `scenario.mjs` or `run.mjs`, so that a step could differ. That each system runs the scenario is checked in `scripts/test_release_workflow.py`.

What it makes of the less usual:

- **A module of the product for one system** needs no reason, nor do its tests. Nor does one that tests build everywhere, such as `#[cfg(any(windows, test))] mod png;`.
- **A feature, an architecture or `debug_assertions`** may hold or not. Alone it leaves nothing out, and beside a system only the system counts.
- **A file in `tests/` with a `main` of its own**, such as `crates/preview-view/tests/mac_web_view.rs`, has no `#[test]` to find. Each of its modules needs a reason as a module of tests does, and its tests are not in the counts below.

It does not see a test that returns early on one system and so passes without checking anything, a part of a test that a `cfg` leaves out, or a test that a macro writes. Look for these in review.

**The counts.** `check` writes a table into the run's summary, so a drop shows without reading a log:

| System | Tests in the code | Change | Left out | In this run |
| --- | --: | --: | --: | --- |
| macOS | 7,626 | **-9** ⚠️ | 52 | not run: the push to `main` runs them |
| Linux | 7,661 | +0 | 48 | 1,204 ran, 6 skipped |
| Windows | 7,624 | +0 | 72 | 1,198 ran, 6 skipped |

- **Tests in the code** are every crate's, as the check counts them, `#[ignore]`d ones too. **Change** compares them with the commit the change is built on, and a push to `main` has none. **Left out** are the tests with a reason for that system, without those of code it does not have. The three come from the source, so macOS has them also when its job is skipped, as on most pull requests.
- **In this run** is what the test jobs of that system printed (`scripts/ci-rust.sh`), for the crates the change affects, with the tests that need Node. Skipped are the `#[ignore]`d ones and those `scripts/windows-test-skips.txt` names. Nothing is built for it. A job that failed before its tests ended is named instead.
- When every crate runs, as on a push to `main`, a system's ran and skipped tests add up to its tests in the code. They did on all three for `beccfa00`: 7,578 on macOS, 7,603 on Linux and 7,565 on Windows. A difference means that tests do not run, or that the check does not see some, such as the ones in a file with a `main` of its own.

The table only informs: what goes wrong in writing it does not fail `check`.

## The wire schema

`tern` and `tern-server` are separate programs, and either may be older than the other. `crates/protocol/schema/` holds what they say to each other as text: the RPC methods with the types their comments link, the texts both sides compare, and every type of `tern-protocol` and `tern-server-wire` that serde reads or writes, with its JSON names. A pull request that changes the protocol shows it there.

`scripts/check-schema.py` reads the schema from the Rust source, so it needs no build and no dependency, and fails when:

- **The snapshot is stale.** Run `scripts/check-schema.py --write` and commit the result with the change.
- **The change breaks an older peer.** It compares the source with the base branch's, whatever the snapshot says. Until the version goes up, these fail: removing or renaming a method, a type, a field or a variant; changing a type; a field that is read and becomes required; and a field that is written and may now be missing or `null`. A new optional field, variant, method or type passes, and so does renaming or moving a Rust type whose JSON stays the same.

To pass, keep what was there and add beside it, for example with `#[serde(default)]` or `#[serde(alias = "...")]`. When a break is meant, raise `ORCHESTRATION_PROTOCOL_VERSION` in `crates/protocol/src/lib.rs`, which the app and the server both take. Types that only a `UsageSummary` holds have a version of their own, `usage::CONTRACT_VERSION`.

What it does not see:

- **Hand-written code.** For an `impl Deserialize` it records the names the code mentions, so one that goes is caught and one whose meaning changes is not. A function named in `deserialize_with` is recorded by its name.
- **JSON built or read without a type**, such as `json!` in `tern-server` or a field that is a `Value`.
- **Limits and other numbers** in constants, except the versions.
- **A new variant an older peer cannot read.** Give an enum that may grow a `#[serde(other)]` variant.

It refuses a serde attribute, a type or a macro it does not know, with its file and line, instead of guessing: teach `scripts/wire_schema.py` what it does, with a test. The recorded frames in `crates/protocol/tests/fixtures` stay the source of truth for upstream's shapes.

### TypeScript protocol types

After a protocol change, run `scripts/check-schema.py --write` followed by
`scripts/protocol-ts.py` and commit both outputs. The second command reads
`crates/protocol/schema/protocol.txt` and writes
`web/src/protocol/generated.ts`, including the version constants, shared texts
and `ProtocolMethods` type table. Schema paths use `$` in TypeScript names, so
types such as `rpc$RequestId` retain their module names. It also writes
`web/src/state/generated.ts` from `crates/web/src/wire.rs`, the types that cross to
`tern-state` in a page ([Web client](web.md#the-boundary)).

When a type describes both reading and writing, the generator uses the written
shape where the schema supplies it. Read-only shapes include accepted aliases
and catch-all values. Hand-written types whose shape is absent from the snapshot
are emitted as `unknown`. CI runs `scripts/protocol-ts.py --check` to catch
a stale file.

## When jobs run

A push to `main` selects every crate and runs every job in `ci.yml`, **macos** too. Its run saves the caches the others restore, and it is where code that needs no macOS run on the pull request first meets macOS: the merge queue skips **macos**, so that no entry waits for GitHub's scarce macOS runners. A pull request selects from its merge commit's difference with its base, and a merge queue entry from its commit's difference with the one it is built on, the entry ahead's or `main`'s head (`scripts/ci-changes.py --event`). An entry therefore runs what its own pull request needs, which is enough because every entry has to pass ([The merge queue](#the-merge-queue)).

The jobs that build crates check **the crates the change affects**: each crate whose folder holds a changed file, and every crate that uses one of them, directly, through another crate or in its tests. A dev-dependency reaches only the tests of the crate that names it, so it adds that crate and stops there. Checking the crates that use a changed one, not the changed one alone, is what catches a break in a crate that only uses it. `scripts/workspace_crates.py` reads the graph from `cargo metadata --no-deps`, and `scripts/verify` reads it the same way. The selection is split into the client's crates and the server's (`tern-server*`), and a side with none skips its jobs.

Linux, macOS and Windows check the same crates for the same change. A change to one view checks that view and `tern` on each, and a change to `tern-protocol` checks the client's and the server's crates that use it. Only Windows widens it, when the list of tests it leaves out changes. A pull request runs **macos** only when macOS-only code changes ([macOS on a pull request](#macos-on-a-pull-request)), merge queue entries skip **macos**, and pushes to `main` verify **macos** post-merge across the whole workspace.

| The change touches | Jobs and crates |
| --- | --- |
| `docs/`, Markdown files (the issue and pull request templates too), the README's images in `.github/readme/`, `LICENSE`, `.github/dependabot.yml`, `.gitignore` | none; `check` passes at once |
| `docs/performance/` | common-lint, whose `scripts/test_benchmark_results.py` holds the [published results](performance.md#publishing-a-result) against their samples |
| `tailnet/`, `scripts/bundle-tailnet.sh`, `scripts/check-tailnet.sh`, `scripts/tailnet-env.sh` | common-tailnet |
| `scripts/go-licenses.py` | common-tailnet, and common-lint, which runs its tests |
| a crate's folder (`crates/*`) | common-lint, and the crates it affects; when they include `tern-server`, common-bridge and the tests that need Node too, when they include `tern-web`, `tern-mermaid` or `tern-listings`, common-wasm, and when they include `tern-web`, which the web client runs on, common-web and common-web-browser |
| `scripts/wasm-test-runner.mjs`, `scripts/build-web-mermaid`, `scripts/check-mermaid-module.mjs` | common-wasm |
| `scripts/build-web-module`, `scripts/build-web-state`, `scripts/fetch-web-tools.sh` | common-wasm, common-web, common-web-browser and common-bridge |
| `scripts/check-web-module.mjs` | common-web-module, with common-web and common-web-browser |
| `scripts/bundle-web.sh`, `scripts/compress-web.mjs` | common-bridge, which smoke-tests a staged web build beside the server |
| `scripts/windows-test-skips.txt`, `scripts/windows-test-filter.py` | common-lint, and every crate on Windows only |
| `scripts/bundle-windows.sh`, `scripts/smoke-windows.py` | common-lint, which runs the check's tests in `scripts/test_smoke_windows.py`; `ci-windows-package.yml` runs both |
| `web/`, `assets/icons/tern-*.svg` | common-web, common-web-browser and common-bridge, common-wasm for `web/src/mermaid/`, and common-lint for `generated.ts` in `web/src/protocol/` and `web/src/state/` |
| `crates/providers-view/assets/providers/` | common-web, common-web-browser and common-bridge, as both clients draw these marks, in addition to the crate checks above |
| `crates/protocol/schema/` | common-web, common-web-browser and common-bridge in addition to the crate checks above |
| `crates/server/src/own/web_client.rs`, and `shell-stream.jsonl` and `thread-stream.jsonl` in `crates/protocol/tests/fixtures/` | common-web and common-web-browser, whose tests read them, in addition to the crate checks above |
| `bridge/` | common-bridge, and the tests that need Node on each platform (linux-server, macos, and windows-server-test while Windows [runs one](#tests-that-need-node)) |
| `scripts/bundle-bridge.sh`, `scripts/check-bridge.sh`, `scripts/smoke-server.mjs` | common-bridge |
| `scripts/bundle-macos.sh`, `scripts/bundle-linux.sh`, `scripts/check-linux-installation.sh`, `scripts/check-linux-packages.sh`, `packaging/linux/` | common-bridge, which smoke-tests a staged web build beside the server. The native package checks run in the platform release workflows |
| `scripts/fetch-upstream.sh`, `UPSTREAM_REF` | none; only porting reads them |
| `scripts/base_commit.py`, `scripts/cargo-path.sh`, `scripts/check-colors.sh`, `scripts/check-layers.py`, `scripts/check-left-out-tests.py`, `scripts/check-schema.py`, `scripts/protocol-ts.py`, `scripts/web-theme.py`, `scripts/cargo_path.py`, `scripts/crate_size.py`, `scripts/hubs.txt`, `scripts/layers-allowed.txt`, `scripts/old-state.txt`, `scripts/sizes-allowed.txt`, `scripts/test_*.py`, `scripts/wire_compat.py`, `scripts/wire_schema.py`, `scripts/verify`, `scripts/cargo-slot`, `scripts/cargo_slot.py`, `scripts/claude-cargo-guard.py`, `scripts/seed-target.py`, `scripts/measure-loop.py`, `scripts/benchmark.py`, `scripts/benchmark_report.py`, `scripts/benchmark_results.py`, `scripts/benchmark_history*.py`, `scripts/benchmark-server*`, `scripts/ci-benchmarks-retry.py`, `scripts/ci-benchmarks-comment.py`, `scripts/sign-in-site*`, `scripts/measure-sign-ins*`, `scripts/check-macos-installation.sh`, `scripts/smoke-installed-app.mjs`, `scripts/installed-app/`, `.claude/` | common-lint |
| `.github/release-platforms.json`, `scripts/sign-macos-release.sh`, `scripts/sign-release-checksums.sh`, `scripts/bump-version.sh`, `scripts/release-retry.py` | common-lint, which runs their tests in `scripts/test_release_workflow.py` |
| `scripts/benchmark-desktop.py`, `scripts/desktop_*.py` | common-lint |
| the workflows CI does not use: `repo-*.yml`, `release.yml`, `release-*.yml`, `ci-benchmarks.yml`, `ci-benchmark-tries.yml`, `ci-benchmark-label.yml`, `ci-benchmark-history.yml`, `ci-installed-app.yml`, `ci-windows-package.yml` | common-lint, which runs the scripts' tests, the only ones that read any of them |
| `Cargo.toml`, `Cargo.lock`, `rust-toolchain.toml`, `.cargo/`, `ci.yml`, `ci-macos.yml` and any other file in `.github/workflows/`, `scripts/ci-changes.py`, `scripts/ci_tested.py`, `scripts/ci-rust.sh`, `scripts/macos_code.py`, `scripts/workspace_crates.py`, `scripts/ci-gpui-packages.sh` | every crate and every job |
| a folder in `crates/` no crate claims, anything else | every crate and every job |

`changes` runs `cargo metadata` only when it selects a crate, and the first run of cargo installs the pinned toolchain, which takes about 10 seconds.

The pull request **Release: Cut** opens changes only `Cargo.toml` and `Cargo.lock`, which would run every job. When the pull request or queue entry changes nothing in them but `version = "1.YYYYMMDD.N"` lines, every one from the same old version to the same new one, it needs no job and `check` passes at once: the release workflow builds and tests that commit on its tag before anything ships ([Release workflow](#release-workflow)). The push to `main` that lands it still runs its jobs, which save the Rust caches keyed on `Cargo.lock`.

Before a push, `scripts/verify` checks only the crates a change affects and names the jobs above that check the rest ([Checks](../CONTRIBUTING.md#checks)). It names **macos** also when only the push to `main` will run it.

The heavy jobs run beside the others, not after them. Install only a `main` commit or release tag whose CI passed.

### macOS on a pull request

GitHub gives the repository few macOS runners, and a pull request that waits for one takes about twice as long as its other jobs do ([Speed](#speed)). So a pull request runs **macos** only when it changes one of these, and `check` passes without it otherwise:

- a crate's file that, before or after the change, holds code neither the Linux nor the Windows jobs compile: a `cfg` only macOS meets, such as `#[cfg(target_os = "macos")]` or `[target.'cfg(target_os = "macos")'.dependencies]`, or a module declared under one, such as `host/mac.rs`, with all in its folder;
- a dependency from outside the repository, in `Cargo.lock` or the workspace's `Cargo.toml`, or a setting there, such as a profile;
- the toolchain (`rust-toolchain.toml`, `.cargo/`, `clippy.toml`), or what selects and runs the job: `ci.yml`, `ci-macos.yml`, `scripts/ci-changes.py`, `scripts/ci_tested.py`, `scripts/ci-rust.sh`, `scripts/macos_code.py` and `scripts/workspace_crates.py`;
- a path no rule knows, a folder in `crates/` no crate claims, or a `cfg` that does not read as one.

`scripts/macos_code.py` reads the conditions and works out what each can be on macOS, Linux and Windows, each by itself. A `cfg!(...)` compiles on every platform, so it does not count. The rest skips **macos** on the pull request and in the merge queue, and is verified post-merge on pushes to `main` (and by the daily `ci-macos.yml` run). If a change is likely to fail only on macOS, run the crate's checks on a Mac first.

## Release workflow

`.github/workflows/release.yml` is the release entry point. How a release is cut around it, and how macOS builds are signed, are in [Releases](release.md). On creation of a `v*` tag it checks that `v1.YYYYMMDD.N` matches the workspace version and that the tagged commit is on `main`. Runs for a tag are serialized. **Run workflow** on `main` builds and smoke-tests the selected commit without credentials for signing or asset uploads. Branch pushes and pull requests do not start the release workflow.

Each platform ships through the same steps, which [Platform contract](release.md#platform-contract) lays out. `.github/release-platforms.json` lists each platform once: its producer workflow `release-<id>.yml`, the exact files it ships, and what its sign stage needs that is not secret. `validate` checks `READY_PLATFORMS` against the table and hands the publish job the file names each ready platform ships. Each `build-<id>` job calls the reusable workflow with `ref`, `version` and `upload-artifacts` and no secrets. On a tag it returns the tested artifact's ID and digests. The corresponding `release-<id>` job in `release.yml` checks them and returns the signed `<id>-release` artifact's ID. Only these signing jobs use the `release` environment, which requires a `v*` tag and approval.

`READY_PLATFORMS` lists `macos linux windows`. The job in `release-macos.yml` builds `tern.app`, checks it holds no Claude Agent SDK and smoke-tests its `tern-server` and Claude adapter. Only after that, `scripts/bundle-macos-dmg.sh` packs the tested app beside a shortcut to `/Applications` into `tern-macos-arm64.dmg`, verifies the image with `hdiutil`, mounts it read-only and checks that it holds exactly that app, with the same files, the release version, arm64 code, a valid signature and no file of the SDK. `scripts/bundle-macos-zip.sh` then packs the same app into `tern-macos-arm64.zip` with `ditto`, writes `latest-macos.json` beside it and unpacks the archive again to make the same checks. Last, tern is installed from the image and used ([The installed app scenario](#the-installed-app-scenario)). A manual run stops there and hands nothing off. On a tag, the job hands the tested app and its digest to `release-macos`, which signs it without rebuilding, notarizes it until the table's date, packs and signs the image and packs the archive and its manifest again, adds `install-macos.sh`, and writes `SHA256SUMS-macos`, its signature and `tern-release.asc` ([Signing in CI](release.md#signing-in-ci)). A failed build, smoke test, image check or signing step fails the job, so it returns no artifact ID and the publish job, which needs it to succeed, publishes nothing.

Each of the three builds also runs the tests of [the tailnet helper](remote-access.md#the-helper) on the `tern-tailnet` it packed (`scripts/check-tailnet.sh --packaged`), against the control server and relay of Tailscale's own tests: on macOS the one in `tern.app`, signed with the hardened runtime, on Windows the one in the bundle that Setup installs unchanged, and on Linux the installed one on each distribution, as a user without rights. So a helper that opens a port on any of them stops the release.

**When GitHub has no runner.** GitHub cancels a job after about 15 minutes without a runner for it, which happens to macOS most ([macOS runner shortages](#macos-runner-shortages)), and lets nobody start it again before the whole run has ended. So the build of each platform, and the signing on macOS, start again by themselves in the same run, three tries in all, whatever the other platforms are doing.

- **Where they are.** The tries of a build are the jobs `try 1 on macOS`, `try 2 on macOS` and `try 3 on macOS` in its `release-<id>.yml`, each with the same steps. Those of the signing are `release-macos`, `release-macos-try-2` and `release-macos-try-3` in `release.yml`. The ones that are not needed are skipped. `release-linux` and `release-windows` have one try: they run on Ubuntu, as `validate`, `publish` and the job that would start them again do.
- **When.** When a try ends without a result, `scripts/release-retry.py` reads why from GitHub, as [CI: Benchmarks](#ci-benchmarks) does, and starts the next one only if GitHub says that it could not acquire a runner. A build, test, signature or notarization that failed, a job that ran out of time, a run a person cancelled and an answer that leaves a doubt start nothing. That job may read the run and its checks. It builds nothing and has no secret, and the jobs that build keep `contents: read` alone.
- **What is signed and published.** Two tries never both hand anything over, since the second starts only once the first ended without a runner. A build returns the artifact's ID and digests from the one that ran, which uploads them after every check passed. `publish` takes the signed artifact of the one signing try that succeeded. Both go by that and not by the result GitHub gives the whole, in which a try without a runner may count.
- **The run's own mark.** GitHub marks the whole run as failed once it had no runner for a try, even when a later one succeeds, as it does for [CI: Benchmarks](#ci-benchmarks). The release is out if `publish` succeeded.

The run's summary says when a try starts again and why. What a person does then, and after three tries without a runner, is in [Releases](release.md#when-github-has-no-runner).

The Windows producer tests installation, startup of the app and server, upgrade and removal, and then uses the installed app, on manual and tag runs. Only a tag run hands the tested installer and PowerShell script to `release-windows` for [checksum signing](release.md#windows-installer).

The Linux producer builds and [tests the installed packages](#linux-release-packages) on manual and tag runs. Only a tag run hands the tested packages to `release-linux`. No package carries the Claude Agent SDK, which the person installs from npm (#763): the macOS bundle job and the Linux package checks fail if any file of `@anthropic-ai/claude-agent-sdk` is in what they built.

The publish job requires every enabled signer to succeed, macOS's in one of its tries. A disabled platform may skip signing. The job downloads only the returned artifact IDs from the same run, and for each ready platform checks that the files are exactly the table's, that each matches `SHA256SUMS-<id>`, that `SHA256SUMS-<id>.sig` verifies against `tern-release.asc`, which must hold the key the table pins and nothing else, and that every platform carries the same `tern-release.asc`, which it stages once.

Only the publish job has `contents: write`. It uses the GitHub API and never checks out the repository or executes downloaded assets. It checks the tag still points to the tested commit, uploads the files to a new draft or to the draft an earlier attempt left, and leaves notes and unrelated assets in place. A new draft's notes are GitHub's generated notes for the pull requests merged since the latest published release, so a release that was tagged but never published is folded into the next one. The first release has no earlier one and starts with empty notes, since generated notes would list every pull request since the repository began. A retry skips assets with the same SHA-256 and size. A conflicting asset or an incomplete upload stops the job. Only a repository admin can create a release tag, and nobody can move or delete one ([Repository](repository.md#rulesets)).

Once every file is up, the job checks the tag and the draft's files again and publishes it as the latest release. Nobody reviews the files or notes before that: the `release` environment's approval of each platform's signing is the last human step, and everything after it is checked by the job. A release without every platform's files is published as a prerelease, so the README's `releases/latest/download` links to each platform's installer keep pointing at the last one that had them all. A retry of a published release changes nothing if the release holds every file, and stops if one is missing. A release that went out wrong can be edited or deleted, but its tag stays, so the fix ships under the next version. Keep the URLs that `install-linux.sh` and its instructions download from pinned to the tag, since the script, the signed list and the packages must come from one release.

After a release is published, the `milestone` job, which has only `issues: write` and `pull-requests: write`, closes the release's milestone `1.YYYYMMDD.0` and moves the issues and pull requests still open in it to the milestone of the next Saturday, creating that one with its due date or reopening it if it was closed. A same-day release `1.YYYYMMDD.1` moves only what was added to the closed milestone since. If the job fails, the release is already out: move the items and close the milestone by hand.

## The installed app scenario

Before a release, tern is installed from the package that ships and used as a person does, in ten steps that are the same on macOS, Linux and Windows, in the same order, with the same time limits and messages. 1.20261231.0 went out with conversations that never started on Windows (#1793) and every check green, since no check started one in the installed app.

1. Install the package and start the app. The app starts its server itself and draws its window. The package holds neither the stand-in for an agent nor the Claude Agent SDK.
2. Claude's row says that the SDK is not installed, and with the SDK in place it shows what Claude Code reports. Both answers come through the Claude adapter.
3. Add a folder that is a Git repository as a project, and change a setting.
4. Start a conversation with an attachment. The agent answers.
5. Start one in a new worktree. The agent answers from that folder, and Git lists the worktree.
6. Open a terminal, run a command and read what it printed.
7. Stop a turn that is under way.
8. Quit the app. It ends without an error, and so do the server, the adapter, the agent and the command in the terminal, which ran until then.
9. Choose another Node in the app's settings, install the older package in tern's place, upgrade it and start the app again. The conversation, the attachment and the server's setting are there, and the app starts its server with the chosen Node.
10. Uninstall. The program is gone, and no file of the person's changed.

**Where it is.** `scripts/smoke-installed-app.mjs` runs it. `scripts/installed-app/scenario.mjs` has the steps and their limits, and `macos.mjs`, `linux.mjs` and `windows.mjs` beside it only what a system does its own way: how the package is installed, upgraded and removed, how the app is started and quit, and how processes are listed. A new step goes into the scenario, never into one system.

**The older package** holds the same programs under a lower version, so step 9 shows that the upgrade keeps what is there, not that data of an earlier release still opens. Opening an earlier database is covered by `tern-server`'s own tests.

**What it runs on.** A scratch profile whose home has a space and Hangul in its name, with `TERN_KEYCHAIN=off` and an environment made there. `bridge/test/fixtures/fake-claude.mjs` answers in place of Claude Code, with no account and no model. The app opens its window on the runner's display, and on Linux in Xvfb with a renderer in software, as in the desktop benchmarks. It installs into the system, so it stops on a computer that has tern already.

**How it acts.** Over the socket of the server the app started, as a second client that it pairs with `tern-server auth pairing create`, since the app keeps its own session to itself. That needs nothing in tern made for the test. So **clicks and keys in the window are not covered**, nor is what the window shows. Not covered either: real agents, installing the SDK from npm, the `curl` installers, the in-app updater, signed packages, which are signed after this, and other versions of each system than the runners'.

**When it runs.** In each `release-<id>.yml`, after the platform's own checks and before anything is handed to signing, so a system that fails stops the release for all. **CI: Installed app** (`ci-installed-app.yml`) calls the same three workflows once a day on `main`, unless a run already passed on that commit, on a pull request that changes the packages, the scenario or how tern starts its server, and by hand on any branch (`gh workflow run ci-installed-app.yml --ref <branch>`). A manual **Release** run is for `main` alone. It is not part of `check`. A job that gets no runner starts again by itself, three tries in all, as in [a release](#release-workflow).

**When it fails.** The ten steps have 12 minutes together, less than the workflows give them, so it always gets to say why. The last lines of the step name the system, the step, what it waited for, how long, and what there was instead. The app's and the server's logs are in the run's `installed-app-logs-<id>-<attempt>` artifact, without credentials or the computer's name. No step is tried again, and one that passes only at times is a defect. `scripts/test_installed_app.py` tests what the scenario decides without an app.

What only one system has stays in checks of its own: the disk image and the archive on macOS, the package owners, the desktop entry and the former profile folder on Linux, and the shortcut, the registry and the refusals of Setup on Windows.

## Release: Cut and Release: Tag

Two workflows cut a release from one button, so nothing waits in a job for the merge queue ([Releases](release.md#cutting-a-release)). They write with the release app's token from the `release-cut` environment ([Repository](repository.md#release-app)), never with the built-in token, since GitHub starts no workflow for a pull request or a tag that token makes. Each failure writes the step, what it left behind and what to do next into the run summary.

- **Release: Cut** (`release-cut.yml`, **Run workflow** on `main`). Its `check` job reads `main` with the built-in token and no secrets, and refuses a run on another branch, a run while a release pull request is open (titled `chore(release): 1.YYYYMMDD.N` or from a `chore/release-1.*` branch, since changes to the release tooling are titled `chore(release): ` too), and a run when `main`'s head already carries a `v*` tag or is a release commit not yet tagged. Its `cut` job runs `scripts/bump-version.sh` on that head, after a dry `cargo update` fills cargo's cache for the script's offline update, and checks that it printed a version `1.YYYYMMDD.N` and changed `Cargo.toml` and `Cargo.lock` alone. It refuses when the tag or the branch for that version already exists. It then creates `chore/release-<version>` at that head, commits both files through the API (`createCommitOnBranch`), so GitHub signs the commit, opens `chore(release): <version>` with a link to the version's milestone, and turns on auto-merge. Runs share one concurrency group, so a second run waits for the first and then finds its pull request open.
- **Release: Tag** (`release-tag.yml`, on each push to `main`). A push whose commits carry no `chore(release): ` title skips it without a runner. Otherwise its `find` job, with the built-in token and no secrets, takes the push's commit titled `chore(release): <version>` or `chore(release): <version> (#N)` and checks through the API that it has one parent and that its `Cargo.toml` sets the workspace version to `<version>` where its parent's did not. Anything else ends there with a warning, and more than one release commit in a push stops it. Its `tag` job checks that the commit is still on `main` and creates the annotated tag `v<version>`, "tern <version>", on it. It refuses a tag that already exists on another commit, and finds nothing to do when it exists on this one. Its runs share one concurrency group.

`scripts/test_release_workflow.py` runs their decisions without GitHub: which titles and commits make a tag, each refusal, what a failed stage says, and `scripts/bump-version.sh` with a fixed day in Korea, on the same day and the next, on macOS and on Linux in `common-lint`. What only a real run shows is in [Releases](release.md#where-things-stand).

## Linux release packages

`.github/workflows/release-linux.yml` is a read-only reusable workflow. It builds `tern` and `tern-server` with `--release --locked` and the Go helper `tern-tailnet` on Ubuntu 24.04 x86_64 once and packs the Claude adapter. `scripts/bundle-linux.sh` builds the `.deb` and prepares a checksummed input for the Arch PKGBUILD. `scripts/check-linux-packages.sh` runs makepkg as an unprivileged user on Arch, then installs the same binaries with APT on Ubuntu 24.04 and 26.04 and with pacman on Arch. In each disposable environment, smoke tests check the installed server and fake Claude, then launch `tern-desktop` with the distribution's Node and check desktop identity, executable discovery and shutdown. Each ends with [the installed app scenario](#the-installed-app-scenario), with the older package as the one it upgrades.

Both packages own `/usr/bin/tern-desktop`, the binaries and adapter under `/usr/lib/tern-desktop`, the `io.github.terndotdev.tern.desktop` entry and its hicolor icon. Users' existing profiles stay in their home directories. The APT and pacman dependencies cover the supported GTK, WebKitGTK and Node versions. The two formats produce separate, versioned package files in the build directory. On a dry run the workflow discards the directory after testing. On a matching tag, the build workflow returns the tested package artifact ID and both SHA-256 digests. The `release-linux` signing job checks the commit, file names and digests, stages the packages, a copy of each under a name that stays the same, and the installer, and uses the shared release key to sign `SHA256SUMS-linux`. It verifies the signature and checksums before uploading `linux-release` ([Linux packages](linux-release.md)).

The packaged adapter folder holds tern's compiled adapter, its AGPL-3.0-only license and a notice about the SDK. It holds no Claude Agent SDK. The SDK's license reserves its rights and refers to Anthropic's legal agreements, which allow using it in a product but grant no right to pass the npm package on, so tern-server downloads the pinned version from npm when the person installs it ([The SDK the person installs](server-orchestration.md#where-it-lives-and-how-it-ships)). The package checks fail if any file of `@anthropic-ai/claude-agent-sdk` is under `/usr/lib/tern-desktop`. Their smoke tests fetch the SDK beforehand (`scripts/stage-claude-sdk.sh`) and copy it into the test profile's install folder, as an install leaves it. [Agent SDK terms](https://code.claude.com/docs/en/agent-sdk/overview#license-and-terms), [Commercial Terms](https://www.anthropic.com/legal/commercial-terms)

The optional Claude Code platform packages are never installed. The adapter runs a user's separately installed `claude`. Anthropic documents conditional use of an unmodified CLI with its original authentication methods and direct end-user billing. Review any app-level Claude login against Anthropic's separate authentication rules before publication. [Claude Code legal and compliance](https://code.claude.com/docs/en/legal-and-compliance#legal-agreements)

## CI: Benchmarks

`.github/workflows/ci-benchmarks.yml` says whether a change made tern faster or slower, or allocate more or less: it builds the revision before the change (the reference, A) and the one after it (the candidate, B), runs the benchmarks of both and reports the difference, on macOS, Linux and Windows. For a pull request, put the [`benchmark` label](#the-benchmark-label) on it. For anything else start it with **Run workflow** in Actions, or:

```sh
gh workflow run ci-benchmarks.yml -f candidate=<branch>
gh workflow run ci-benchmarks.yml -f system=Linux -f candidate=refs/pull/<number>/head -f reference=<commit>
gh workflow run ci-benchmarks.yml -f system=Windows -f candidate=<branch> -f desktop=only
```

- **system** is `macOS`, `Linux`, `Windows` or `all` of them, which it is when left alone. Each has jobs of its own that run side by side, and one that fails or gets no runner leaves the others running. GitHub starts a job again by hand only once its whole run has ended.
- **candidate** is a branch, a tag, a commit or `refs/pull/<number>/head`, which is how a fork's pull request is named.
- **reference** is named the same way. Left empty, it is the commit where the candidate left `main`, its merge base. A commit already on `main` is its own merge base, so the run warns that it compares one build with itself: name the commit before it, `<commit>^`. A comparison of a build with itself on purpose shows the noise of the runners.
- **desktop** says whether to compare how tern starts and scrolls and the memory it holds as well: `with` the other benchmarks, which it is when left alone, `without` it, or `only` it. That takes one to two hours on each system, most of it building, and far longer than the others ([The desktop benchmarks](#the-desktop-benchmarks)). `with` makes them two jobs of one run, so starting one of them again by hand waits for the other. To have them apart, start one run `without` and one with `only`.

**One run at a time.** GitHub runs at most 20 jobs at once for this organization, and a run on every system takes up to six of them for one to two hours. So all runs share one concurrency group, `ci-benchmarks`, whatever started them, and the others wait in line, up to 100 of them (`queue: max`). To compare on all three systems, start one run for `all`: three runs would go one after the other. A workflow that calls this one must not name the group itself, or it waits for its own run. `actionlint` 1.7.12 does not know `queue` yet and says so, though GitHub [documents](https://docs.github.com/en/actions/how-tos/write-workflows/choose-when-workflows-run/control-workflow-concurrency) it.

`revisions` turns both into commits, which the table names, so every system builds the same two even when a branch moves meanwhile. Then the job `compare`, on an image the workflow names, does all of this on the one runner of a system, and [a second one](#the-desktop-benchmarks) does the same for the desktop app:

1. `scripts/benchmark.py --ab` builds both with `--locked`, optimized as a release is, and runs them by turns ([Comparing two builds](performance.md#comparing-two-builds)). The scripts are the ones of the branch the run was started on, `main` unless **Use workflow from** says otherwise, and with the label the pull request's own. When the candidate changes the result format as well, start the run on its branch.
2. `scripts/benchmark_report.py` writes a table for each measure to the run's summary, the time, [what is allocated](performance.md#what-it-allocates) and [what the server's database does](performance.md#what-the-database-does): each workload's number in the reference and the candidate, the change, the samples behind it and whether it is more than noise. Counts come first, and each one that rose is named above the tables as a warning, however small the rise. Times and memory follow for reference, and none of them is a warning by itself. How long building and measuring took stands above them, apart.
3. The raw results of every turn and the tables are kept as the artifact `benchmarks-<system>` for 90 days. The numbers of the tables alone are `benchmark-changes-<system>`, for the [comment](#the-benchmark-label).

Nothing compares one system with another: the tables of a job hold two builds from one runner. A job fails when a benchmark fails, or when something could not be compared, such as a workload whose version differs or that only one side has. The tables still show the rest, and what is missing is named under them with the reason. A slower candidate does not fail the job. A reference from before a `[[bench]]` target was added has nothing to compare it with, so name a later one. One from before [#1208](https://github.com/terndotdev/tern/issues/1208), when the benchmarks began to count allocations, has them in [another version](performance.md#what-it-allocates), so none of theirs is compared. The [server benchmarks](performance.md#server-benchmarks) have no such limit: the scripts of the run's branch drive the `tern-server` of both sides. Only the statements and steps of its database are missing for one from before [#1704](https://github.com/terndotdev/tern/issues/1704), which does not count them, so the job fails with the times compared.

**When GitHub has no runner.** GitHub cancels a job after about 15 minutes without a runner for it, which happens to macOS most ([macOS runner shortages](#macos-runner-shortages)). The run then starts that job again by itself, three tries in all (`ci-benchmark-tries.yml`), without waiting for its other one. When a try ends without a result, `scripts/ci-benchmarks-retry.py` reads why from GitHub, and starts the next one only if GitHub says that it could not acquire a runner. A benchmark that failed, a job that ran out of time, a run a person cancelled and an answer that leaves a doubt start nothing. The run's summary says how many tries it took. After three without a runner it says that nothing was measured, and `gh run rerun <run> --failed` starts over with the same two commits.

Once GitHub had no runner for a try, it marks the whole run as failed, even when a later try succeeds, as it did when the macOS retry [passed](https://github.com/terndotdev/tern/actions/runs/50989496577). Read the mark of the last try, `compare (<system>) / try <number>` or `desktop (<system>) / try <number>`, instead. `continue-on-error` does not help: it covers a job that failed, not one that got no runner. Starting the failed job again from outside the run would replace the mark, but that takes a token that can write to Actions, which this workflow does without.

The workflow runs code from the revisions it is given, so the token of the jobs that build them has `contents: read` alone, no checkout keeps that token, and it uses no secret and no environment ([Security Policy](../SECURITY.md#trust-boundaries)). The job that reads why a try has no result may read the run and its checks as well, and builds neither of those revisions: its script is the one of the branch the run was started on, or of the labeled pull request. The workflow neither saves nor restores a cache: one saved on `main` would reach the jobs that build what ships. So each job compiles everything twice. With `tern-protocol/decode` alone a job took about four minutes, half of them building. On 2026-12-29 the benchmarks Cargo runs took 17 minutes of a job on Linux, 19 on macOS and 26 on Windows, more than half of them building, and counting the allocations was about half a minute of that. Those of `tern-server` add two builds of it as it ships, which took 19 minutes on Linux, 20 on macOS and 30 on Windows. It is not part of `check`, and it starts only once a day [for `main`](#the-benchmark-history), by hand, from someone who can write to the repository, or for a pull request someone put the label on, whose author's pushes then start it too. GitHub lists it once it is on `main`.

The runners share their hardware, so what a run can see depends on the system. A build compared with itself four times on one runner of each on 2026-12-25, when `tern-protocol/decode` was the only benchmark, which is 24 rows a system, was within noise in every row:

| System | Noise, median (range) | Largest change shown |
| --- | --- | --- |
| macOS | 25% (8% to 36%) | 11.6% |
| Linux | 1.8% (0.6% to 9.8%) | 2.6% |
| Windows | 3.7% (1.7% to 54%) | 21.9% |

A loop added to `decode_frame` for a test was compared four times as well. The two workloads it cost about a tenth or less were called slower in 7 of 8 rows on Linux, 5 of 8 on Windows and none on macOS, and the one it about doubled in 11 of 12 over all three. So "within noise" does not say that nothing changed, least of all on macOS, where a slowdown of a tenth does not show. For a smaller one, compare the two builds [on a computer of your own](performance.md#comparing-two-builds).

[What is allocated](performance.md#what-it-allocates) has no such limit. A build with all 33 workloads was compared with itself on one runner of each on 2026-12-29. Every workload asked for memory exactly as often, and for as much of it, in each of its 80 counted passes, while the times were as far apart as before:

| System | Allocations and allocated bytes | Time, noise, median (range) | Largest change of a time | Times called faster or slower |
| --- | --- | --- | --- | ---: |
| macOS | the same in all 66 rows | 49% (12% to 83%) | 20.4% | 0 |
| Linux | the same in all 66 rows | 1.5% (0.7% to 117%) | 1.9% | 3 |
| Windows | the same in all 66 rows | 4.5% (0.7% to 63%) | 17.6% | 0 |

The three on Linux are false alarms of 1.3% to 1.9%, for one commit. A build that allocated once more for each decoded frame was then called `more` on each system in exactly the workloads that decode frames, by the number of their frames, and `the same` in all others. A loop in another function that allocates nothing made its two workloads slower on each, by 74% to 372%, and left their allocations the same.

Those two changes also made four workloads on Linux up to a tenth faster whose code they do not touch. How the compiler lays out a program moves its times too, so a tenth of a time is no proof by itself, even where the noise is small.

`scripts/test_benchmark.py` runs the script on stand-ins for the benchmarks, and has cargo build two checkouts of a workspace of two lines in one target folder, to see that each side is measured on its own. `scripts/test_benchmark_report.py` runs the comparison on written results, and the choice of the two commits without GitHub. `scripts/test_benchmark_server.py` runs what drives `tern-server` on a stand-in for it that fails in each way a server can. `scripts/test_ci_benchmarks_retry.py` runs the choice to start a try again on written answers of GitHub, and checks that every try is the same job. `scripts/test_ci_benchmarks_comment.py` writes the comment from written answers of GitHub, and hands it what a pull request could hand over in place of its numbers. `common-lint` runs them all, and installs the Node this workflow measures with for the server's.

### The benchmark label

Put the `benchmark` label on a pull request into `main` that could change how fast tern is or what it allocates, such as one to a [benchmarked](performance.md#benchmarks) path, a query of the server or how a conversation is drawn. Leave it off everything else: a run takes six jobs that each build tern twice, and other pull requests wait for the same runners. What an unlabeled pull request makes do more work shows [the day after it merged](#the-benchmark-history).

```sh
gh pr edit <number> --add-label benchmark
```

`ci-benchmark-label.yml` then runs all benchmarks on every system, when the label is put on and on each push after that, and `repo-benchmark-comment.yml` writes one comment on the pull request when the run has ended, which later runs update.

- **What is compared** is the merge commit GitHub makes of the pull request with its first parent, so `main` with the change against the same `main` without it. GitHub makes none for a pull request that conflicts with `main`, and starts nothing for it until that is resolved. So neither a push nor taking the label off ends a run then: `gh run cancel <run>` does.
- **The warnings** are the counts that rose: [what is allocated](performance.md#what-it-allocates) and [what the server's database does](performance.md#what-the-database-does). They change only with the code and its input, so a single allocation more is one. Times, memory and frames are in the comment for reference, folded, with their noise. None of them is a warning, on any system.
- **It blocks nothing.** It is not in `check`, does not run in the merge queue, and a mark of a failed benchmark on the pull request holds no merge.
- **A push** ends the run of the commit before it and starts a new one at the end of the line. **Taking the label off** ends the run, and nothing is said of it. Another label changes nothing, and neither does closing or merging the pull request, so take the label off if the result no longer matters. A label that was put on while the pull request targeted another branch starts its first run at the next push after it targets `main`. Without the label a push lists a skipped run, which takes no runner.
- **No result** in the comment stands for each system and part without numbers, with the reason as far as GitHub says it: no runner, a run that was cancelled, or a benchmark that failed. It never means that nothing changed. A system without a runner is given up after three tries, about 45 minutes, while the others still measure, and each system's tables are in the run's summary as soon as its job ends. The comment waits for the whole run, since GitHub starts it only then.
- **A run that was dropped**, because over 100 waited or someone cancelled it, gets a comment that nothing was measured, with the command that starts it again: `gh run rerun <run>`. Use it only while nothing newer was pushed, since it ends the run of a newer commit as a push would.

**Who may do what.** The run builds the pull request, a fork's too, with the pull request's own copy of the workflows, so its token only reads and it cannot comment. `repo-benchmark-comment.yml` can, so it runs `main`'s copy of itself and of `scripts/ci-benchmarks-comment.py`, once the run has ended (`workflow_run`), and never checks out or runs the pull request ([Security Policy](../SECURITY.md#trust-boundaries)). From the run it takes only the small JSON files `benchmark-changes-<system>` and `benchmark-changes-desktop-<system>`. It reads at most 256 KiB of each and 1 MiB unpacked, and refuses a file whole when it holds anything but known fields, numbers, and names of letters, digits and a few signs that mean nothing in Markdown. That system then has no result. Why something was not compared is text the pull request can write, so only the run has it. Which pull request it is and whether it still has the label come from GitHub. A pull request can still hand over false numbers about itself.

A change to `ci-benchmark-label.yml` shows on its own pull request once that has the label. One to `repo-benchmark-comment.yml` or its script takes effect only on `main`.

### The benchmark history

`ci-benchmark-history.yml` measures `main` once a day against an accepted release, on macOS, Linux and Windows alike, with all the benchmarks, and keeps the numbers. So it shows what an unlabeled pull request changed, and a slow drift that no single change shows. How a number is judged, what the history holds and how to read it are in [The history of `main`](performance.md#the-history-of-main).

```sh
git fetch origin refs/benchmarks/history && git show FETCH_HEAD:README.md     # the history, to read
gh workflow run ci-benchmark-history.yml                                      # what is due now, without waiting for the time
gh workflow run ci-benchmark-history.yml -f baseline=v1.20270102.0 -f reason="<why>"
```

A run has three jobs. `plan` reads the history and says what is due, `measure` calls `ci-benchmarks.yml` for it, and `record` (**Keep the results**) adds what came of it to the history and opens the issues. The first run of a day measures `main` when it changed since a system's last result, and otherwise ends at once. A run that accepts another release measures `main` beside it right away. The later two are for what the first could not do:

- **A system without a runner** is measured again alone, with the same commit, by both later runs of the day. So is one of which GitHub does not say why it has no result. Each run tries three times, as [every benchmark run does](#ci-benchmarks). After that the day stays empty for that system, which is no failure and no regression, and the results of the others count as usual. GitHub still marks a run in which a job got no runner as failed, and one in which something could not be compared. The summary of `record` says what came of it.
- **A count that rose** is measured once more, together with the last commit that did not have the rise, on one runner. On a system that still lacks its result of the day, that waits. Only what this confirms becomes an issue.

**When.** At 12:17, 15:17 and 17:47 in Korea, since macOS runners are the easiest to get then. These are the macOS jobs of CI and the benchmarks from 2026-12-23 to 30, by the hour in Korea they were asked for:

| Hours (KST) | macOS jobs | Cancelled after 14 minutes or more without a runner | Longest wait for Windows |
| --- | ---: | ---: | ---: |
| 0 to 3 | 87 | 54% | 2 min |
| 3 to 6 | 23 | 52% | under 1 min |
| 6 to 9 | 17 | 24% | under 1 min |
| 9 to 12 | 84 | 39% | 3 min |
| 12 to 15 | 82 | 24% | 1 min |
| 15 to 18 | 105 | 30% | 3 min |
| 18 to 21 | 95 | 38% | 3 min |
| 21 to 24 | 60 | 45% | under 1 min |

All benchmarks take under two hours on every system at once, so they are not split over days. They wait in the same line as [every other benchmark run](#ci-benchmarks), and a run of the history waits for the one before it.

**What it may do.** Every job runs `main`'s code, and a run started on another branch does nothing. Only `record` can write, to the ref and to issues, and it builds nothing. The ref `refs/benchmarks/history` is outside `refs/heads`, like the [screenshots](git.md#screenshots), so it is in no branch list and no clone fetches it, and no ruleset covers it. Two runs that add to it at once both get in: a push that finds the ref moved is made again on top of what is there.

**When something goes wrong.** What to measure next follows from what the history holds, not from which run it is. So a run that was dropped, failed or was cancelled is made up for by the next one, and starting one again adds nothing twice. Only a run that was to accept a release has to be started again, with the release and the reason. To keep it from measuring for a while, turn the workflow off (`gh workflow disable ci-benchmark-history.yml`).

`scripts/test_benchmark_history.py` runs days of a small repository through it, with written results and answers of GitHub. A change to the workflow itself shows only on `main`, since GitHub runs a schedule from there alone.

### The desktop benchmarks

The second job of each system, `desktop`, measures how soon tern can be used, how much memory it holds and how long conversations open and scroll ([Desktop benchmarks](performance.md#desktop-benchmarks)). It goes as the first one does, with `scripts/benchmark-desktop.py --ab` in place of `scripts/benchmark.py --ab`: a table in the run's summary, and the results as the artifact `benchmarks-desktop-<system>`.

- **The builds.** Each side is built as it ships, `tern` and `tern-server` with their release profile, which took 16 to 21 minutes on macOS, 15 to 22 on Linux and 26 to 35 on Windows on 2026-12-29. The two share nothing that cargo builds: from one folder the candidate would run the reference's crates, and every change would be within noise. So both take the whole time. Measuring the startup and the memory takes about a quarter of an hour, and a job with these alone ended after 44 to 85 minutes. The scrolling adds about 17 minutes where tern keeps up with a display of 60 Hz. Measuring is stopped 20 minutes before the three hours a job may run, so the turns that ended by then are still compared and kept.
- **The display and the GPU.** No runner is left out for want of one. Linux runners have neither, so `scripts/ci-gpui-packages.sh start run` installs a virtual display and Mesa's software Vulkan device beside the libraries tern links against, as the check of the Linux packages does. WebKitGTK draws an agent's page in bubblewrap, which does not run on that image as it is, so the job turns off `kernel.apparmor_restrict_unprivileged_userns` first. macOS and Windows runners have a display of their own. The table names what each runner had, as far as the system says it. macOS named neither. A runner where tern draws no frame makes its results invalid and its job fail, with what tern printed last.
- **What it shows.** Compared are two builds on one runner, whose screen nobody sees, so the numbers say whether a change made tern slower, not how fast it is on a person's computer.

A build compared with itself on one runner of each on 2026-12-29 was within noise in all of its 8 startup and 12 memory workloads:

| System | Startup, noise, median (range) | Largest change shown | Memory, noise, median (range) | Largest change shown |
| --- | --- | --- | --- | --- |
| macOS | 31% (27% to 36%) | 12.7% | 4.2% (0.6% to 20%) | 2.9% |
| Linux | 9.7% (4.3% to 11%) | 3.4% | 1.2% (0.2% to 7.0%) | 1.2% |
| Windows | 6.7% (5.1% to 13%) | 4.5% | 3.4% (0.4% to 54%) | 3.7% |

A build made to start 300 ms later was called slower in all 8 startup workloads on each of them, and its memory within noise. The idle memory of `tern-server` varies most. As with the other benchmarks, "within noise" does not say that nothing changed, least of all on macOS.

Of the scrolling, the noise is known for Linux alone so far, and without [`pages`](performance.md#long-conversations). One build measured twice by turns on a runner on 2026-12-29 had a noise of 17% (4.5% to 166%) in its times. Its largest change was 13.3%, and one of 4.6% was a false alarm. In two runs a build that took 5 ms longer for each frame of `work` was called slower in the median and the p95 both times. One that took 1.5 ms longer for each frame of `messages` was called slower in the median both times, and in the p95 once.

A reference from before [#1213](https://github.com/terndotdev/tern/issues/1213) opens no thread when asked, and one from before [#1214](https://github.com/terndotdev/tern/issues/1214) scrolls none, so the workloads that need it are named as not compared, and the job fails with the rest of the table in place. On Windows such a build is not started at all ([Desktop benchmarks](performance.md#desktop-benchmarks)). A branch that left `main` before it has to be brought up to date first.

`scripts/test_benchmark_desktop.py` runs the script on stand-ins for tern, its server and the reader of their memory.

## Tests that need Node

A few of `tern-server`'s tests run Node: the Rust Codex client, its sessions and own mode's Codex controls on a fake app-server (`tests/it/codex_app_server.rs`), the Claude adapter's pipe (`tests/it/claude_pipe.rs`), and the terminals scenario, whose local server runs on Node (`tests/it/terminals.rs`). Some attach the Claude adapter from source, so they need its packages in `bridge/`. They are `#[ignore]`, so `cargo test` and the first `cargo nextest` skip them, and the `linux-server`, `macos` and `windows-server-test` jobs run them after they install Node and the packages (`scripts/ci-rust.sh node`, which runs only `tern-server`'s ignored tests, with the crates the job already built). They run when `tern-server` is affected or `bridge/` changed. While `scripts/windows-test-skips.txt` leaves out every one, `windows-server-test` installs neither Node nor the packages, and a change to `bridge/` alone does not start it. Once a line leaves the list, `scripts/ci-changes.py` turns those steps on again by itself.

Tests that run turns without a model and need nothing else use a provider in the test process (`crates/server/tests/it/common/fake_provider.rs`) instead, and run everywhere `cargo test` does: worktree launches, tracked folders, settlement and terminals (`tests/it/workspace.rs`), and idle session release and launch titles (`tests/it/sessions.rs`).

Until 2026-12-12 a `harnesses` job ran the `own_*` differential harnesses, which compared own mode with a scratch upstream server at `UPSTREAM_REF`. They were removed once matching upstream stopped being a goal; what they checked that tern decides itself moved to the tests above and to unit tests in the crates. The `own_*` tests that remain compare own mode with what upstream recorded once in `crates/server/tests/fixtures/own-*.json`, and run in every `cargo test`.

## What stays manual

- **Clicks and keys in the installed app.** [The installed app scenario](#the-installed-app-scenario) acts over the server's socket. A person who tries the installer looks at the window itself.
- **How the UI looks.** CI runs the views' logic, not their pixels. The user compares the light and dark screenshots shown in the chat ([Git](git.md#screenshots)) with T3 Code before a UI pull request moves on.
- **The recorded fixtures** in `crates/server/tests/fixtures/own-*.json`. Nothing records them again since the harnesses are gone, so a pull request that changes what own mode answers on purpose updates the fixture by hand and says why.
- **The two tests that write fixtures to `TERN_SEED_DIR`** (`crates/server-files/tests/it/reads.rs` and `refs.rs`), which record a seed rather than check one.
- **Recorded sessions** (`own_recorded`), which replay the user's own provider sessions and so run only on the user's Mac ([Recorded sessions](bridge-to-rust.md#recorded-sessions)).
- **Speed at run time.** `check` compiles the benchmarks and does not run them. The [CI: Benchmarks workflow](#ci-benchmarks) compares two builds when someone starts it or puts the [`benchmark` label](#the-benchmark-label) on a pull request, and [once a day](#the-benchmark-history) for `main`.
- **What the browser tab does with CORS, cookies and sign-ins.** It changes with each system's web view rather than with tern, so `scripts/measure-sign-ins.mjs` measures it when someone runs it ([CORS, cookies and sign-ins in the browser tab](browser-sign-in.md)).
- **The tailnet helper over hours, and on Tailscale's own network.** `common-tailnet` measures its memory for a few seconds, and no job signs in to Tailscale ([What to measure](remote-access.md#what-to-measure)).
- **Real providers.** No job signs in to a provider or sends a paid model message; the tests run fake providers and stand-ins.
- **Signing with a certificate.** Pull requests and manual runs sign the bundle and the disk image ad hoc. Only a release tag signs them with the Developer ID certificate and notarizes them, after a maintainer approves the `release` environment ([Signing in CI](release.md#signing-in-ci)). The installation guide says what macOS asks on first launch ([macOS](install.en.md#macos)).
- **Merge queue recovery after CI fails.** For a runner shortage that the [macOS retry](#macos-runner-shortages) could not recover, verify that the pull request is still on the intended head and re-queue it by hand.

## Speed

A pull request's CI is the wall clock from its push to `check` passing. Jobs that do not depend on each other run on their own runners, so a change waits for its slowest job, not for the sum: **macos** when it runs, usually a Windows job otherwise. That is why pull requests that touch no macOS-only code—and merge queue entries—skip **macos** and leave full macOS verification to pushes to `main` ([macOS on a pull request](#macos-on-a-pull-request)). It finished last in 63 of the 66 pull request runs of the day before that rule (#1321), which took 15.4 minutes at the median and 21.1 at the 90th percentile. Without it they would have taken 6.5 and 8.9.

- Rust jobs restore a cache only `main` saves (`Swatinem/rust-cache`): each is hundreds of megabytes and the repository keeps 10 GB, so caches pull requests saved would push `main`'s out. One set of them, a cache for each job, took 7.1 GB on 2026-12-23. A push that changes `Cargo.lock` or a crate's `Cargo.toml` saves a new set, and GitHub then drops the caches used least recently, so a job added here has to be worth its cache. Pushes to `main` run **macos** and save its cache, and `ci-macos.yml` also runs daily on `main` (and by hand via **Run workflow**).
- Jobs build only the crates a change affects ([When jobs run](#when-jobs-run)). The caches hold dependencies only, so compiling and linking tern's own crates is most of what a job spends, and a change to one view builds that view and `tern` instead of the whole workspace.
- A merge queue entry on whose exact code CI already passed runs no job ([Code CI already passed on](#code-ci-already-passed-on)). Before that, such an entry took 8 minutes at the median and up to 13 (#1857).
- Tests run with `cargo nextest`, which runs test binaries side by side.
- A test's output shows only when it fails, but for the two that draw a Mermaid diagram in the image viewer (`.config/nextest.toml`): now and then they take up to 25 seconds more on Windows, to look through the installed fonts for the first time, and why that is slow is not known (#1858). The lines that start with `diagram:` say which step took how long, after the seconds since the test started.
- Clippy and the tests of the client run as separate jobs on Linux and Windows, and the server's on Windows, so neither waits for the other's build. The server's stay in one job on Linux, which is not what a pull request waits for: another job would only take cache space.
- macOS runs clippy and the tests of both sides in one job. Keeping it to one job stays within the five concurrent standard macOS jobs GitHub's Free plan allows; merge queue entries now skip it (and the queue builds at most two entries at a time), and any runs a rebuilt entry leaves behind are cancelled ([Runs of destroyed entries](#runs-of-destroyed-entries)). See [macOS runner shortages](#macos-runner-shortages) for recovery.
- A change that selects every crate and runs **macos**, such as one to a dependency or `ci.yml`, waits on it (about 15 minutes) instead of the Windows tests. That is a deliberate trade (#1245): macOS runs the same checks on the same crates as Linux and Windows, where it used to test seven crates, and a change to one crate waits less on every platform.

Job times before and after #1245, with the caches `main` saved. Before is `main` at the time: #1243's pull request for one change to the client (which ran the whole client side, and the whole workspace on Windows), and #1237's for every crate. After is #1246 with `crates/usage-view` alone selected, and #1246 itself, which selects every crate.

| Job | One view, before | One view, after | Every crate, before | Every crate, after |
| --- | --- | --- | --- | --- |
| changes | 5s | 15s | 6s | 16s |
| client-clippy, now linux-client-clippy | 1m13s | 1m00s | 1m08s | 1m10s |
| client-test, now linux-client-test | 2m41s | 2m31s | 3m33s | 3m40s |
| server, now linux-server | skipped | skipped | 3m57s | 4m25s |
| windows-clippy, now windows-client-clippy | 3m19s | 3m07s | 2m33s | 3m43s |
| windows-test, now windows-client-test | 11m01s | 5m45s | 7m52s | 7m27s |
| windows-server, now windows-server-clippy and windows-server-test | skipped | skipped | in windows-test | 7m10s |
| macos | 3m44s | 6m36s | 4m07s | 17m32s |

The first every-crate macOS run spent 2m14s of its 17m32s building `tern-server` again for the tests that need Node; that step now builds with the crates the job already built. windows-test took between 7m52s and 11m36s on `main`'s runs that week.
- The toolchain installs with the minimal profile (`rust-toolchain.toml`).
- Debug info is set in `Cargo.toml`, not by CI: `[profile.dev]` keeps line tables for tern's own crates, so a panic still names the file and line of tern's frames, and `[profile.dev.package."*"]` drops debug info for dependencies. Full debug info was most of what test binaries took to link and what the cache took to restore. CI and local builds use the same profile, so do not set `CARGO_PROFILE_DEV_DEBUG` or other profile variables in a workflow or by hand: a different profile rebuilds the whole graph.
- `windows-client-test` and `windows-server-test` alone build otherwise (#1335), since a change waits for them: they link with the toolchain's own `rust-lld` instead of MSVC's `link.exe`, and `CARGO_PROFILE_TEST_DEBUG=0` leaves the line tables out of tern's crates too. A failed test still names the file and line of its panic; only a backtrace loses them. Dependencies have no debug info either way, so that setting rebuilds none of them. The linker does rebuild them, once, for the cache these jobs keep under a key of their own. The [Windows package](windows.md) links with `link.exe`, as what people install does.

Building the tests of every crate on Windows with the dependencies built, in seconds, each the mean of two builds on one runner ([run](https://github.com/terndotdev/tern/actions/runs/51201632128)):

| Tests of | `link.exe`, line tables | `link.exe`, no debug info | `rust-lld`, line tables | `rust-lld`, no debug info |
| --- | --- | --- | --- | --- |
| the client | 216 | 195 | 158 | 146 |
| the server | 165 | 142 | 161 | 136 |

`CARGO_PROFILE_TEST_STRIP=debuginfo` on top changed nothing, and the packed dependencies came to the same size with each linker.

Job times for every crate before and after #1335, with the dependencies cached and without the time a push to `main` takes to save the cache. Before is the median and the range of the last 20 pushes to `main` up to 2026-12-22, since the runners differ. After is one pull request run each ([client](https://github.com/terndotdev/tern/actions/runs/51213662026), [server](https://github.com/terndotdev/tern/actions/runs/51212218195)).

| Job | Before | After |
| --- | --- | --- |
| windows-client-test | 7m07s (5m07s to 7m58s) | 4m31s |
| windows-server, now windows-server-clippy and windows-server-test | 7m31s (5m32s to 9m16s) | 2m17s and 6m11s |

## macOS runner shortages

The merge queue skips **macos**, so the retry below has nothing to retry and does not run: the `changes` job's `queue` step in `ci.yml` is off (`if: false`). It stays for the day the queue runs **macos** again.

When GitHub runs short of standard macOS runners, it has cancelled jobs after about 15 minutes without starting them. In a first-attempt merge queue CI run, `macos-recovery` reads the original job and its GitHub annotations. It schedules one more call to `ci-macos.yml` only when GitHub reports that it could not acquire a hosted runner and the cancelled job has no runner or steps. The queue's `codex-review` status must have passed, and the other CI jobs must have passed or been skipped. The entry must still point to the same commit and the same open, same-repository pull request head. It may be behind others in the queue: when one ahead of it fails, GitHub builds the entries behind it again under new refs and deletes the old ones, so an entry whose ref is gone gets no retry and the rebuilt one starts CI over. An entry runs its first macOS job or its retry, never both at once. A rebuilt entry's new ref has another name, so CI's `concurrency` group does not cancel the run on the old one. `repo-merge-queue-cleanup.yml` does once the new one starts ([Runs of destroyed entries](#runs-of-destroyed-entries)), so an entry holds two of the five jobs only until then. A fork, a changed head, another failure or unclear API evidence leaves the missing macOS run failing. The retry and its result appear in the `check` summary. A second shortage still fails `check`, and the queue's existing 60-minute deadline applies to both attempts. The first job is cancelled about 15 minutes in, and a retry that checks every crate takes about 15 minutes more once it has a runner, so it ends about 30 minutes in. That leaves the retry about half an hour of the deadline to find a runner, and a change to fewer crates leaves more.

[A historical queue run](https://github.com/terndotdev/tern/actions/runs/48814481241) shows the runner-acquisition failure and eviction. [A run on 2026-12-21](https://github.com/terndotdev/tern/actions/runs/50846915142) scheduled the retry live and got a runner, though a flaky test (#1273) then failed it. [#1307's entry on 2026-12-22](https://github.com/terndotdev/tern/actions/runs/50989496577) got a runner on its retry, passed and merged.

Nothing retries the job on a pull request, where a missing runner fails `check` too. Run it again with `gh run rerun <run> --failed`. [CI: Benchmarks](#ci-benchmarks) and [a release](#release-workflow) try again by themselves on every system, and tell a missing runner from other cancellations the same way (`scripts/missing_runner.py`).

GitHub evicts the entry when a required check fails, and an Actions job rerun still uses its original ref and SHA. This retry runs within CI while the entry is still live and uses only read permissions. The built-in token's workflow trigger exceptions do not list `merge_group`, so an automatic re-enqueue would also need a verified way to trigger fresh CI. [Merge queue](https://docs.github.com/en/repositories/configuring-branches-and-merges-in-your-repository/configuring-pull-request-merges/managing-a-merge-queue) · [Job reruns](https://docs.github.com/en/actions/how-tos/manage-workflow-runs/re-run-workflows-and-jobs) · [Workflow triggers](https://docs.github.com/en/actions/how-tos/write-workflows/choose-when-workflows-run/trigger-a-workflow#triggering-a-workflow-from-a-workflow)

- CI already uses one standard macOS job per entry. Reducing queue build concurrency would use fewer runners at once and make waiting pull requests take turns against the same pool.
- The job timeout limits execution time. Increasing it does not extend the wait for a standard hosted runner. A larger runner requires Team or Enterprise Cloud and is billed even for public repositories. The published rate for the M2 Pro runner is US$0.102 per minute. [Job timeout](https://docs.github.com/en/actions/reference/workflows-and-actions/workflow-syntax#jobsjob_idtimeout-minutes) · [Larger runners](https://docs.github.com/en/actions/how-tos/manage-runners/larger-runners/manage-larger-runners) · [Pricing](https://docs.github.com/en/billing/reference/actions-runner-pricing)
- A self-hosted runner can wait in a queue for up to 24 hours, but the merge queue can still time out first. It also needs a Mac, maintenance and isolation for public pull requests. [Actions limits](https://docs.github.com/en/actions/reference/limits) · [Runner security](https://docs.github.com/en/actions/reference/security/secure-use#hardening-for-self-hosted-runners)

## Adding a check

When something broke that CI let through:

1. Find the cheapest check that fails on it: a test in the crate when it is logic, a script in `scripts/` when it is packing, shipping or a property of the repository.
2. Put it in the job whose inputs it needs, or in a new job when none fits; a new job goes in `check`'s `needs`.
3. Give the paths that can break it a rule in `scripts/ci-changes.py`, so pull requests that touch them run it.
4. Show it fails: push a commit that breaks it on the pull request, see the job fail, then drop the commit.
5. Say what it guarantees in [Jobs](#jobs) above.

A check that fails now and then is fixed or taken out the day it is seen: a last line of defense that cries wolf gets ignored.
