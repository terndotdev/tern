# Rust rules

The rules every Rust change in tern follows, for people and agents. `CLAUDE.md` gives the direction; this page holds the details. Pull request and issue rules are in `CONTRIBUTING.md`.

## Errors

- Return `Result` or `Option` and say what went wrong and what to do next. A panic can lose data and hide the cause.
- Outside tests, use `unwrap()`, `expect()` or `panic!()` only when the surrounding code proves the failure impossible. Explain the proof next to the call. Where the lint is enabled, put a single `#[expect(clippy::expect_used, reason = "the preceding push made the vector nonempty")]` on the smallest statement that needs it, using the matching lint and the actual proof.
- If a lock is poisoned, stop the affected operation. A panic may have left the protected state half updated. Do not use it, save it or report success. Tell callers what failed and how to recover, for example by reloading the last saved state before retrying.
- Go on with the next task after an error that can be recovered from, and report it. Stop the task on an error that risks losing or corrupting data.

## Dependencies and `unsafe`

- Ask before adding a crate, and say why the standard library or a crate tern already uses is not enough.
- `unsafe_code` is denied for the whole workspace (`[workspace.lints.rust]`). An `#[allow(unsafe_code)]` needs a comment that says why it is needed and what keeps it sound, and the pull request names every one it adds.
- Prefer borrowing to `clone()`. Do not clone only to quiet the borrow checker; a clone that is the simplest correct choice and cheap can stay.

## Do not hide a problem

- Do not silence lints with `#[allow(...)]` or `#[expect(...)]`. The only exceptions are the documented `unsafe_code` allowance and the single-lint `#[expect(..., reason = "...")]` for a proven invariant above. Do not loosen lint or test settings, delete tests or mark them `#[ignore]`.
- Do not delete or change existing features or a person's data unless the issue asks for it.

## What is enforced today

- `[workspace.lints]` in `Cargo.toml` denies `unsafe_code` and `mod_module_files` and warns on `clippy::all`. Every crate takes it with `[lints] workspace = true`.
- `tern-l10n` was the first crate to warn on `clippy::unwrap_used`, `expect_used` and `panic`. Check each crate root for current coverage (#825). Enable the lints one crate at a time once its hits are handled across all targets. `clippy.toml` exempts test code, but integration-test helpers, `testing` features and examples still need checking.

## Before you finish

Run, fix every error and warning, and run again (`CLAUDE.md`, "Commands"):

- `cargo fmt --all`
- `cargo clippy --workspace --all-targets --locked -- -D warnings`, which also checks that everything compiles
- `cargo test --workspace --locked`, with a scratch `HOME` and `TERN_KEYCHAIN=off`
- `cargo build --release` only when the change touches the build, the release or the bundle: it is slow, and CI builds the bundle.

Tests cover what tern decides, and the error and edge cases of it.

## Report

Say which commands you ran, their results and how many tests passed. Name each check you could not run and why. Never report a check as passed when you did not run it.
