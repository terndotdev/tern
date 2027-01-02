# AGENTS.md

Read [CLAUDE.md](CLAUDE.md) for repository conventions, [CONTRIBUTING.md](CONTRIBUTING.md) for how pull requests and pushes are made and [SECURITY.md](SECURITY.md) when handling credentials or changing a trust boundary.

## Code Review Rules

- Post only P0 and P1 findings. Do not post P2 or P3 findings, and do not raise a finding's priority to get it posted.
- P1 means a failure a user hits in normal use, or one that cannot be undone:
	- Data loss or corruption, including stored threads, settings, the database schema and migrations.
	- Crashes, panics, hangs or deadlocks, including blocking the async runtime and running an external process without a timeout.
	- A failed operation that reports success.
	- Credentials in source, fixtures, logs or error messages, or redaction that lets part of one through.
	- Missing authentication or authorization, caller-controlled paths or commands used without validation, or a GitHub Actions job with write access that runs pull request code.
	- Code or tests that read or change the user's real data or credentials (the home directory, the keychain, `gh`, `~/.claude*`, `~/.codex`, `~/.ssh`) instead of a scratch folder and fakes, or tests that send paid model requests.
	- User-visible text that names T3 Code. Former names that are only read, to keep stored data and older clients working, are not findings (`docs/server.md`, "Former names").
	- Shared features, UX/UI rules, or bug fixes (such as shortcut remapping, input fallbacks, focus, or layout behavior) implemented for or gated to only one OS via `cfg!(target_os = ...)` / `#[cfg(target_os = ...)]` without a genuine OS or engine limitation, leaving another supported OS diverging. Platform adapters, OS APIs, platform constants (such as `cmd-enter` vs. `ctrl-enter` or native window chrome), and documented OS/engine limitations are not findings.
	- CI, build, or release workflow breakage that PR checks do not catch before merge (for example, `main`-only cache save/restore such as `Swatinem/rust-cache` stripping non-Cargo files from `target/` and leaving empty directories behind, directory-only cache checks that ignore missing executables or Windows `.exe`, or release-only signing/packaging paths).
- Everything else is P2 or lower: failures that need rare timing, unusual Git or shell configuration or another narrow edge case, style, naming, refactoring, crate layering, file length, missing tests, docs, performance without a hang, and logging. CI already checks formatting, clippy, layers and tests.
- Judge from this repository only. `upstream/` is not checked out, so do not report differences from upstream. Skip code marked `matches upstream on purpose` unless it is a security or data-loss bug.
- Name the trigger and the failure in one or two sentences at the affected line.
