# The bridge in tern's code (server step 18)

This page plans step 18 of [the server plan](server.md): moving what the provider bridge (`bridge/`) does into tern's own code. The end state is the one [`server.md`](server.md#direction) names. Node keeps one thin Claude adapter that tern writes on `@anthropic-ai/claude-agent-sdk`, and everything else runs in Rust, in the server crates ([`crates.md`](crates.md#the-servers-crates)). How the bridge runs and ships today is in [Provider bridge](server-orchestration.md#provider-bridge). This page holds only what tern decides: what moves where, in what order, how each step is checked, and what the user decided.

Sizes are lines (`wc -l`) of TypeScript without tests, testkits or generated files, measured in `upstream/` at `UPSTREAM_REF` (`9677111`) and in `bridge/src` at `92ffb24b`. Upstream paths are under `upstream/apps/server/src` unless they name a package.

## Bridge inventory at the start of the migration

- **Source.** `bridge/src` is 10,620 lines in 15 files: `main.ts` 828 (sessions and the dispatcher), `sourceControl.ts` 821, `mcp.ts` 553, `providers.ts` 465, `workspace.ts` 455, `checkpoints.ts` 411, `threads.ts` 399, `host.ts` 358 (the services the drivers run on), `textGeneration.ts` 214, `devices.ts` 203, `protocol.ts` 194, `handoffs.ts` 179, `terminals.ts` 142, `loopback.ts` 49, `bin.ts` 39. It is glue: each file builds one of upstream's service graphs and serves it over JSON-RPC (protocol 14).
- **What it runs.** Upstream's code: 97 files of `upstream/apps/server` and 28 modules of upstream's packages imported directly, and their imports behind them. All 11 built-in provider drivers load (`provider/builtInDrivers.ts`): Codex, Claude, Cursor, Grok, Fx, OpenCode, Antigravity, Kiro, Pi, Muse and the ACP registry.
- **What it costs.** The packed bundle in `tern.app/Contents/Resources/bridge` is 94 MB. That is a 16 MB main chunk plus 74 MB of `node_modules`: `@cursor` 32 MB, `node-pty` 26 MB, `zod` 8.1 MB and `@ff-labs` 5.7 MB. It starts in 0.82 to 1.16 s and holds 349 to 364 MB resident after a Replay turn ([cost](server-orchestration.md#where-it-lives-and-how-it-ships)). It needs Node `^22.16 || ^23.11 || >=24.10`, upstream's `engines`.

## Inventory

Each row is one group of the tern-server and bridge protocol (`bridge/src/protocol.ts`, `crates/server-bridge`). "Asks" are the requests the bridge sends back to Rust for that group. The Rust caller is the crate that sends the requests today.

| Group | Requests and events | Asks | Bridge file | Upstream behind it | Rust caller |
| --- | --- | --- | --- | --- | --- |
| Lifecycle | `initialize`, `shutdown`, `settings.changed`, `rpc.clientGone` | `secrets.*`, `credentials.*`, `environment.id` | `host.ts` 358, `main.ts` | `config.ts`, `serverSettings.ts`, `auth/ServerSecretStore.ts`, `secrets/` 565 | `tern-server-bridge`, `tern-server` |
| Provider sessions | `session.open`, `.close`, `.contextWindow`, `.mcpSignIn`; `thread.ensure`, `.resume`, `.injectHistory`, `.compact`, `.readSnapshot`, `.rollback`, `.fork`, `.applyModelSelection`, `.applyTitle`, `.unload`, `.nativeTurnKept`; `turn.start`, `.resume`, `.steer`, `.interrupt`; `runtimeRequest.respond`; `task.stop`, `tasks.await`, `subagent.stop`, `feedback.upload`; `provider.capabilities`, `.planSelectionTransition`, `.tryHandlePromptCommand`; `continuation.dispatchIfCurrent`, `.clear`, `.endedWithoutStart`, `.release`. Events: `session.event`, `session.ended`, `continuation.offer` | `continuation.run`, `thread.hasPendingWake` | `main.ts` 828 | Every adapter: Claude `ClaudeAdapterV2.ts` 16,349; Codex `CodexAdapterV2.ts` 9,906 and `packages/effect-codex-app-server` 3,359 (plus 57,499 generated); ACP `packages/provider-acp` 19,306 and `packages/effect-acp` 24,747; `provider-acp-registry` 7,636; Grok 4,128; Kiro 1,534; Fx 1,834; Antigravity (adapter 378, ACP support); Cursor 11,334; OpenCode 17,380; Pi 8,215; Muse 4,703; the shared `packages/provider-core` 9,944 (`ProviderAdapter.ts` 918, `IdAllocator.ts` 480) | `tern-server-threads` (`turns/`) |
| Provider registry | `provider.list`, `providers.current`; `rpc.call` and `rpc.subscribe` for `server.refreshProviders`, `server.reportClientActivity`, `provider.auth.*` (6), `provider.install.*` (4), `provider.consumeResetCredit`. Events: `providers.changed`, `rpc.item`, `rpc.end` | `providerSessions.threads`, `.ofThread`, `.release`; `threads.worktreeProjectRoot` | `providers.ts` 465 | `ProviderRegistry.ts` 1,559, `ProviderInstanceRegistry.ts` 813, `ProviderAuthService.ts` 335, `providerInstallation.ts` 255, `CodexInstallation.ts` 1,062, `AntigravityInstallation.ts` 1,525, `ModelManifest.ts` 312, `usage/` 4,237, `background/` 661, `provider/Drivers/` 6,096 | `tern-server` (`own/providers.rs`) |
| Text generation | `textGeneration.prepare` (protocol 19; the run is Rust's since 18e) | `textGeneration.run` | `textGeneration.ts` 156, `textGenerationLaunch.ts` 285 | `textGeneration/` 2,505 (Claude 499 runs `claude -p`; Codex 439 runs its CLI) and each other provider's own text generation | `tern-server-threads` (`threads/titles.rs`) |
| Context handoffs | `handoffs.prepare`, `.prepareLegacyImport`, `.deliver` | | `handoffs.ts` 179 | `ContextHandoffService.ts` 647, `ContextHandoffDelivery.ts` 166, `provider-core` `handoffBudget.ts` 292 | `tern-server-threads` (`turns/`) |
| Checkpoints | `checkpoints.captureBaseline`, `.capture`, `.threadWorkspace`, `.repositoryScopes`, `.discardRepositorySnapshots`, `.restore`, `.deleteStaleRefs`, `.turnDiff` | | `checkpoints.ts` 411 | `CheckpointService.ts` 1,228, `checkpointing/` 838, `workspace/WorkspaceFolders.ts` 630, `workspace/TaskFolderStore.ts` 141, `vcs/checkpointCaptureIndex.ts` 453 | `tern-server-threads` (`turns/checkpoint.rs`) |
| Workspace preparation | `workspace.checkWorktreeBase`, `.createWorktree`, `.currentBranch`, `.renameBranch`, `.removeWorktree`, `.runScript` | | `workspace.ts` 455 | `git/GitWorkflowService.ts` 562, `project/ProjectSetupScriptRunner.ts` 681, parts of `ThreadLaunchService.ts` 1,863 and of `vcs/GitVcsDriver.ts` 2,884 with `GitVcsDriverCore.ts` 7,953 | `tern-server-threads` (`threads/workspace.rs`) |
| Terminals | `terminal.*` and `subscribeTerminalMetadata` through `rpc.call` and `rpc.subscribe`; `terminals.closeThread`, `.closeOnSettle`, `.hasActiveSubprocess` | `threads.worktree` | `terminals.ts` 142 | `terminal/` 4,952 (`Manager.ts` 4,304, `NodePtyAdapter.ts` 383 on `node-pty`), `preview/PortScanner.ts` 1,343, `resourceTelemetry/NativeTelemetryClient.ts` 1,219 | `tern-server` (`own/providers.rs`), `tern-server-threads` |
| Source control | Git actions and links moved in 18h; the agent tools moved in 18j | `projects.shells`, `projects.byWorkspaceRoot`, `threads.project` | `sourceControl.ts` | `git/GitManager.ts` 4,451, `pullRequest/PullRequestService.ts` 4,356, `sourceControl/` 1,644, `project/RepositoryIdentityResolver.ts` 448, `packages/source-control-core` 3,956, `-github` 19,546, `-gitlab` 9,451, six other forges 23,379 | `tern-server-vcs` |
| Devices | Moved in 18i, including the device RPCs, state stream, hub proxy and thread cleanup | | | `device/` | `tern-server-devices` |
| Agent tools | Moved in 18j, including Streamable HTTP, credentials and the served toolkits. A Node provider gets its resolved MCP configuration in `session.open`. | | `providerMcp.ts` (adapter configuration) | `mcp/McpHttpServer.ts` and the served toolkits | `tern-server-mcp`, `tern-server-agent-tools`, `tern-server` (`/mcp` route) |
| Documents | `document.ensureText` | | `main.ts` | `provider/DocumentText.ts` 126, `provider/documentTextWorker.ts` 2,200 (`yauzl` and `saxes`) | `tern-server-assets` |

What needs the Claude agent SDK, measured by imports of `@anthropic-ai/claude-agent-sdk` that are not type-only:

- `ClaudeAdapterV2.ts` (16,349) calls `query()` and the query's controls (`interrupt`, `setModel`, `applyFlagSettings`, `stopTask`, `backgroundTasks`, `mcpAuthenticate`, `readMcpResource`). It passes JavaScript callbacks: `canUseTool`, `onElicitation`, and the `SubagentStart` and `Stop` hooks.
- `ClaudeProvider.ts` (966) probes the CLI through a `query()` for its account, models and commands.
- `ClaudeCodeModelRoutes.ts` (116) calls `resolveSettings`.
- `claudeHistoryWorker.ts` (36) calls `getSessionMessages` and `forkSession`.

Everything else Claude-related needs no SDK. `ClaudeModelCatalog.ts`, `ClaudeTurnTokenUsage.ts` and `claudeUsageLimits.ts` import types only. Claude's text generation runs `claude -p`, and the driver's home, executable, skills, maintenance and usage reader read files and run the CLI. With the adapter, Claude's code is about 21,900 lines.

## Where each group goes

The rules of [the server's crates](crates.md#layers-inside-the-server) hold:

- Tiers point down.
- `tern-server` is the only composition root.
- A feature crate may use features below it, but an edge pointing up the table is a design question first.

The plan adds one core crate and eight feature crates:

| Crate | Tier | Uses | Takes |
| --- | --- | --- | --- |
| `tern-server-provider` | Core | wire, bridge | The adapter seam: the `ProviderAdapter` and session runtime traits with the normalized event, error and runtime request types that `turns/ingest.rs` already decodes; the id allocator (`turns/ids.rs` moved here); the registry; the bridge-backed adapter. Every adapter, Rust or Node, sits behind it. |
| `tern-server-terminals` | Feature | wire, store | The terminal manager and its history, the pty (`portable-pty`), port discovery (`sysinfo` and `lsof -F pcn`, as `PortScanner` reads it), setup scripts (`workspace.runScript`). |
| `tern-server-text-generation` | Feature | wire, store, assets (18e took these; provider joins when other providers' adapters move) | Titles, branch names, commit messages and pull request text, with Claude (`claude -p`) and Codex (its CLI) in Rust and other providers through their adapter. |
| `tern-server-devices` | Feature | wire, store | `DeviceService` with its hosts and the hub proxy, which `own/devices.rs` serves in-process. |
| `tern-server-acp` | Feature | provider, wire | ACP agents on tern's own ACP client (the `agent-client-protocol` crate's typed client hides the raw messages upstream's runtime reads): the generic driver, the registry agents, Grok, Kiro, Fx and Antigravity, and the agents' MCP stdio bridge. |
| `tern-server-codex` | Feature | provider, bridge (the codec), wire | `codex app-server` over stdio JSON-RPC, the Codex driver, its usage reader, installation and managed token broker. |
| `tern-server-claude` | Feature | provider, bridge, wire | What Claude needs besides the SDK: the mapping of SDK messages to normalized events (from `ClaudeAdapterV2.ts`), the model catalog, token usage, usage limits, home, executable, skills and maintenance. It drives the Node adapter. |
| `tern-server-agent-tools` | Feature | threads, projects, vcs, devices, mcp | The agent tools' handlers and their tool list (see the decision below). |
| `tern-server-providers` | Feature | provider, acp, codex, claude, store, wire | The registry with each driver's status, models and usage limits on its refresh schedule, sign-in, installation, the background policy with client activity leases, and the model manifest. It replaces `own/providers.rs`. |

Existing crates take the rest:

- **`tern-server-vcs`**: checkpoints, workspace preparation, and the source control providers and Git actions. It gains `terminals` and `text-generation` below it.
- **`tern-server-threads`**: handoffs. It gains `terminals`, `text-generation` and `devices`.
- **`tern-server-assets`**: document text, on `zip` and `quick-xml`.
- **`tern-server-mcp`**: the MCP Streamable HTTP server for `/mcp`, on the `hyper` it already uses.

**Decision: the agent tools' handlers go in a new crate above threads.** The thread, orchestrator and project toolkits launch, send to, wait on and settle threads. `tern-server-mcp` sits below `tern-server-threads`, since threads open MCP sessions, so handlers there would point up. `tern-server-agent-tools` holds the handlers and the tool list, and `tern-server` hands it to the `/mcp` route. `tern-server-mcp` keeps the sessions, the credentials and the transport.

**Decision: the Claude adapter's mapping goes to Rust, and Node only pipes the SDK.** The Node program owns `query()`, the streaming input queue, the query's controls, the SDK's session file functions and `resolveSettings`. It forwards each `SDKMessage` as it arrives and turns each callback into a request to Rust. Rust does what `ClaudeAdapterV2.ts` does with them. The SDK's message types are its public, typed API (`agentSdkTypes.d.ts`), unlike the CLI's internal stream format. A tern-written TypeScript copy of the 16,349-line mapping would leave most of the port in Node.

**Where the Node adapter's protocol ends.** It keeps this framing (newline-delimited JSON-RPC 2.0 with `$/cancelRequest`), with a protocol version of its own (`CLAUDE_PROTOCOL_VERSION` in `bridge/src/claude/protocol.ts`, `PROTOCOL_VERSION` in `tern-server-claude::pipe`), and has these methods only:

- **Rust to Node requests:**
	- `initialize {protocolVersion}`, answered with `{protocolVersion, sdkVersion}`; `shutdown`
	- `claude.probe {options, usage?, settings?}`, a query whose prompt never comes, answered with what the CLI reports at start (the account, models and commands) and, when asked, its usage limits and settings
	- `claude.settings {cwd, settingSources}`, the `resolveSettings` result
	- `query.start {queryId, options, callbacks, hooks}`, with every option built in Rust: cwd, model, permission mode, resume or fork, setting sources, environment, executable path, which callbacks to install (`canUseTool`, `onElicitation`, `onUserDialog`) and the hooks' matchers by event
	- `query.input {queryId, message}`, one `SDKUserMessage`
	- `query.control {queryId, operation, input}`, for the query's methods (`initializationResult`, `interrupt`, `setModel`, `setPermissionMode`, `applyFlagSettings`, `stopTask`, `backgroundTasks`, `mcpServerStatus`, `readMcpResource`, `reconnectMcpServer`, `setMcpServers`, `usage`, `getSettings`) and `request`, a control request the SDK has no method for (`mcp_call`, `list_permission_rules`, `rename_session`, `mcp_authenticate`, `mcp_oauth_callback_url`). MCP servers are registered with `setMcpServers` after the CLI started, as upstream does, so their credentials reach it on stdin.
	- `query.close {queryId, kill?}`; `kill` stops the CLI's process group first and waits for it to exit, for a query that failed to start
	- `sessions.messages {sessionId, dir?, configDir?}`, `sessions.fork {sessionId, dir?, upToMessageId?, configDir?}` (answered with the fork's head) and `sessions.subagentMessages {sessionId, agentId, dir?, limit?, configDir?}`. A session in another Claude home is read in a child process with that `CLAUDE_CONFIG_DIR` (`bin.ts claude-history`), as upstream's history worker does.
- **Node to Rust notifications:** `query.message {queryId, message}` (an `SDKMessage` as the SDK gives it), `query.ended {queryId, error?, stderr?}` (the error's message, `errorClass` and `telemetryMessage`, and the end of the CLI's stderr when it ended before its first message)
- **Node to Rust requests:** `query.spawned {queryId, pid}`, which the CLI waits on before it runs (upstream's launch gate, so the process is recorded first); `query.canUseTool {queryId, toolName, input, options}`, `query.elicitation {queryId, request, requestId}`, `query.userDialog {queryId, request, requestId}`, `query.hook {queryId, event, matcher, input, toolUseId}`, each answered with what the SDK callback returns

The CLI runs in a process group of its own behind upstream's watch script, so closing the query or the Node program ending stops its MCP servers and jobs too.

Nothing else stays in Node. No settings feed, secrets, registry, or upstream code.

**Cursor and Muse have only Node SDKs.** `@cursor/sdk` and `@muse-code/sdk` are vendor packages with no documented wire protocol, so Rust cannot drive them without reverse-engineering. Pi (stdio RPC) and OpenCode (HTTP and SSE to `opencode serve`, through a generated client) can be driven from Rust. The user decided to drop all four (below).

## Order

Each step:

- moves one group;
- removes its methods from `bridge/src` and `crates/server-bridge` and bumps `PROTOCOL_VERSION` in both;
- leaves tern working, since everything not yet moved still runs in the bridge as before.

A step is as many PRs as the size limit in [git.md](git.md#size) needs (about 2,000 changed lines, never over 3,000), stacked, each on the last. 18a to 18d were one PR each, and 18d came to about 11,000 lines. From 18e on:

- The Rust side lands dormant. An adapter is registered only behind an opt-in (`TERN_RUST_ADAPTERS`, read when the `Registry` is built), and a group's Rust handlers are used only once their switch PR merges. The harnesses set the opt-in, so each PR is compared against upstream as the port grows.
- The step's last PR is the switch. It makes Rust the default, removes the bridge's code for the group, and bumps `PROTOCOL_VERSION`. Only that PR changes the protocol.

The planned slices, from the line counts above (a Rust port has come to about twice the upstream lines it replaces, tests included):

| Step | Expected size | PRs | Slices |
| --- | --- | --- | --- |
| 18e | about 4,200 | 2 (done) | The crate with upstream's prompts, title context and sanitizing; the Claude and Codex runners, the bridge's launch, `own_titles` and the switch |
| 18f | 3,000 to 4,000 | 2 | Worktree checks, creation and removal; the current branch and renaming, with the switch |
| 18g | 8,000 to 12,000 | 5 | The GitHub HTTPS client and token; remote status, context and repository identity; checks and resolving a pull request; the pull request reads in two parts, the second with the switch |
| 18h | 8,000 to 10,000 | 4 to 5 | Commit; push; opening a pull request with generated text; preparing a pull request thread; linking, unlinking and the thread asks, with the switch |
| 18i | about 12,000 | 6 | The service, its state stream and `devices.closeThread`; the hub proxy; iOS (`xcrun simctl`); Android (`adb`, `emulator`); SSH; Simlock, EAS and `agent-device`, with the switch |
| 18j | about 10,000 | 5 to 6 | The `/mcp` server and sessions; one per toolkit (thread, orchestrator, project, pull requests, device); the switch |
| 18k | about 20,000 | 10 to 12 | Connection and handshake; the content and tool call mapping; sessions and turns; runtime requests and elicitations; rollback and fork; the MCP stdio bridge; the registry agents; Grok; Kiro and Fx; Antigravity's driver, then its installation and usage; the switch |
| 18l | 15,000 to 20,000 | 8 to 10 | The codec client and fake `codex`; sessions and threads; turn items in two parts; approvals; steering and interrupts; rollback, fork and compaction; usage limits; status, installation and the token broker; the switch |
| 18n | 15,000 to 20,000 | 8 to 10 | The Node pipe; sessions; messages in two parts; tools and `canUseTool`; elicitations and hooks; subagents, background tasks and plans; resume, fork and rollback; compaction, MCP sign-in and model changes; the switch, with upstream's adapter kept behind a setting |
| 18o | 8,000 to 10,000 | 4 to 5 | Status and the list; models and the manifest; usage limits; sign-in; installation and the background policy, with the switch |
| 18p | mostly deletions | 2 to 3 | The bridge package and bundle; the settings feed and asks; docs and measurements |

1. **18a. The adapter seam.** `tern-server-provider` takes the session runtime traits, the event types and the id allocator. The bridge-backed adapter implements them. `tern-server` composes an instance-to-adapter registry that `tern-server-threads` reaches through the trait. There is no protocol change. Later steps switch one registry row at a time.
	Done (2026-12-06). What it holds:
	- `ProviderAdapter` (capabilities, the selection transition plan, account commands, opening a session) and `SessionRuntime` (each `Operation` of upstream's runtime, the context window, closing). Inputs and answers stay JSON encoded as upstream's schemas, which the server already reads and stores.
	- `ProviderEvent`, typed for Rust adapters to build, and `SessionEvent`, which carries a session's events, its end, a continuation offer and an adapter's exit to `Turns` on one channel. `AdapterError` keeps the bridge's error text, so what tern stores of a failure does not depend on the adapter.
	- `ids`, the whole of `IdAllocator.ts` but the fixtures' ids, and `RuntimeRequests`, the table of open questions and approvals a Rust adapter waits on.
	- `Registry`, one row per driver of `BUILT_IN_DRIVERS` and a fallback for the rest, all the `BridgeAdapter` now. An instance reaches its driver's row.
	The bridge's other groups (checkpoints, workspaces, titles, terminals, devices) and the continuation requests (`continuation.*`) are still asked of the bridge directly; continuations move with the first adapter that offers them (18k).
2. **18b. Documents and handoffs.** `document.ensureText` goes to `tern-server-assets`, a port of `documentTextWorker.ts` with its limits (16 MB, 15 s, two at once, the `.txt` sidecar). `handoffs.*` go to `tern-server-threads` beside `turns/handoff.rs`, with `handoffBudget`. They are small, have no dependencies, and need no provider.
	Done (2026-12-06, protocol 15). What moved:
	- `tern-server-assets::document` extracts all nine office, RTF, EPUB and Jupyter notebook formats on `zip`, `quick-xml` and `encoding_rs`, with the 16 MB input limit, 15 s timeout, two-slot semaphore, failure cache, in-flight deduplication and atomic `.txt` sidecar write. `tern-server-assets` dropped its dependency on `tern-server-bridge`, and `crates/server/tests/own_documents.rs` records and compares all nine formats against upstream's worker.
	- `tern-server-threads::turns::handoff_budget` ports `handoffBudget.ts`, `ContextHandoffService.ts` (`prepareProviderHandoff`, `prepareLegacyImport`, `makeLegacyImportSummary`) and `ContextHandoffDelivery.ts` (`deliverContextHandoffs`, calling `SessionRuntime::context_window` and `Operation::InjectHistory`).
	- `bridge/src/handoffs.ts`, `document.ensureText`, `handoffs.*`, `DocumentText.layer` and `bin.ts`'s `__document-text` branch left the bridge (`PROTOCOL_VERSION` 14 → 15).
3. **18c. Checkpoints** go to `tern-server-vcs`, which already runs `git` for turns. Rust already sends the project and task folder stores the bridge reads (protocol 13), so `WorkspaceFolders` needs no new state.
	Done (2026-12-07, protocol 17). `tern-server-vcs::checkpoints` ports `CheckpointServiceV2` (baselines, captures, tracked repository scopes, nested exclusions, pre-rewind snapshots and restore, stale ref cleanup), `CheckpointDiffQuery` (`orchestration.getTurnDiff` and `getFullThreadDiff`), `WorkspaceFolders` (`forThread`, `submodules`, `discoverFolders`, `parseGitmodulesPaths`), `checkpointCaptureIndex` (scratch index reuse under `<gitCommonDir>/t3-checkpoint-indexes`), and `GitVcsDriver`'s checkpoint Git plumbing with `VcsProcess` retry/index-lock handling. `tern-server-threads` calls `tern-server-vcs` directly (`turns/checkpoint.rs`, `diff.rs`, `start.rs`, `rollback.rs`), and `bridge/src/checkpoints.ts` and all eight `checkpoints.*` methods were removed from the bridge.
4. **18d. Terminals** go to `tern-server-terminals`: every terminal RPC, `subscribeTerminalMetadata`, the three `terminals.*` effects, port discovery and `workspace.runScript`. Setup scripts run in terminals, so they move together. `node-pty` (26 MB) leaves the bundle. The process table comes from `sysinfo`, which the server already uses. Upstream's native resource monitor binary is not shipped today, so its client's fallback is what tern sees and what Rust reproduces.
	Done (2026-12-07, protocol 18). What moved:
	- `tern-server-terminals` ports `TerminalManager` (`pty.rs` on `portable-pty`, `manager.rs`, `viewers.rs`, `buffer.rs`, `history.rs`, `sanitize.rs`, `process.rs`), `HistoryStore` (`store.rs`, `paths.rs`), `PortDiscovery` (`ports.rs` with `lsof`/`/proc`/`sysinfo`/`ps` and HTTP probes), and `ProjectSetupScriptRunner` (`scripts.rs` setup/settle completion tracking).
	- `crates/server/src/own/socket.rs` and `own/mod.rs` serve `terminal.{open,attach,observe,write,resize,clear,close}`, `subscribeTerminalMetadata`, `subscribeDiscoveredLocalServers`, `preview.stopLocalServer`, and `workspace.runScript` directly; `crates/server-threads` calls `tern-server-terminals` directly for `terminals.{closeThread,closeOnSettle,hasActiveSubprocess}` and `run_script`.
	- `bridge/src/terminals.ts`, `workspace.runScript` in `bridge/src/workspace.ts`, and `PortScanner.layer` in `bridge/src/host.ts` left the bridge (`sourceControl.ts`'s `setupScripts` now asks Rust `workspace.runScript`, `PROTOCOL_VERSION` 17 → 18), and `node-pty` is no longer packed into the bridge bundle. `crates/server/tests/own_terminals.rs` checks open, attach, observe, write, resize, clear, resume/restart, close, persisted history, metadata, port discovery/stopping, settlement, and cleanup against upstream.
5. **18e. Text generation** goes to `tern-server-text-generation`: Claude through `claude -p` and Codex through its CLI, as upstream runs them. Other providers' text generation is asked of the bridge until their adapters move, behind the same trait.
	Done (2026-12-08, protocol 19), in two PRs: the prompts first, dormant, then the runners with the switch. What moved:
	- `tern-server-text-generation` ports upstream's prompts (`TextGenerationPrompts.ts`, the title prompts and `threadTitleContext.ts` with its citations), sanitizing (`textGenerationUtils.ts`, the branch name helpers and the Latin folds), the Claude runner (`claude -p` with its arguments, settings, image input, session persistence and text-only fallbacks, 180 s) and the Codex runner (`codex mcp list --json` to turn the instance's MCP servers off, then `codex exec` with the schema and output files, 180 s), all through one bounded process helper. Its `title` module is `ThreadTitleRegenerationService.execute`'s generation: the project's title settings, the two retries of an initial title, and the failure text.
	- Upstream's routing stays in the bridge, beside the drivers and model catalogs it reads: the text generators, the fallback to a provider that can run, the installation gate and the linked context. `bridge/src/textGenerationLaunch.ts` replaces upstream's `ClaudeTextGeneration.ts` and `CodexTextGeneration.ts` for every importer (`dev.mjs` and the packer redirect them) and answers a request Rust runs with the instance's launch: executable, environment, model, effort, Claude's settings, Codex's service tier and launch arguments. Rust asks `textGeneration.prepare {operation, input}` and runs what comes back prepared; the Git actions and the branch rename, which still run in the bridge, prepare the same way and ask Rust `textGeneration.run {operation, input, prepared}`. A managed Codex runtime, review guides and transcription still run upstream's runners in the bridge.
	- `threadTitle.generate` and `textGeneration.generate` left the protocol (`PROTOCOL_VERSION` 18 → 19). `workspace.renameBranch` takes `generationCwd`, the project root for a worktree the launch created, where upstream generates the name.
	- A request Rust runs does not wait on the installation gate, which bridge-run requests still do.
	- `crates/server/tests/own_titles.rs` runs fake `claude` and `codex` executables that record their arguments, stdin, folder and schema, and compares an initial title, a regenerated one, a Codex title, a worktree's branch name and a commit message with upstream's, call by call.
6. **18f. Workspace preparation** goes to `tern-server-vcs`: the worktree checks and creation, the current branch, renaming a branch (which generates its name, so after 18e), and removal.
	Done (2026-12-08, protocol 20), in two PRs: the worktrees first, dormant, then the branch and the switch. What moved:
	- `tern-server-vcs::worktrees` ports `checkWorktreeBase` with its launch errors, the new worktree (`worktreeFallbackBase`, `resolveWorktreeBaseRemote`, `fetchWorktreeBaseCommit`, and `GitVcsDriverCore.createWorktree`: the untracked-folder refusal, the folder per branch under `worktreesDirectory`, the branch with tracking, `t3.json`'s sparse patterns, submodules, the index refresh and the recorded base), `removeLinkedWorktree` with the branch deleted after it, `currentBranch`, and `renameBranch` with `resolveAvailableBranchName`, all through the crate's bounded `VcsProcess` and one config lock per repository. Not ported: the fast checkout cache (`fastWorktreeCheckout`, off by default), cancelling a creation in flight, and git-annex worktrees.
	- `tern-server-threads` calls it directly (`threads/workspace.rs`) and generates the branch name itself with `tern-server-text-generation`, 20 seconds at most. The bridge only chooses the source control writer's model, which needs its provider snapshots: `textGeneration.prepare` resolves it for an input without `modelSelection`.
	- `bridge/src/workspace.ts` and the five `workspace.*` methods left the bridge (`PROTOCOL_VERSION` 19 → 20).
7. **18g. Source control reads** are complete (protocol 21). `tern-server-vcs` reads GitHub over HTTPS for the remote status, repository identity, explicit PR references, and checks. It also reads PR summaries, details, activity, review thread comments, stacks and watch fingerprints. The HTTPS client honors the proxy environment, including the fake GitHub proxy in the differential tests.

   The pull request sync and watches use these Rust reads. The agent tools use them directly since 18j. See [Pull request sync and watches in own mode](server-orchestration.md#pull-request-sync-and-watches-in-own-mode).

8. **18h. Source control writes** are complete (protocol 23). `tern-server-vcs` runs commit, push, GitHub pull request creation with generated text, and pull request checkout in a local folder or worktree. Links and unlinks commit in `tern-server-threads`. Rust reads the thread context and runs setup directly.
   - The bridge's Git action handlers, link decisions, projection and ancestor run requests, and setup-script request were removed. The native agent toolkits call the same services since 18j.
   - `own_git_actions` compares progress, results, checkouts, linked threads, generated text, and the resulting remote refs against the pinned upstream.
9. **18i. Devices** are complete (protocol 24). `tern-server-devices` runs `device.*`, `subscribeDeviceState`, the hub proxy and thread cleanup, with local iOS and Android, SSH, Simlock and EAS hosts. The device toolkit calls the native device service directly since 18j. The macOS verification is recorded in [#368](https://github.com/terndotdev/tern/issues/368#issuecomment-7541431613).
10. **18j. Agent tools** are complete (protocol 25). `tern-server-mcp` serves Streamable HTTP on the existing listener and owns per-thread credentials. `tern-server-agent-tools` runs the thread, orchestrator, project, pull request and device tools directly on the Rust services. The tool descriptions and schemas are recorded from upstream, with tern branding. The loopback MCP server, its provider-session RPCs and its tool handler asks were removed. The [agent tools documentation](server-orchestration.md#agent-tools-in-own-mode) describes the scopes and tests.
11. **18k. ACP agents** go to `tern-server-acp` (17c, folded in). The Rust adapter stays dormant behind `TERN_RUST_ADAPTERS=acp` until the switch, and the harnesses run with it set. The slices:
	- 18k-1: the crate, the agent's process, the JSON-RPC connection on its stdio, and the `initialize` and authentication handshake.
	- 18k-2: how tool calls read (`toolActivity.ts`, the MCP tool names of `t3McpToolPresentation.ts`), shared in `tern-server-provider`.
	- 18k-3: the client policy (`clientPolicy.ts`): which files a tool call changes, and whether a permission request is allowed, asked or denied.
	- 18k-4 and 18k-5: the session update model (`runtimeModel.ts`): tool calls and their output, then session updates, configuration and load replay.
	- 18k-6: the runtime (`AcpSessionRuntime.ts`): sessions, prompts, cancels and configuration.
	- 18k-7 to 18k-9: what the adapter shares with the other Rust adapters, in `tern-server-provider` (patches, tool output, provider failures, instructions, attachments).
	- 18k-10: permission requests, agent terminals and elicitation forms in the session model.
	- Then the generic driver's adapter: tool items; the session; turns; tools, plans and runtime requests with the opt-in, `TERN_RUST_ADAPTERS` (a comma-separated list of driver names, such as `acp` or `acp,codex`), and the Replay harnesses passing under it. After it: rollback and fork; the agents' MCP stdio bridge (`mcp/AcpMcpStdioBridge.ts` 456), as a `tern-server` subcommand in place of the bridge's `acp-mcp-bridge` entry; the flavor hooks Antigravity and Replay use; Antigravity's driver, then its installation and usage.
	- Last, the switch: Rust is the default for Antigravity and the generic path Replay runs on, the bridge's path for them goes, and the protocol moves. The registry agents, Grok, Kiro and Fx are dropped ("Decided" below) and stay on the bridge until 18p.

	It goes before Codex because the dev Replay agent every turn harness runs is an ACP agent (`apps/server/scripts/dev-replay-agent.ts`, seeded as `devReplay`). Once the opt-in is wired, every existing turn differential compares the Rust adapter with upstream's at no cost.

	18k-1 (2026-12-08): `tern-server-acp` with `rpc` (the process with its stderr tail and SIGTERM-then-SIGKILL stop, the connection with upstream's request ids, ordered notifications and answer acknowledgements, and `AcpError` with upstream's messages), `handshake` (the negotiating `initialize` request, refusing v2 agents for now, and the method that signs in after an auth-required error) and `stderr` (the tail and its redaction). Nothing uses it yet.

	18k-2 (2026-12-08): `tern-server-provider` gained `tool_activity` (`toolActivity.ts`: how an ACP tool call's updates merge, what kind of action a call is, its summary and detail) and `t3_mcp_tools` (which names are the server's own MCP tools and their labels), which the Codex and Claude adapters will share.

	18k-3 (2026-12-08): `policy` (`clientPolicy.ts`, with Node's posix path resolution in `policy/paths.rs`) and `model::js` (strings read as JavaScript reads them, on `tern-server-wire`'s `js_trim`).

	18k-4 (2026-12-08): the tool call half of `runtimeModel.ts` in `model`: `tool_call` (a notification's state and how updates merge), `tool_output` (the output tail and card content), `emission` (which updates are sent on and which are coalesced), `mcp_identity` (the MCP server and tool behind a call) and `content`.

	18k-5 (2026-12-08): the rest of `runtimeModel.ts`: `session_update` (`parseSessionUpdateEvent`: tool calls, plans, messages, usage, notices, modes, configuration and compaction), `config` (configuration option lookups and session modes) and `replay` (what counts as load replay, and the load answer made from the `initialize` answer).

	18k-6 (2026-12-08): `runtime` (`AcpSessionRuntime.ts`): the handshake and the first session (new, load or resume, signing in after an auth-required error), startup metadata applied after setup, `session/load` with replay-idle readiness and late answer adoption, `session/update` as runtime events (assistant segments, tool calls merged and thinned), prompts one at a time, cancels, and configuration writes where an update the agent pushes during a write wins. Its tests and the connection's share a scripted agent on in-memory pipes (`testing`).

	18k-7 (2026-12-08): `tern-server-provider` gained `text_diff` (jsdiff's `structuredPatch` and `formatPatch`, checked byte for byte against jsdiff 8.0.3), `tool_output` (compacting a tool's output, its images, HTML renders, MCP app and sent message references) and `js` (JavaScript's string rules the ports share).

	18k-8 (2026-12-08): `failure` (`makeProviderFailure`, the failure and retry turn items, known failure messages, redaction and reset times), `grep_output`, `media_preview` and `mcp_tool_presentation` in `tern-server-provider`.

	18k-9 (2026-12-08): `instructions`, `selection_transition`, `attachment_prompt` and `mcp_sessions` (what an adapter reads of a thread's prepared MCP session) in `tern-server-provider`, and `session_config` (`sessionConfig.ts`) in `tern-server-acp`.

	18k-10 (2026-12-08): `model::permission` and `model::terminal` (the permission and terminal parts of `runtimeModel.ts`) and `elicitation` (`elicitationForm.ts`).

	18k-11 (2026-12-08): the adapter's first modules in `adapter`: `tool_item` (`buildAcpStandardToolTurnItem` with diffs, output and web search), `capabilities` (`AcpProviderCapabilitiesV2`, `negotiatedCapabilities`), `instance` (which `acpRegistry` instances the Rust adapter runs: a local source with a plain command, the rest staying with the bridge) and `mcp` (`acpMcpContext`).

	18k-12 (2026-12-08): the adapter's session in `adapter::session`: its state under one lock, starting the agent (`spawnAcpRuntime`, `startAcpRuntime`, `activateSession`, starting over when a session cannot load), `configureSession`, and the prompt's parts, with what later slices fill in standing in `pending.rs`; and `schema`, `errors` and `host` (what the server lends the adapter).

	18k-13 (2026-12-08): the adapter's turns: `startTurn`, `followPrompt`, `finalizeTurn`, the text streams, the thread operations (`ensureThread`, `resumeThread`, `readThreadSnapshot`, `interruptTurn`, `steerTurn`, close), the session as the server holds it, and `AcpAdapter`, which runs a local `acpRegistry` instance and hands the rest to the bridge.

	18k-14 (2026-12-08): the adapter's runtime requests (permissions, elicitations, agent terminals, answers), tool calls, plans and session updates, and the opt-in: `RustAdapters` in `tern-server-provider` reads `TERN_RUST_ADAPTERS` when `attach_bridge` builds the registry, and `rust_adapters::registry` in `tern-server` routes `acpRegistry` to the Rust adapter when it names `acp`. `scripts/run-harnesses.sh` passes it through; the Replay harnesses pass with and without it (Replay is a local `acpRegistry` instance, so with `acp` its turns run on the Rust adapter). How another driver plugs in is in `docs/server-orchestration.md` ("Adding a driver's Rust adapter").

	18k-15 (2026-12-08): a new agent for the session (`startReplacementAcpRuntime`: the running agent keeps its callbacks until the new one has started, the new one's session updates wait until it is committed, and a new agent that fails or ends first leaves the running one), and with it `rollbackThread` (a new session, retried once), `ensureThread`'s `forceNewNativeThread` and `forkThread` (`session/fork` from the session head).

	18k-16 (2026-12-08): the agents' MCP stdio bridge (`AcpMcpStdioBridge.ts`) as `tern-server acp-mcp-bridge` and `tern-server acp-mcp-call`, in `tern-server-acp`'s `mcp_bridge`: lines relayed to the thread's HTTP endpoint and its JSON or event-stream answers relayed back, with the handshake first, and one tool call from a terminal in a session of its own. The Rust adapter's stdio MCP entry runs `tern-server`; the bridge's ACP path keeps its own entry until the switch.

	18k-17 (2026-12-08): the flavor hooks in `adapter::flavor` (`AcpAdapterV2Flavor`, only the hooks Antigravity or the generic path uses; the generic flavor adds none) and the subagents a flavor reports (`extractSubagentUpdate`) in `adapter::session::subagents`: a subagent item and a child thread of its own, its session's replies and tool calls shown there, its transcript read while it runs and once more when it ends, idle at a completed turn when the flavor says so, and those still working carried over to the next turn on the session (`carryoverSubagents`). `tern-server-provider` gained `subagent_projection` (the child thread and its messages). Background work, wakes and continuations come in 18k-18.

	18k-18 (2026-12-08): a turn its prompt left with work running (`deferFinalizeForBackgroundWork`), in `adapter::session::deferred`: tools that outlive the prompt, subagents at work (`subagentsOutlivingPrompt`) and a reply the agent still writes (`replyEndsWithUsageUpdate`, `hasPendingReply`) hold it open, and it completes after a quiet spell (`scheduleDeferredFinalize`), when a command hold runs out (`postSettleCommandHold`), or fails when the agent ends. `awaitBackgroundTasks` lets a turn complete without its tools, which then go on showing in it. A failed prompt the agent answered leaves its subagents going on (`childTurnsContinue`). Wakes and continuations come next.

	18k-19 (2026-12-08): what the agent says after its turn ended (`enablePostSettleContinuation`), in `adapter::session::wakes`: root output between turns is buffered, one worth a run offers the server a continuation (`offerContinuationRun`), and the run sends no prompt but replays the buffer and settles as a prompt that left work running. A request the agent sends between turns waits for that run and holds a settled turn (`wakeOnDetachedRequest`). A Rust adapter's offer carries its callbacks (`SessionEvent::GuardedContinuationOffer`), which `tern-server-threads` calls directly instead of asking the bridge.

	18k-20 (2026-12-08): a prompt the agent goes silent on (`promptInactivityTimeout`), in `adapter::session::watchdog`: once nothing has progressed for the timeout, with no request, tool or subagent open, the prompt is stopped, the agent restarted and the turn failed with tern's message, unless the flavor's outcome check (`watchPromptOutcome`) finds it had finished. The same check fails a turn whose clean stop hid a failure, with its thread disposition. Stop on a turn whose prompt ended sends no cancel when the flavor keeps the agent's commands (`preserveRuntimeOnSettledInterrupt`).

	18k-21 (2026-12-08): the flavor hooks around the prompt and the session, in `adapter::flavor`: T3's MCP server over HTTP with deferred tools (`mcpOverHttp`, `deferMcpTools`), pull request linking a session already carries, images and the flavor's own attachment blocks, the prompts' per-turn usage (`adapter::usage`) and the model the agent ran, the runtime events it watches and its capabilities; then the model, the policy's mode and modes bounded by the runtime mode, approval choices, permission requests that are questions, its own elicitation forms and the files the agent reads. `checksVersionAtHandshake` and `requiresSignIn` are left for the driver: nothing in the Rust server reads them yet. With them, steering with a prompt (`steersWithPrompt`, in `adapter::session::steer`): a message sent mid-turn goes to the agent as a prompt that carries the turn on in place of the one before, and a failure a clean stop hid that the session can carry on from is resent once (`resumeWith`), with the provider retry shown (`reportProviderRetry`). The driver's own runtime comes next.

	18k-22 (2026-12-08): Antigravity's protocol, in `tern-server-acp`'s `antigravity` (`AntigravityEditLocation.ts` and the tool call half of `AntigravityProtocol.ts`): the edit preview read from the file before the edit, the tool payloads sanitized to the ACP schema with their text bounded, tool calls and session updates normalized, and swarm tools named. Nothing uses it until the flavor.

	18k-23 (2026-12-08): the rest of `AntigravityProtocol.ts`, `AntigravityAcpSupport.ts` and `AntigravityClientFiles.ts` in `antigravity`: approval options, questions and their answers, the `ask_question` form, the read repair and the update-steps plans, subagent and swarm calls; then the version gates, `sessionMeta`, the permission and session modes, the model and thinking choice, the prompt with its attachments, and the files the agent reads, kept to the session folder and the attachments folder. The runtime options the driver sets are values for now; the flavor wires them.

	18k-24 (2026-12-08): what agy keeps on disk, in `antigravity::native` (`AntigravityProfilePaths.ts` and the first half of `AntigravityChildWork.ts`): paths under the profile with every part checked for links, the protobuf fields of its `steps` table, and its subagents' launches and transcripts. Every reader takes the app data folder, `antigravity-acp` for the profile tern manages and `antigravity-cli` for an agy the user signed in to, where the bridge's local mode reads `antigravity-acp` and so finds nothing.

	18k-25 (2026-12-08): the rest of `AntigravityChildWork.ts`: a subagent's transcript as timeline items, the children still working when a prompt ends, a reply the agent has yet to send, and the model it ran.

	18k-26 (2026-12-08): what a prompt really ended as (`AntigravityTurnOutcome.ts`, with what the bridge's local mode adds in `antigravityTurnOutcome.ts`: a check before the conversations folder exists and its quota messages), and the sweep of the runtime temp folders an agy left (`AntigravitySessionFiles.ts`). The flavor wires these readers next.

	18k-27 (2026-12-08): the Antigravity flavor, dormant behind `TERN_RUST_ADAPTERS=antigravity`: the runtime takes the options a driver sets (`sessionMeta`, a stdout line filter, a stderr handler that fails a start the agent needs a sign-in for, the session update transform, `setMode` and the step before a prompt), the adapter picks a flavor per instance, and `Antigravity` wires the ported hooks with its read repair, plans and served reads under one lock. An instance in tern's existing mode runs the user's own `agy acp` with its environment and reads `antigravity-cli`; a managed instance stays on the bridge until the switch adds `antigravity.prepareSpawn`.

	18k-28 (2026-12-08): the switch, protocol 22. The Rust ACP adapter takes the `acpRegistry` and `antigravity` rows with no opt-in, and `TERN_RUST_ADAPTERS` names no adapter until 18l. Managed Antigravity instances run on it too: the bridge prepares their spawn under the sign-in gate and the installation lease (`antigravity.prepareSpawn`, released with `antigravity.release`), checks the version the agent reports (`antigravity.checkVersion`), gives the catalog's default model (`antigravity.defaultModel`) and hears the sessions start, report their options and commands, and need a sign-in; its sign-in stops the agents it lent with `antigravity.stopProcess`. The bridge reaches these steps by standing in for the driver's adapter and runtime, so upstream's driver runs unchanged. Its Antigravity session path goes, with the local mode's adapter and prompt outcome check. The registry agents and the agents upstream gives a flavor (Grok, Kiro, Fx among them) stay on the bridge's `acpRegistry` adapter until 18p, and Antigravity's provider status, sign-in, installation, usage and text generation until 18o.
12. **18l. Codex** goes to `tern-server-codex` (17b, folded in), in these parts, each one or more PRs as the table above splits them:
	- the JSON-RPC client on `tern-server-bridge`'s codec, with a fake `codex`;
	- sessions, threads and turns;
	- runtime requests, steering and interrupts;
	- rollback, fork, compaction and usage limits;
	- the registry row switches.

	Only the app-server methods the adapter calls are typed, by hand with `serde`, not the 56,590-line generated schema. The driver's status, usage reader, installation (1,062), managed token broker and Codex text generation come with it.
	18l-5 adds command output, file changes and tool items to the Codex turn projection. `TERN_RUST_ADAPTERS=codex` selects the Rust session path, with one app-server per active instance. The differential harness exercises the bridge and Rust paths against the same fake app-server.

	18l-6 and 18l-7 route command and file approvals, questions and supported MCP approval forms through the shared runtime request table. They add active steering, interrupts, thread snapshots, native forks, rollback at durable turn boundaries and compaction. The fake Codex controls replay exercises these through own mode.

	18l-8 connects account and rate limit reads on the active Rust app-server and merges its usage notifications into the provider snapshot. Rust also starts managed Codex sessions with a leased executable and the profile-bound renewal command. The provider bridge still owns the verified installer, sign-in, and private token broker. Their replacement and the Rust-only default remain open.

13. **18m. The other providers: none.** The user dropped Cursor, Muse, Pi and OpenCode. They keep running on upstream's adapters until 18p removes them with the rest of upstream, and nothing is ported for them.
14. **18n. The Claude adapter.** A new `bridge/` program that tern writes on the SDK, with the protocol above, and `tern-server-claude` for the mapping, in these parts, each one or more PRs as the table above splits them:
	- the Node pipe with sessions, turns and messages;
	- tools, runtime requests (`canUseTool`, elicitations), the hooks, subagents, background tasks and plans;
	- resume, fork and rollback through the session files, compaction, MCP sign-in and model changes;
	- the registry row switches Claude, with upstream's adapter kept behind a setting until a real run holds.
	18n-1 (2026-12-09): the Node pipe. `bridge/src/claude` runs the SDK with the protocol above (`bin.ts claude-adapter`), and `tern-server-claude::pipe` drives it on `tern-server-bridge`'s process handling (`Options` gained the protocol version and an optional baseline): `NodePipe` routes each query's messages, end and callbacks by id and ends the queries of a program that exited. `pipe::fake` is the scripted SDK the adapter's tests run on. `bridge/test/claudeAdapter.test.ts` and `own_claude::node_pipe` run it against a fake Claude Code (`bridge/test/fixtures/fake-claude.mjs`).
	18n-2 (2026-12-09): `tern-server-provider::model_options` (`packages/shared/src/model.ts`: a selection against a model's option descriptors, with the old Ultracode effort) for every adapter, and in `tern-server-claude` the model catalog as the adapter reads it (`ClaudeModelCatalog.ts`: models by slug or alias, the effort and model id Claude Code is sent, context windows, backend routes), `compileClaudeModelSelection`, the turn and request token usage (`ClaudeTurnTokenUsage.ts`, `claudeProviderTurnTokenUsage`) and the usage limits sessions stream (`claudeRateLimitEventToUpdate`). The catalog itself (manifest, custom models, the CLI's reported models) stays with the registry in the bridge until 18o; the adapter gets it from its host.
	18n-3 (2026-12-09): what a query starts with, in `tern-server-claude::query`: the launch arguments as the Claude CLI reads them (`cliArgs.ts`), the runtime policy as Claude's permission mode and tools and which modes Claude's settings turn off (`claudeRuntimeQueryPolicyForRuntimePolicy`, `resolveClaudeModeAvailability` once its sources are read), the Claude home and its settings files in Claude Code's precedence (`ClaudeHome.ts`, `resolveClaudeEnv`, `resolveAutoCompactWindow`, the subagent cache TTL, `--settings` and `--append-system-prompt-file`), the MCP session's servers, pre-approvals and skill switches (`claudeMcpQueryOverrides`), and `makeClaudeQueryOptions`. `tern-server-files::json` holds the lenient JSON reader the projects and checkpoints code each kept a copy of.
	18n-4 (2026-12-09): the adapter's frame, in `tern-server-claude::adapter`: `ClaudeAdapter` wraps the bridge's adapter and runs every `claudeAgent` instance, with the instance's settings and the environment Claude Code runs with (`mergeClaudeProcessEnvironment`, `makeClaudeEnvironment`), the capabilities, `openSession`, `ensureThread`, `resumeThread` (a transcript with no conversation fails into a fresh session), `readThreadSnapshot` and the context window. `rust_adapters::registry` routes the `claudeAgent` row to it when `TERN_RUST_ADAPTERS` names `claude`, its SDK in a `claude-adapter` process of the bridge's program; until the switch its model catalog is the snapshot's models. Turns come in 18n-5, so with `claude` named a turn fails with a message saying to unset it. Upstream's tagged errors, the entities' schemas and an instance's environment moved from `tern-server-acp` to `tern-server-provider` (`adapter_error`, `schema`, `instance_environment`) for both adapters.
	18n-5 (2026-12-09): turns on the root agent. `query::runner` opens a query as upstream's `layerQueryRunner` does: a resumed session's history read first (where a Stop left it, and whether its last request failed), the thread in `T3CODE_THREAD_ID`, the MCP servers sent once the CLI booted with the boot and registration deadlines and one retry under a fresh session id, and what a query that ended failed with (root refusal, a missing conversation, an exit before the first message, whose output stays in the log). The session starts a turn on its live query, reused while the native session, the policy and the selection match, or opens a new one; streams the reply and the thinking in 50 ms batches; completes them from the assistant snapshot; reports the context the request filled; ends the turn from the result with its usage, its failure (usage limits with their reset, a sign-out, a 403) and the provider thread; fails it when the query exits and interrupts it on Stop (`interruptTurn`, with its 10 second confirmation). Tools, permission requests, steering, subagents, background work, attachments and skills come in the next steps; until then a turn with attachments fails with a message saying to unset `TERN_RUST_ADAPTERS`.
	18n-6 (2026-12-09): tool calls and steering. A call shows as a command, a file change, a web search or a dynamic tool row from its `tool_use` block (`adapter::tool`, `buildToolCallArtifacts`), with the display name and icon the CLI attaches to MCP calls, and settles from the result that answers it: its output, stdout and stderr, the edit as a diff, search results or a fetched page's first 8,000 characters; a call refused while a Stop is under way is interrupted, and calls a turn leaves open end with it. `steerTurn` sends the message as the next prompt and follows it from pending to read; a result that ends the native turn with a steer unread is held until Claude answers the steer, and a Stop says which steers Claude may not have read. Root frames that could answer another turn wait for Claude to echo the prompt, and a result for another turn no longer ends this one. Subagents, plans and task lists, MCP apps, a selection sent with a steer, attachments, and buffering a wake that came before the prompt follow in the next steps.
	18n-7 (2026-12-09): what Claude asks. A tool call that needs a person shows an approval card with the command itself as its prompt, the CLI's reason and why Full access still asks (an ask rule, or Claude Code's own check), and its answer goes back as Claude reads it: allowed once, allowed for the session with the CLI's suggestions kept for the session (a suggestion to switch the mode is dropped under an administrator's ceiling), or declined with the person's words. `AskUserQuestion` shows its questions and returns each answer as one string; `ExitPlanMode` shows the proposed plan and stops the turn; Plan mode with approvals off refuses tools; Claude Code's removal check under Full access refuses without asking. An MCP server's form is answered from a card when it asks only for consent, never with a field's default, and a grant for the session answers the same request again; anything else is cancelled. The resume dialog asks whether to compact a session resumed after a long pause, unless idle compaction is off for the instance. The `SubagentStart` hook gives subagents the device instructions. A request nobody answers closes with its card when Claude withdraws it, its query ends or the session closes. tern's MCP server asks nothing itself yet, so every MCP request is a server's own; goals' `Stop` hook comes with goals.
	18n-8 (2026-12-09): subagents. An `Agent` call shows as the subagent it starts rather than as a call: its row on the turn with the prompt, the title, the model (the one it asked for, its owner's for a nested one, then the one its frames report), its progress and its result, and a child thread holding its prompt, its thinking, its replies, its calls and its report. A foreground subagent ends with its call's result, a background one with its `task_notification`; frames a subagent sends before its task started wait for it, and a query that ends ends the subagents it ran, cancelled when tern stopped it. Background `local_bash` tasks are not subagents. Workflows, forked skills, a subagent resumed on a new query, the effort a transcript reports, stopping a subagent and the wakes of background subagents that finish after their turn follow in the next steps.
	18n-9 (2026-12-09): background work and wakes. A command Claude runs in the background shows on the provider thread as pending work with its command and the call that launched it, and leaves the list when its `task_notification` comes or Claude's roster drops it. When background work finishes after its turn ended, Claude Code starts a turn of its own: its frames are buffered, and once a root frame or a result shows Claude woke up the session offers the server a continuation run, guarded so only one is out, carrying a notice of the work that finished (`backgroundWorkNotification`, now in `tern_server_provider::notification`). The run sends no prompt, replays the buffer and settles with Claude's result; with nothing buffered it completes at once, and one whose wake never opens a turn completes after two minutes. A background subagent that finishes while the thread is idle ends its row and wakes the thread too. Monitors, scheduled wakeups, wakes absorbed into a user's turn and moving foreground work to the background follow in the next steps.
	18n-10 (2026-12-09): the thread's other operations. A model change applies to the running query when Claude can switch to it (`setModel` and the effort, Fast mode and Ultracode as flag settings), from the model picker, a steer or the next turn; a change of thinking, a cleared effort or a pinned alias opens a new query, as does a model change that would carry it into another permission mode, and a failed update leaves the next turn to replace the query. A renamed thread renames Claude's session, and a turn retries a rename that failed or timed out. `/compact` runs as a turn. An MCP server's sign-in starts and finishes on the live query, taking an address pasted without its scheme. A rollback closes the query and pins the session at the target turn's message, or at the one before a compaction, and a rollback to the start opens a new session; a fork copies the session up to the turn into a new one with the head it read. Both refuse while a turn runs, and both let a query that does not exit within 10 seconds go as if it had.
	18n-11 (2026-12-09): the prompt. A turn or a steer sends its text with each attachment's saved path, its images, and the PDFs whose pages can be counted, while the session's attachment budget lasts (28 MB and 100 pages; a file left out stays a path), and the thread records what Claude keeps (`claudeAttachmentBudget`), given back when Claude drops a steer unread. App notes Claude has not seen as they are now go before the prompt, never before a slash command, and the thread records them once the turn completes (`claudeDeliveredAppContext`). A `$skill` the person can run is sent as `/skill` in the last text block, with earlier person-only skills pointing at their file; the skills come from the provider snapshot for the folder until 18o. Every `provider_thread.updated` carries what the session keeps of the native session and the session a start-up retry opened, and provider turns go out in their schema's order. `own_claude::differential` and `differential_rust` run two turns on a fake Claude Code through upstream and through own mode, on the bridge's adapter and on the Rust one, and find no difference.
15. **18o. The provider registry and its services** go to `tern-server-providers`: status, models, usage limits with the refresh on a window's reset and on a sign-in change that `server.md` step 7 asks for, sign-in, installation, the background policy and the model manifest. Claude's status comes from `claude.probe`. This goes after every adapter, because upstream's registry builds the drivers and cannot leave the bridge while any driver runs there.
16. **18p. Upstream leaves the bridge.**
	- `bridge/` becomes the Claude adapter alone, with its own `package.json` pinning the SDK and its peers (`@anthropic-ai/sdk`, `@modelcontextprotocol/sdk`, `zod`), and is packed without upstream.
	- `host.ts`, the settings feed, the secret and credential asks, `dev.mjs` and `TERN_BRIDGE_BASELINE` go.
	- `bridge/scripts/record-own-baseline.ts`, which reads upstream's code, moves to `scripts/` with the other recorders.
	- `scripts/bundle-macos.sh` copies the new bundle with the SDK's license.
	- The Node floor becomes the SDK's `engines` (`>=18.14.0`), and `docs/server.md` changes with it.
	- Size and memory are measured against the numbers above.

Steps that share a crate are 18c, 18f, 18g and 18h (`tern-server-vcs`), which run in that order and can be stacked. 18b's two halves touch different crates and could split if a thread wants. 18d and 18e do not depend on each other and could run in parallel. 18k and 18l touch different crates and depend only on 18a, which is done. [Recorded sessions](#recorded-sessions) come after tern's first release, and no step of 18 waits for them to be built.

## How each step is checked

Every step runs `cargo fmt --all`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo test --workspace --locked` with a scratch `HOME` and `TERN_KEYCHAIN=off`, `./scripts/check-layers.py` when it adds a crate, and the `own_*` differential harnesses that cover its group against a scratch upstream at `UPSTREAM_REF`. The harnesses already compare own mode with a separate upstream server, not with the bridge, so they still work after upstream leaves the bridge. Then a real run: `tern-server` as tern runs it on a scratch folder, and tern against it for the moved feature. No step sends a paid model message; the runs that need a real Claude or Codex turn are the user's to do.

| Step | Harnesses that exist | Harnesses to write | Real run |
| --- | --- | --- | --- |
| 18a | Every `own_*` harness, unchanged | | A Replay turn (`cargo run -p tern-server --example bridge`) |
| 18b | `own_switch`, `own_fresh`, `own_imports` (handoffs) | `own_documents`: generated documents of each of the nine extensions, their text recorded from upstream's worker (`TERN_RECORD=1`), compared in every test run | Attach a `.docx` to a message |
| 18c | `own_checkpoints`, `own_rollback`, `own_forks` | | Rewind a Replay thread in a scratch repository |
| 18d | `own_workspace` (launch setup, automatic settlement), `own_subagents`, `own_git_actions` | `own_terminals` (done): open, attach, observe, write, resize, clear, resume/restart, close, reattach with history, metadata, port discovery/stopping, and settlement/cleanup effects against upstream | Terminal panel: shell, a dev server's port, closing on settle |
| 18e | `own_turns` (`launch_titles`), `own_git_actions` | `own_titles` (done): fake `claude` and `codex` executables (the instance's `binaryPath`) that record their arguments and stdin and print a scripted answer, compared for titles, branch names and commit messages | A new thread's title, by the user (it costs a message) |
| 18f | `own_workspace` | | Launch a worktree thread, rename its branch |
| 18g | `own_source_control` (fake `gh`, `fixtures/fake-github.mjs`), `own_vcs`, `own_pull_request_watch` (`fixtures/fake-github-watch.mjs`) | None | Pull request status of a scratch repository against the fake forge |
| 18h | `own_git_actions` | | Commit and push to a local bare remote |
| 18i | `own_devices` | | Open and close a simulator from the Device panel |
| 18j | `own_agent_tools`, `own_mcp_sessions`, `own_agent_threads` | A recorded `tools/list` from upstream, replayed against own mode in every test run | A tern session's thread tools (`t3_thread_list`) |
| 18k | `own_turns`, `own_steering`, `own_requests`, `own_subagents`, `own_background_work`, `own_recovery`, `own_limit_stop`, `own_restart_note` (all on the ACP Replay agent) | A fake ACP agent playing the scenarios of upstream's `AcpAdapterV2.testkit.ts` for what Replay does not cover (permissions, MCP over stdio, registry agents) | A Replay thread in tern |
| 18l | | `own_codex`: a fake `codex app-server` that plays upstream's replay scripts (`packages/effect-codex-app-server/src/replay.ts` format, the scenarios of `CodexAdapterV2.test.ts`), set as the instance's `binaryPath` in both servers | A Codex thread, by the user |
| 18n | | `own_claude`: a fake Claude Code executable that speaks the stream-json control protocol the SDK uses at the pinned version and plays scripted sessions (from `ClaudeAdapterV2.testkit.ts`), set as `binaryPath` in both servers | A Claude thread, by the user, before the setting's default changes |
| 18o | | `own_providers`: the provider list, refresh, client activity, sign-in and installation with fake CLIs and a fake package registry | Settings, Providers |
| 18p | Every `own_*` harness | | `scripts/bundle-macos.sh`, then tern from the bundle: start time, RSS after a turn, bundle size |

## Recorded sessions

The harnesses compare own mode with upstream only on the scenarios someone wrote down: the Replay agent, the fake CLIs and upstream's testkit scenarios. A port can pass every one of them and still differ on what a real session sends. The user runs tern every day on real Codex, Claude and Antigravity sessions, so those sessions are the input the scripted ones miss. tern records them on this Mac and replays them against a scratch upstream and own mode, the two servers the harnesses already compare.

This comes after tern's first release. No switch of step 18 waits for it to be built: until it lands, the scripted harnesses and the user's own use check the switches, and once it lands, the providers already switched are replayed. It stays useful after 18p, when it checks each new Codex and Claude version against upstream.

### What upstream and the recording are for

Upstream is the oracle; a recording is only input. The replay agent plays a recording's provider frames to both servers, and the frames each server sends are compared with each other, not with the recording. A recording made after a switch, from the Rust adapter, still serves: where own mode sends what upstream does not, upstream leaves the recording and own mode follows it, and that is a failure.

Each recording ends with one verdict:

- **Fail.** Up to and at the point where upstream first leaves the recording, own mode sent a frame upstream did not, or the two servers' tables differ there. Own mode following the recording where upstream leaves it is a failure too.
- **Pass.** Both servers played the whole recording, frame for frame alike, with the same tables.
- **Partly checked.** Upstream left the recording (its version sends a request the recording never answered), and own mode matched it up to there and left it the same way. What came before counts as checked; the rest does not.
- **Incomplete.** The recording is marked `partial` (below).
- **Unsupported.** A scratch server cannot start the instance with a stand-in executable, as a managed Antigravity instance behind its sign-in and installation may not. The report says why.
- **Harness error.** The harness itself failed, apart from either server.

Frames and tables are compared whole. Every difference that is allowed lives in one list of placeholders, each with its reason, and a PR that changes that list says so in its title. The list starts with what the harnesses already replace (times, random ids, the workspace root) and with `own_codex`'s session id: today's bridge opens a Codex session per thread where upstream shares one app-server per instance, a difference that goes when 18l switches.

### What is recorded

Recording is off unless the user turns it on: `TERN_RECORD_SESSIONS=1` in tern's environment (`open -a tern --env TERN_RECORD_SESSIONS=1`) records every project, and a list of project roots instead of `1` records only those.

A recording is one provider process, since a process may serve several threads (upstream's Codex shares one app-server per instance):

- every frame between the server and the process, in both directions, with the time between them and the threads each frame names;
- the commands clients and agent tools sent for those threads (starting one, messages, interrupts, steering, answers to runtime requests, rollback, fork), each placed after the last provider frame before it.

A replay plays the threads that shared processes together.

Frames use upstream's `CodexAppServerReplayTranscript` shape (`expect_outbound`, `emit_inbound` with `afterMs`, `runtime_exit`), which `fixtures/fake-codex.mjs` already plays, with `protocol` naming `codex.app-server`, `claude.stream-json` or `acp`, a format version, and the provider's version and `UPSTREAM_REF` in `metadata`. The workspace root and the provider's home become `$WORKSPACE` and `$CODEX_HOME` (or the provider's own), so a recording replays in any scratch folder.

**How frames are copied.** Where Rust holds the process's pipes (ACP agents, and Codex after 18l), the transport copies each frame in process. Where Node starts the process (Codex until 18l, and the Claude CLI under the SDK for good), `tern-server record -- <executable> <args>...`, a mode of the same binary, stands in as the executable the bridge is given. Both write through the same recording code. The stand-in:

- passes stdin, stdout and stderr on before it copies them, into a bounded queue that a writer drains; when the queue is full, it stops recording that process instead of slowing it;
- forwards the signals it can catch, and when the provider dies of a signal, dies of the same one, so the adapter reads the same exit;
- relies on the provider ending at stdin's end if the stand-in is killed with `SIGKILL`, which it cannot forward (macOS has no parent death signal); each provider is checked to do so;
- leaves a run that is not a session (`--version`, `claude -p`, the SDK's probe) unrecorded.

**Recording changes nothing.** CI runs the harness groups of the recorded providers a second time with recording on, on their scripted stand-ins, and they must give the same frames, tables and exits as without it. Small tests cover what the harnesses never do: `SIGKILL`, stdin's end, a full queue, a failed write.

**When recording fails.** A session never waits on its recording. A failed write (a full disk, a removed folder) is logged once with its path, the recording of that process stops, and the recording is marked `partial`.

**Privacy.** A recording gathers in one place the prompts, code, file contents, tool output and paths of a session. It stays on this Mac: it is never committed (the repository is public), never sent anywhere and never read by CI. The folder is `~/Library/Application Support/tern/recordings` with mode `0700`, and each file `0600`. The recorder replaces the per-thread MCP bearer token, every `Authorization` value and known token shapes with placeholders. Deleting a thread in tern deletes its recordings. The folder has a size cap (2 GB by default); past it, the oldest recordings go first, since a recording is a test asset whatever its age.

### Replay

`own_recorded` is an `#[ignore]` harness that runs only with `TERN_RECORDINGS=<folder>`. For each recording it starts a scratch upstream and own mode as the other harnesses do, sets the provider instance's executable to a replay agent that plays the recording, and sends the recorded commands to both. A command waits until the replay agent has sent the frame recorded before it: a condition, not a sleep. The replay agent maps the request ids each server allocates onto the recorded ones, as `fake-codex.mjs` does.

**Time.** A replay runs fast by default: a frame goes as soon as what it waits on has happened. Most of a session's time is the model writing, so keeping `afterMs` would make a day of recordings a day to replay. A group the report suspects of timing (a timer the server runs, a wake, a reset) is replayed again in real time for the recordings it appears in. Absolute times in the provider's frames (a usage window's reset, a date) move with the replay's start, so a reset that was an hour ahead is still an hour ahead.

**What is on disk.** The provider's changes to files are not replayed at first. That does more than narrow what is checked: a server that reads a file the provider wrote finds it missing, and both servers can take another path than the real session did, agreeing on a failure or differing where the session never would. The report marks recordings in which a server read a file the provider had written. A later PR restores, at each turn's end, the files the turn's checkpoints say it changed; reads in the middle of a turn stay out.

### The report

One cause shows up in many recordings, so the harness does not stop at the first one. It writes `target/own-recorded/report.md`:

- each recording's verdict, and for a failure the first frame or row where the servers part;
- every difference grouped by where it is (a table and column, an event type, or an outbound method and field) and by the server that differs, with a count and its recordings, largest group first; groups seen only in recordings made at an older `UPSTREAM_REF` are listed apart;
- what was checked: for each outbound method and event type, how many recordings reached it, and the ones none did.

A group is where to start looking, not a proven single cause. After a fix, every recording is replayed again to see what is left.

**A fixed difference leaves a scripted case.** The recordings cannot be committed, so the fix adds a case to the harness of its provider (`own_codex`, `own_claude`, the ACP harnesses) that reproduces the difference without the user's content. CI then keeps it from coming back.

### When it runs

On the user's Mac, by the coordinating thread, since only that Mac has the recordings:

- once when the replay lands, for every provider already switched;
- before a switch PR of 18l or 18n that is still open then: at the current `UPSTREAM_REF` and the switch's commit, no failures, a written decision in the PR for each difference tern keeps on purpose, the reason for each recording that could not be checked, and what was checked read against the switch's scope, since a pass on few recordings proves little;
- after each baseline bump and each provider version the user installs.

A PR someone else opens gets the verdicts, group names and counts in a comment, never a recording's content.

### PRs

Each is a slice under the [size limit](git.md#size), stacked:

| PR | Takes | Expected size |
| --- | --- | --- |
| 1 | The recording format; the in-process copy where Rust holds the pipes; the command log; the folder, its modes, the size cap, the placeholders and deleting with a thread | 1,500 to 2,000 |
| 2 | `tern-server record` for the processes Node starts; its tests; the CI run of the harnesses with recording on | 1,500 to 2,000 |
| 3 | The replay agents for the three protocols; `own_recorded` with its verdicts, the time shift and the report | 1,500 to 2,000 |
| 4 | Files at each turn's end from its checkpoints, after the first report | 1,000 to 1,500 |

## Codex and ACP

Both go to Rust, as `server.md` decided, and this plan replaces 17b and 17c in [the PR order](server-orchestration.md#pr-order):

- **ACP (18k) comes first.** The Replay agent makes it the one provider whose port the existing harnesses check end to end. Its crate also takes the ACP-based drivers (Grok, Kiro, Fx, Antigravity, the registry), so they are not ported twice.
- **Codex (18l)** keeps 17b's plan and fake binary. Its stdio framing is the bridge's (`packages/effect-codex-app-server/src/protocol.ts`), so `tern-server-bridge`'s codec serves it, and `tern-server-codex` uses that crate for the codec only.
- **Shared work that 18a puts in `tern-server-provider`:** the event types, the id allocator and the runtime request flow are written once, there. 18k, 18l and 18n each implement the trait, and none of them redoes another's ingest or ids.
- **The MCP sessions** (`tern-server-mcp`) are the same for all three: Claude and Codex get `/mcp` with a per-thread bearer token, and ACP agents reach it through the stdio bridge 18k ports.

## Risks

- **SDK behavior Rust cannot reproduce.** The SDK runs the callbacks (`canUseTool`, elicitations, hooks) in-process and parses Claude Code's session files (`getSessionMessages`, `forkSession`). The adapter forwards the callbacks and keeps the session file functions in Node, so Rust never reimplements them. The cost is one round trip per callback over the pipe, which a permission prompt already waits on.
- **The SDK's message types change.** Rust decodes `SDKMessage` leniently: a type it does not know is logged and skipped, as upstream's adapter skips one. An SDK bump is its own PR with `own_claude` run again.
- **The fake Claude Code executable** speaks the SDK's internal stream format, so it is pinned to the SDK version at `UPSTREAM_REF` and checked again with each SDK bump. Only the harness depends on it.
- **Exact ids and records.** The differentials compare rows, so each Rust adapter must allocate ids as `IdAllocator.ts` does. 18a moves the allocator once, so every adapter uses the same one.
- **Size of the port.** The groups above total well over 100,000 lines of upstream TypeScript once the providers are counted. Most of it is the adapters: ACP and its drivers about 61,000, Claude about 21,900, Codex about 15,000. This is the largest move after orchestration, so each step is sized to merge on its own.
- **Upstream fixes stop arriving for free.** Today a baseline bump brings upstream's adapter fixes with it. After each step, the bump PR must read upstream's changes to the moved code (`git log` on those paths between the old and new `UPSTREAM_REF`) and port what applies.
- **Bundle size.** Today 94 MB. 18d removes `node-pty` (26 MB) and 18p removes everything but the SDK (5.0 MB unpacked) and its peers. Dropping Cursor, as decided, removes 32 MB of that at 18p. The final size is measured in 18p.
- **Node is still needed** for the Claude adapter, for MCP servers users configure with `npx`, for ACP registry agents distributed as npm packages, and for the harnesses (the Replay agent and the scratch upstream). So tern keeps finding Node ([`integrations.md`](integrations.md)). What changes is the required version: the SDK's `>=18.14.0` instead of upstream's `^22.16 || ^23.11 || >=24.10`. The Claude adapter still uses the user's installed `claude` (`pathToClaudeCodeExecutable` from `ClaudeExecutable.ts`), not a binary bundled with the SDK.

## Decided

- **Cursor and Muse** are dropped from tern at 18p (2026-12-05). They have only Node SDKs, and keeping them as Node adapters beside Claude would go beyond the "Claude only" target. Until then they keep running on upstream's adapters.
- **Pi and OpenCode** are dropped too, with no port in 18m (2026-12-05). There is no plan for them now; adding one back later starts from a new plan.
- **The ACP registry agents, Grok, Kiro and Fx** are dropped from tern at 18p (2026-12-08). Antigravity is the only ACP agent tern keeps, so 18k ports no driver for the others and nothing that serves the registry catalog, probing or installing third-party agents. The generic `acpRegistry` session path stays, because the dev Replay agent the harnesses run is an `acpRegistry` instance. Until 18p the dropped drivers keep running on upstream's adapters.
- **The 18k switch** (2026-12-08, protocol 22) leaves no way back to the bridge's sessions for Antigravity and the generic `acpRegistry` path, as the earlier switches removed their opt-ins: the bridge's Antigravity session path is gone, so there is nothing to go back to. `TERN_RUST_ADAPTERS` stays for the adapters still to come (Codex in 18l, Claude in 18n). What moved, and what stays on the bridge:
	- Every Antigravity instance, managed or the user's own agy, and every `source: "local"` `acpRegistry` instance with a plain command, the dev Replay agent among them, run in `tern-server-acp`.
	- The provider registry stays in the bridge until 18o: Antigravity's status, sign-in, installation, usage, model catalog and text generation. A managed instance's spawn comes from it (`antigravity.prepareSpawn`, with the driver's sign-in gate, installation lease and profile), and so do the handshake's version check, the default model and what the sessions report; the asks are in [Provider bridge](server-orchestration.md#provider-bridge). The bridge stands in for the driver's adapter and runtime (`bridge/src/antigravityAdapter.ts`, `antigravityRuntime.ts`) to reach these steps, so upstream's driver runs unchanged. The spawn's source and version stay with the driver, which uses them only for its own check.
	- The registry agents and the agents upstream gives a flavor (Grok, Kiro, Fx, OpenCode and the rest) stay on the bridge's `acpRegistry` adapter until 18p, which drops them.
- **Only GitHub is ported** in 18g and 18h (2026-12-05), to keep what tern needs to a minimum. GitLab (9,451 lines) and the six other forges (Azure DevOps, Bitbucket, Forgejo, GitCafe, Cursor origin, TanStack source; 23,379 lines) are dropped at 18p with the rest of upstream.
