# Rust rules

The rules every Rust change in tern follows, for people and agents. `CLAUDE.md` gives the direction; this page holds the details. Pull request and issue rules are in `CONTRIBUTING.md`.

## Errors

- Return `Result` or `Option` and say what went wrong and what to do next. A panic can lose data and hide the cause.
- Outside tests, use `unwrap()`, `expect()` or `panic!()` only when the surrounding code proves the failure impossible. Explain the proof next to the call. Put a single `#[expect(clippy::expect_used, reason = "the preceding push made the vector nonempty")]` on the smallest statement that needs it, using the matching lint and the actual proof.
- If a lock is poisoned, stop the affected operation. A panic may have left the protected state half updated. Do not use it, save it or report success. Tell callers what failed and how to recover, for example by reloading the last saved state before retrying.
- Go on with the next task after an error that can be recovered from, and report it. Stop the task on an error that risks losing or corrupting data.

## Dependencies and `unsafe`

- Ask before adding a crate, and say why the standard library or a crate tern already uses is not enough.
- `unsafe_code` is denied for the whole workspace (`[workspace.lints.rust]`). An `#[allow(unsafe_code)]` needs a comment that says why it is needed and what keeps it sound, and the pull request names every one it adds.
- Prefer borrowing to `clone()`. Do not clone only to quiet the borrow checker; a clone that is the simplest correct choice and cheap can stay.

## Do not hide a problem

- Do not silence lints with `#[allow(...)]` or `#[expect(...)]`. The only exceptions are the documented `unsafe_code` allowance, the single-lint `#[expect(..., reason = "...")]` for a proven invariant above, `clippy::disallowed_methods` in `crates/app` as [Window state](state.md#checks-and-migration) says, and a single-lint `#[allow(..., reason = "...")]` on a public item of `tern-state` when the lint fires in only one of [the app's two checks](ci.md#the-apps-second-check). Do not loosen lint or test settings, delete tests or mark them `#[ignore]`.
- Do not delete or change existing features or a person's data unless the issue asks for it.

## Comments

- Say why the code is the way it is, and what breaks if someone changes it.
- If a comment has to explain what the code does, make the name or the structure clearer first. A doc comment (`///`, `//!`) is different: it says what the item or module is for.

## Refine before you push

Once the change works and its checks pass, read the whole diff once, as someone who sees it for the first time.

- Refine names, structure, duplication and comments. Keep the logic, unless the new one gives exactly the same results and clearly takes less time or memory.
- Refine only what this change touched, and report what you see elsewhere. The same bug in another place is not refinement: fix it with the change.
- Do not add an abstraction for code used in one place. A design system component is different: it belongs in `tern-ui` even when one view uses it ([Budgets](crates.md#budgets)).
- Do it once per pull request, then run the checks again.
- Fold it into the commit that wrote the code. A refactor the change needs first still goes ahead of it ([Git](git.md)).

## What is enforced today

- `[workspace.lints]` in `Cargo.toml` denies `unsafe_code` and `mod_module_files` and warns on `clippy::all`. Every crate takes it with `[lints] workspace = true`.
- Every workspace target warns on `clippy::unwrap_used`, `clippy::expect_used` and `clippy::panic` through `[workspace.lints.clippy]`. The exemptions in `clippy.toml` apply in test bodies. Check helpers, binaries, examples, build scripts and code behind optional features too.
- `crates/app/clippy.toml` bans the methods by which the window could update itself from inside its own update ([Window state](state.md#checks-and-migration)). Clippy reads the nearest `clippy.toml` alone, so that file repeats the root's settings: change both.
- The app is linted a second time with `tern-state` as a module of its own, which reports what nobody uses of it ([CI](ci.md#the-apps-second-check)).

## Before you finish

Run, fix every error and warning, and run again (`CLAUDE.md`, "Commands"):

- `scripts/verify`, which formats, lints and tests the crates the change affects. CI checks the whole workspace.
- `cargo build --release` only when the change touches the build, the release or the bundle: it is slow, and CI builds the bundle.

Tests cover what tern decides, and the error and edge cases of it.

A test's name says the behavior it keeps, as a sentence. A test for a fixed bug also says in a comment what the user met, so whoever breaks it knows what comes back.

### Tests a system leaves out

One test that runs on macOS, Linux and Windows is better than one for each. When a `cfg` keeps a test from one of them, a line right above that `cfg` names the systems left out, in the order macOS, Linux, Windows, and says why:

```rust
// Not on Windows: it has no login shell.
#[cfg(unix)]
#[test]
fn a_real_login_shell_is_read() {

// Not on macOS, Linux: `checks_a_path_exactly_as_the_agent_sent_it` covers it.
#[cfg(windows)]
#[test]
fn asks_about_a_name_windows_reads_differently() {
```

- When the other systems have a test of their own for it, the reason names that test, as in the second one.
- A module of tests has the line above its own `cfg`, and a file for the whole of itself above its `#![cfg(...)]`. The tests in it need none.
- Only a `cfg` on a test or on a module of tests needs a reason. A test in a module that is itself built for one system, such as `mod linux;`, tests code the others do not have.
- The line names every system its own `cfg` cannot hold on, also inside a module that leaves one of them out already. A feature or an architecture in the `cfg` is no system and is not named.
- `scripts/check-left-out-tests.py` fails in CI without the line, or when it names other systems, and says what to write ([CI](ci.md#tests-on-each-system)).
- A test that needs a link makes it with `tern_server_paths::testing::link`: a link to a folder needs no right on Windows, and one to a file fails there without Developer Mode and says so. Keep the two in tests of their own.

### Tests and time

A test gives the same result on a slow computer as on a fast one.

- **A rule with a time in it:** the code takes the time as an argument, or reads a clock a test can stop: `cx.background_executor().now()` in a view, tokio's paused clock in async code that waits for no program, file or socket. The app passes `Instant::now()`. Crates that also build for a browser take `tern_core::Instant`, as the standard library's has no clock there ([Web client](web.md#what-builds-for-a-browser)). The test picks the times and checks the rule just before it ends and as it ends.
- **Something that must come:** wait for the event itself, or look for it in a loop, with the crate's one long limit of a minute, such as `PATIENCE`. The limit only stops a test that hangs, so never tune it.
- **Something that must not take long:** show it without a clock, such as by counting calls. Where only real time can, set the bound far over what a slow runner needs and well under what the wrong behavior would take: a minute for a program that would run for ten.
- **Something that must not come:** a short wait is fine, since a slow computer cannot fail it. Better, wait for a sign that the work is done, then look.

## Report

Say which commands you ran, their results and how many tests passed. Name each check you could not run and why. Never report a check as passed when you did not run it.
