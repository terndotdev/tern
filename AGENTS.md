# AGENTS.md

Read [CLAUDE.md](CLAUDE.md) for repository conventions, [CONTRIBUTING.md](CONTRIBUTING.md) for how pull requests are made and [SECURITY.md](SECURITY.md) when handling credentials or changing a trust boundary.

## Pushing and CI

- Every push to an open pull request runs the full Linux and macOS CI matrix. Do not push after each commit or while work is still in progress.
- Commit locally in logical steps, finish the planned slice or review round, run the local checks, and push once.
- In a pull request stack, do not push upper draft pull requests after every commit, fix or merge below. Keep upper rebases local until an upper pull request becomes the next one on `main` or the round below has settled, then push once.

## Review guidelines

- Post only P0 and P1 findings. Do not post P2 or P3 findings, and do not raise a finding's priority to get it posted.
- P1 means a failure a user hits in normal use, or one that cannot be undone:
	- Data loss or corruption, including stored threads, settings, the database schema and migrations.
	- Crashes, panics, hangs or deadlocks, including blocking the async runtime and running an external process without a timeout.
	- A failed operation that reports success.
	- Credentials in source, fixtures, logs or error messages, or redaction that lets part of one through.
	- Missing authentication or authorization, caller-controlled paths or commands used without validation, or a GitHub Actions job with write access that runs pull request code.
	- Code or tests that read or change the user's real data or credentials (the home directory, the keychain, `gh`, `~/.claude*`, `~/.codex`, `~/.ssh`) instead of a scratch folder and fakes, or tests that send paid model requests.
	- User-visible text that names T3 Code. Identifiers kept for compatibility, such as `.t3code/`, `t3-merge-base`, `mcp.t3-code.*` and `_meta.t3*`, are not findings.
- Everything else is P2 or lower: failures that need rare timing, unusual Git or shell configuration or another narrow edge case, style, naming, refactoring, crate layering, file length, missing tests, docs, performance without a hang, and logging. CI already checks formatting, clippy, layers and tests.
- Judge from this repository only. `upstream/` is not checked out, so do not report differences from upstream. Skip code marked `matches upstream on purpose` unless it is a security or data-loss bug.
- Name the trigger and the failure in one or two sentences at the affected line.
