# Rust rules

The rules every Rust change in tern follows, for people and agents. `CLAUDE.md` gives the direction; this page holds the details. Pull request and issue rules are in `CONTRIBUTING.md`.

## Errors

- Return `Result` or `Option` and say what went wrong and what to do next, so the person using tern can tell the cause. Do not use `unwrap()`, `expect()` or `panic!()` in code that is not a test: a panic can lose data and hides the cause.
- Exceptions: tests, and a place where an invariant is provable. Write the invariant in a comment next to the call.
- Go on with the next task after an error that can be recovered from, and report it. Stop the task on an error that risks losing or corrupting data.

## Dependencies and `unsafe`

- Ask before adding a crate, and say why the standard library or a crate tern already uses is not enough.
- `unsafe_code` is denied for the whole workspace (`[workspace.lints.rust]`). An `#[allow(unsafe_code)]` needs a comment that says why it is needed and what keeps it sound, and the pull request names every one it adds.
- Prefer borrowing to `clone()`. Do not clone only to quiet the borrow checker; a clone that is the simplest correct choice and cheap can stay.

## Do not hide a problem

- No `#[allow(...)]` or `#[expect(...)]` to silence a lint, no loosened lint or test settings, no deleted or `#[ignore]`d tests. Fix the cause.
- Do not delete or change existing features or a person's data unless the issue asks for it.

## What is enforced today

- `[workspace.lints]` in `Cargo.toml` denies `unsafe_code` and `mod_module_files` and warns on `clippy::all`. Every crate takes it with `[lints] workspace = true`.
- Nothing enforces the first rule above yet. `clippy::unwrap_used`, `expect_used` and `panic` are off, and the code has many such calls, tests included. Turning them on needs a count of the hits outside tests and a start at `warn`, with `allow-unwrap-in-tests`, `allow-expect-in-tests` and `allow-panic-in-tests` in `clippy.toml`. Until then, review keeps the rule.

## Before you finish

Run, fix every error and warning, and run again (`CLAUDE.md`, "Commands"):

- `cargo fmt --all`
- `cargo clippy --workspace --all-targets --locked -- -D warnings`, which also checks that everything compiles
- `cargo test --workspace --locked`, with a scratch `HOME` and `TERN_KEYCHAIN=off`
- `cargo build --release` only when the change touches the build, the release or the bundle: it is slow, and CI builds the bundle.

Tests cover what tern decides, and the error and edge cases of it.

## Report

Say which commands you ran, their results and how many tests passed. Name each check you could not run and why. Never report a check as passed when you did not run it.
