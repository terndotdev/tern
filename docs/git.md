# Git

## Commits in a pull request

A pull request keeps the size of one feature, up to the limit in [Size](#size), and its commits are split into logical steps, so a reviewer can read it one step at a time. Each commit builds and passes `cargo test`.

A feature usually splits like this:

1. Wire types in `crates/protocol`.
2. Logic and its tests in `crates/core`, or in the feature's own crate (`docs/crates.md`).
3. The UI in the feature's view crate (`crates/<feature>-view`), and its wiring in `crates/app`, which only composes.
4. English and Korean text in the `src/text.rs` of the feature's view or logic crate, or in `crates/app/src/l10n.rs` for a view the app draws, when the UI step does not already carry it ([l10n](l10n.md)).

A server change, such as a new method or a change to an agent's adapter, usually splits like this:

1. Refactors, renames and moves it needs.
2. Wire, projection and schema changes (`crates/protocol`, `crates/server-wire`, `crates/server-projection`, `crates/server-store`).
3. The Rust logic and its unit tests in the crate that owns it (`crates/server-<area>`).
4. Wiring it into its callers (`crates/server`, `crates/server-threads`). A change to what `tern-server-claude` and the Claude adapter say to each other changes both sides in one commit, `crates/server-claude/src/pipe.rs` and `bridge/src/claude/`, and bumps `PROTOCOL_VERSION` in `pipe.rs` and `CLAUDE_PROTOCOL_VERSION` in `bridge/src/claude/protocol.ts` together.
5. Integration tests (`crates/server/tests/`) and docs (`docs/`).

A single commit of several hundred lines across many crates usually hides more than one of these steps.

Refactors, renames and moves go in their own commits, ahead of the change that needs them, so the behavior change is not buried among them. Fixes from review go in new commits; do not rewrite pushed history unless asked.

## Size

A pull request aims at 1,500 to 2,000 changed lines and stays under 3,000. `Cargo.lock` and recorded fixtures do not count. Each review, and each `@codex review` after a fix, reads the whole diff, so a large pull request costs its size again on every round. #330 (about 11,000 lines) was read four times.

If an issue fits under 3,000 changed lines, keep it in one pull request and separate its phases or operations as commits. Do not split a small or medium issue into tiny per-file pull requests—every pull request pays a full CI, review and merge-queue round of its own—unless the issue or user explicitly asks for separate pull requests.

A feature larger than that becomes several pull requests, stacked, each on the last, and each opened without waiting for the one below it to pass CI or review:

- Each one is a slice a reviewer can read on its own, with its own tests, and leaves `main` working when it merges.
- A stack keeps at most three unmerged pull requests open. The ones above are written against code that review may still change, so a deeper stack costs more rework. Open the next slice when the bottom one merges.
- When review changes the signature or behavior of anything an upper pull request uses, check the upper branch locally for conflicts and behavior shifts, and follow [CONTRIBUTING.md](../CONTRIBUTING.md#size-and-stacks) for when to push it. A rebase alone catches conflicts and CI catches what no longer builds or passes, but a changed behavior that no test covers only shows up if someone looks.
- Only the pull request whose base is `main` gets auto-merge or is merged. An upper pull request whose base is still the branch below it must not be merged or have auto-merge on: it would merge into that branch, fold the two into one large pull request, and give it a new head that needs a full `codex-review` again (#338 and #340). When the one below merges, GitHub retargets the next to `main`; then mark it ready and turn on its auto-merge.
- New code that replaces old code can land dormant, behind an opt-in such as an environment variable the tests set, so it is checked as it grows. A last, small pull request makes it the default and removes the old code.

## Merging

`main` takes a pull request through GitHub's merge queue, which runs CI on the pull request on top of `main` and every pull request queued ahead of it, and squashes it in only when that passes ([CI](ci.md#the-merge-queue)). Two pull requests that pass on their own but break `main` together no longer both land.

- Turn on auto-merge with `gh pr merge --auto`. Once `check` and `codex-review` pass on the head, GitHub adds the pull request to the queue, and the queue merges it a few minutes later, after CI passes on its entry. The queue squashes, so no strategy flag is needed: `--squash` only prints a note that the queue sets it. `--delete-branch` (`-d`) fails with "Cannot use `-d` or `--delete-branch` when merge queue enabled" and turns nothing on. GitHub deletes the branch on GitHub when the pull request merges; a local branch or worktree stays until you clean it up.
- `gh pr merge` without `--auto` on a pull request whose checks already passed adds it to the queue at once. Either way, the command returns before the merge, so wait for the pull request to show as merged, not for the command, before rebasing what sits above it.
- A pull request that fails in the queue leaves it, and its timeline says why. Fix it, push, and run `gh pr merge --auto` again if auto-merge is off.
- A queued pull request still counts as open, so a stack's upper pull request is retargeted to `main` only once the queue has merged the one below.

## Opening and updating a pull request

See [CONTRIBUTING.md](../CONTRIBUTING.md#flow) for the pull request, push, and review flow, and [CONTRIBUTING.md](../CONTRIBUTING.md#issues) for the issue it starts from.

- Codex reviews when the pull request is marked ready, and again on a `@codex review` comment. That comment is the only place `@codex` goes: written in a title, a body or another comment, it asks Codex for a cloud task, which answers that it needs an environment, and no review starts.
- Ask for a review once the stack's rebases are done and the head is the commit that will merge, since each review reads the whole diff and a new head after it needs a new one ([CI](ci.md)).

## Screenshots

A pull request that changes what the UI shows is checked from screenshots of it in light and in dark, which the user reviews in the chat, comparing them with T3 Code ([CI](ci.md#what-stays-manual)).

- Show them to the user in the chat at full resolution (2x on a Retina display), not scaled down, with a 1:1 crop of the part that changed beside each.
- Take them from the app built from the pull request's head, on a scratch `HOME` with `TERN_KEYCHAIN=off`, never on your own data.
- Nothing personal goes into a picture, since the repository is public. Use fake data. If something personal still shows, such as a name, an email address, a home folder path or an account, blur it until no letter shape is left. Cover a token, pairing code or other credential with a solid box, since blurred text can be recovered.
- Also put them in the pull request. Store them with `scripts/pr-images.sh <pull request number> <image>...`, which adds them to `refs/screenshots/pr-<number>` and prints an address for each. Never push them to a branch: branches pile up, while a ref outside `refs/heads` shows in no branch list and no clone fetches it. Keep the ref after the merge, so the body's images keep loading.
- Lay them out in tables in the body, light and dark as columns and a view or state per row, with the 1:1 crops in the same shape. Make every image column the same width: give each image in them the same `width`, and capture light and dark at the same size. Use a table wherever else the body compares things, such as before and after or measurements:

  ```html
  | | Light | Dark |
  | --- | --- | --- |
  | Grouped | <img src="<address>" width="360" alt="light, grouped"> | <img src="<address>" width="360" alt="dark, grouped"> |
  | Crop | <img src="<address>" width="360" alt="light, crop"> | <img src="<address>" width="360" alt="dark, crop"> |
  ```
- Once the user answers in the chat with their review, go on to the next step, such as marking the pull request ready or merging it, without asking again. A change they ask for is made, captured and shown again first, before the whole `scripts/verify` runs or anything is pushed ([Names and body](../CONTRIBUTING.md#names-and-body)).
- A change you can only judge by using it, such as scrolling or an animation, is tried in the app before the pull request is marked ready.
- A patch made only to take screenshots, such as one that renders a window to an image, stays out of the pull request.

## After merging

Once the pull request shows as merged:

- Remove its local branch and worktree. GitHub deletes the branch on GitHub.
- Remove the target folder you built it in (`CARGO_TARGET_DIR`), unless another worktree still uses it, and any scratch `HOME` or base folder you ran it on.
- Drop temporary patches and stashes you made for it.
- If the pull request had an upper one in its stack, rebase that on `main` and mark it ready ([Size](#size)).

