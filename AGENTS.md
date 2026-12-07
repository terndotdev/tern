# AGENTS.md

Read [CLAUDE.md](CLAUDE.md) for repository conventions and [SECURITY.md](SECURITY.md) when handling credentials or changing a trust boundary.

## Code Review Rules

- Report actionable issues introduced by the change. Point to the affected code and explain the behavior or maintenance cost it creates. Leave formatting to CI and skip style preferences, unrelated cleanup, and speculative abstractions.
- Follow the dependency direction in [docs/crates.md](docs/crates.md) and put behavior in the crate that owns it. Reuse existing code when it fits. Flag cross-layer coupling, hidden side effects, or duplicated business rules when they can cause concrete failures or inconsistent behavior. Keep small, cohesive code together. A long file or function alone does not justify splitting it.
- Flag exposed credentials, missing authorization checks, and untrusted input that crosses a security boundary without validation. Use [SECURITY.md](SECURITY.md) for examples of what to protect.

## Linux desktop development

Build both binaries with `cargo build --locked -p tern -p tern-server`. To test provider turns, use the installer in the [README](README.md) or set `TERN_UPSTREAM_DIR` to the installed upstream checkout. Use a scratch HOME and XDG config, data and state directories, set `TERN_KEYCHAIN=off`, and clear inherited `TERN_SERVER` and `TERN_TOKEN`. Leave the compositor environment available. The local server opens its own database under the XDG data directory.

Record the display backend and first failing step. Check the window, Korean composition, reconnection after restarting the client and its server, and Ctrl+C in the integrated terminal. For remote pairing, use a separate scratch server.
