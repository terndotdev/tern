# AGENTS.md

Read [CLAUDE.md](CLAUDE.md) for repository conventions, [CONTRIBUTING.md](CONTRIBUTING.md) for how pull requests are made and [SECURITY.md](SECURITY.md) when handling credentials or changing a trust boundary.

## Code Review Rules

- Report actionable issues introduced by the change. Point to the affected code and explain the behavior or maintenance cost it creates. Leave formatting to CI and skip style preferences, unrelated cleanup, and speculative abstractions.
- Follow the dependency direction in [docs/crates.md](docs/crates.md) and put behavior in the crate that owns it. Reuse existing code when it fits. Flag cross-layer coupling, hidden side effects, or duplicated business rules when they can cause concrete failures or inconsistent behavior. Keep small, cohesive code together. A long file or function alone does not justify splitting it.
- Flag exposed credentials, missing authorization checks, and untrusted input that crosses a security boundary without validation. Use [SECURITY.md](SECURITY.md) for examples of what to protect.
