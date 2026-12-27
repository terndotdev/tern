# Security Policy

## Credentials and sensitive data

- Keep real API keys, access tokens, passwords, session cookies, and private keys out of source code, configuration examples, and test fixtures. Use clearly fake values in examples and fixtures. Load real credentials through the existing credential store or deployment secret mechanism.
- Keep credentials out of logs, error messages, diagnostics, and test artifacts. If a real secret was committed or exposed, revoke or rotate it and notify the maintainers privately.
- A crash report is made to be posted in public. It never holds a credential, a token, anything from a conversation or a home folder's path. What it may hold is in [docs/crash-reports.md](docs/crash-reports.md#what-a-report-holds).
- Use isolated data directories and fake credentials in tests. Use `TERN_KEYCHAIN=off` where the test would otherwise reach the login Keychain.

## Trust boundaries

- Preserve authentication and authorization when changing server routes or provider integrations. Validate caller-controlled paths and other inputs at the boundary where the code uses them to access files, run commands, or contact services.
- Clients on other computers come in on a listener of their own, which has only the routes they need and leaves out administering the server. Add a route or a scope there only when a remote client needs it. The rules are in [docs/server.md](docs/server.md#the-remote-listener).
- Text that anyone can write, such as an issue on a public repository, starts no workflow and reaches no agent until someone who can write to the repository stands behind it. How that is checked is in [docs/server-orchestration.md](docs/server-orchestration.md#workflow-triggers-on-github-in-own-mode).
- By default, the server publishes a workflow's pull request only once a person confirmed it, and then exactly what they were shown, and no schedule, GitHub trigger or agent starts a workflow in which anything can publish. The user can loosen each of these in the settings. Only a connection with both `settings:write` and `access:write` changes that: no tool of an agent does, and neither does an edit of the settings file. It never reaches the approval of a definition: whatever is set, a draft starts nothing and only a person approves or removes one. How that is kept is in [docs/workflow-definitions.md](docs/workflow-definitions.md#what-runs-without-a-person).
- Grant jobs and services only the permissions they need. A GitHub Actions job with write access must not run code supplied by a pull request.

## Reporting

Contact the maintainers privately with the affected version, impact, and steps to reproduce. Redact credentials and keep undisclosed vulnerabilities out of public issues and pull requests.
