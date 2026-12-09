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
- When review changes the signature or behavior of anything an upper pull request uses, rebase the upper branch locally to catch conflicts and behavior shifts, and note what changed and how it adapted in a "Changed below this PR" section of its body when you push it. A rebase alone catches conflicts and CI catches what no longer builds or passes, but a changed behavior that no test covers only shows up if someone looks. Do not push upper draft pull requests after every intermediate commit, fix or merge below: each push triggers a full CI run, so keep rebases local until the upper pull request moves onto `main` or the round below has settled.
- Only the pull request whose base is `main` gets auto-merge or is merged. An upper pull request whose base is still the branch below it must not be merged or have auto-merge on: it would merge into that branch, fold the two into one large pull request, and give it a new head that needs a full `codex-review` again (#338 and #340). When the one below merges, GitHub retargets the next to `main`; then mark it ready and turn on its auto-merge.
- New code that replaces old code can land dormant, behind an opt-in such as an environment variable the tests and harnesses set, so it is checked as it grows. A last, small pull request makes it the default and removes the old code.

## Opening and updating a pull request

To avoid spending CI runner minutes and automated review quota on failing commits, work-in-progress pushes, or repeated pushes per commit:

1. Commit locally in logical steps and run local formatting, clippy, and relevant tests first. Do not push after each commit: every push to an open pull request runs the full Linux and macOS CI matrix. Once the slice is ready, push once and open the pull request as a **draft** (`gh pr create --draft --assignee @me`). The assignee is whoever answers for the pull request: the person who opened it, or for an agent's pull request, the account it runs as. When it does work from an issue, its body says `Closes #<issue>` (`Part of #<issue>` for one slice of a stack, and `Closes` on the last slice), and it is assigned to the issue's assignee as well.
2. Wait for CI (`check`) to pass before marking the pull request ready for review (`gh pr ready`), which runs the first automated Codex review.
3. Address all CI failures and review findings together locally, verify all checks pass again, and push once.
4. On each addressed Codex (or review) comment thread, reply with a link to the commit that fixed it and resolve the review thread.
5. Comment `@codex review` **once** on the pull request (after all fixes are pushed) to review the updated head commit.

