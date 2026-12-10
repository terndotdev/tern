# Git

## Commits in a pull request

A pull request keeps the size of one feature, up to the limit in [Size](#size), and its commits are split into logical steps, so a reviewer can read it one step at a time. Each commit builds and passes `cargo test`.

A feature usually splits like this:

1. Wire types in `crates/protocol`.
2. Logic and its tests in `crates/core`, or in the feature's own crate (`docs/crates.md`).
3. The UI in `crates/app`.
4. English and Korean text in the feature's `text.rs`, or in `crates/app/src/l10n.rs` for a view the app draws, when the UI step does not already carry it.

A server change, such as a step that moves a group from the bridge to Rust, usually splits like this:

1. Refactors, renames and moves it needs.
2. Wire, projection and schema changes (`crates/protocol`, `crates/server-wire`, `crates/server-projection`, `crates/server-store`).
3. The Rust logic and its unit tests in the crate that owns it (`crates/server-<area>`).
4. Wiring it into its callers (`crates/server`, `crates/server-threads`) and, in a switch, removing the bridge's side with the `PROTOCOL_VERSION` bump (`bridge/`, `crates/server-bridge`).
5. Differential harnesses (`crates/server/tests/`, `scripts/harness-groups.py`) and docs (`docs/`).

A single commit of several hundred lines across many crates usually hides more than one of these steps.

Refactors, renames and moves go in their own commits, ahead of the change that needs them, so the behavior change is not buried among them. Fixes from review go in new commits; do not rewrite pushed history unless asked.

## Size

A pull request aims at 1,500 to 2,000 changed lines and stays under 3,000. `Cargo.lock` and recorded fixtures do not count. Each review, and each `@codex review` after a fix, reads the whole diff, so a large pull request costs its size again on every round. #330 (about 11,000 lines) was read four times.

A feature larger than that becomes several pull requests, stacked, each on the last, and each opened without waiting for the one below it to pass CI or review:

- Each one is a slice a reviewer can read on its own, with its own tests, and leaves `main` working when it merges.
- A stack keeps at most three unmerged pull requests open. The ones above are written against code that review may still change, so a deeper stack costs more rework. Open the next slice when the bottom one merges.
- When review changes the signature or behavior of anything an upper pull request uses, check the upper branch locally for conflicts and behavior shifts, and follow [CONTRIBUTING.md](../CONTRIBUTING.md#size-and-stacks) for when to push it. A rebase alone catches conflicts and CI catches what no longer builds or passes, but a changed behavior that no test covers only shows up if someone looks.
- Only the pull request whose base is `main` gets auto-merge or is merged. An upper pull request whose base is still the branch below it must not be merged or have auto-merge on: it would merge into that branch, fold the two into one large pull request, and give it a new head that needs a full `codex-review` again (#338 and #340). When the one below merges, GitHub retargets the next to `main`; then mark it ready and turn on its auto-merge.
- New code that replaces old code can land dormant, behind an opt-in such as an environment variable the tests and harnesses set, so it is checked as it grows. A last, small pull request makes it the default and removes the old code.

## Merging

`main` takes a pull request through GitHub's merge queue, which runs CI on the pull request on top of `main` and every pull request queued ahead of it, and squashes it in only when that passes ([CI](ci.md#the-merge-queue)). Two pull requests that pass on their own but break `main` together no longer both land.

- Turn on auto-merge with `gh pr merge --auto`. Once `check` and `codex-review` pass on the head, GitHub adds the pull request to the queue, and the queue merges it a few minutes later, after CI passes on its entry. The queue squashes, so no strategy flag is needed: `--squash` only prints a note that the queue sets it. `--delete-branch` (`-d`) fails with "Cannot use `-d` or `--delete-branch` when merge queue enabled" and turns nothing on. GitHub deletes the branch on GitHub when the pull request merges; a local branch or worktree stays until you clean it up.
- `gh pr merge` without `--auto` on a pull request whose checks already passed adds it to the queue at once. Either way, the command returns before the merge, so wait for the pull request to show as merged, not for the command, before rebasing what sits above it.
- A pull request that fails in the queue leaves it, and its timeline says why. Fix it, push, and run `gh pr merge --auto` again if auto-merge is off.
- A queued pull request still counts as open, so a stack's upper pull request is retargeted to `main` only once the queue has merged the one below.

## Opening and updating a pull request

See [CONTRIBUTING.md](../CONTRIBUTING.md#flow) for the pull request, push, and review flow.

