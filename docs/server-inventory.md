# Server inventory

Every RPC and stream upstream's server exposes on `/ws`, every HTTP route tern uses, and what each needs from the Rust server. It is PR 6 of [Storage and orchestration](server-orchestration.md#pr-order) and fixes the scope of the cutover. Upstream paths are under `upstream/apps/server/src` unless they name a package, at the baseline in `UPSTREAM_REF` (`9677111`).

Payloads and errors are not listed here. The contract is the reference: `WS_METHODS` and `WsRpcGroup` in `packages/contracts/src/rpc.ts`, `ORCHESTRATION_V2_WS_METHODS` in `packages/contracts/src/orchestrationV2.ts`, the HTTP API in `packages/contracts/src/environmentHttp.ts`, and each handler in `ws.ts` (`makeWsRpcLayer`). tern's side is the method constants in `crates/protocol/src`.

## How to read the tables

- **Method.** The RPC tag. Upstream's group has 262: 229 unary, 33 streams.
- **Scope.** What `RPC_REQUIRED_SCOPES` (`auth/RpcAuthorization.ts`) and `CLIENT_GUARDED_RPC_SCOPES` (`packages/contracts/src/clientRpcPermissions.ts`) require. † marks a method whose scope also depends on its payload (`requiredScopesForRpcCall`); a Rust handler must check that too.
- **Callers.**
	- `tern (crate)`: the crates that send it.
	- `web`: upstream's web client, through `packages/client-runtime`. It calls every method except `server.getSettings` and `sourceControl.cloneRepository`. `mobile` marks the three the mobile app calls too.
	- `MCP: toolkit`: agents do not call RPCs, but the named toolkit under `mcp/toolkits` drives the same service in the server's process. Such a method's state therefore has a second writer that moves with the MCP tool server (PR 13).
- **State.** What the handler reads and writes: tables, files, processes or memory.
- **Class.**
	- **Rust.** Answered in Rust; in the proxy's route table (`crates/server/src/routes.rs`) until PR 17a removed it, and in own mode's socket (`crates/server/src/own/socket.rs`) since.
	- **Cutover.** tern uses it and it touches state the upstream server owns, so it must answer from Rust before the cutover. Forwarding is still correct until then.
	- **Stateless.** Keeps no state of the user's base folder, so Rust could answer it now, or a throwaway upstream after the cutover.
	- **Not ported.** tern does not call it. See [what they get at the cutover](#methods-tern-does-not-port).
- **PR.** The item in [the PR order](server-orchestration.md#pr-order) that moves it. Steps 1 to 3 of [the server plan](server.md#order-of-the-move) are done.

When a PR moves a method, it changes the row's class to Rust. When tern starts calling a method it did not, the PR that adds the call adds the method to the route plan and changes its row from not ported.

## Summary

| Class | Methods | tern calls |
| :-- | --: | --: |
| Rust | 28 | 18 |
| Cutover | 53 | 52 |
| Stateless | 0 | 0 |
| Not ported | 181 | 0 |
| **Total** | **262** | **70** |

- tern calls 70 methods. Eighteen are in Rust already; four other Rust methods (`server.probe`, `server.getHostResources`, `filesystem.getMetadata`, `projects.listIgnoredFiles`) serve upstream's web client, which the done checklist in `docs/server.md` uses, five (`pullRequests.list`, `pullRequests.listStats`, `pullRequests.detail`, `issues.list`, `issues.detail`) are answered for the workspace's Pull Requests and Issues pages (#636) before tern calls them, and `server.getUsageSummary` is answered for the Usage page (#674), whose cost metric (#718) sums the costs, cache savings and unpriced records the server fills in each bucket; the page prices nothing itself.
- Every method tern calls that is not in Rust touches state the upstream server owns. None is stateless, so **the cutover needs no throwaway upstream.** The stateless examples the plan named (speech, HTML rendering) are methods and routes tern does not call.
- The 52 cutover methods spread over the PRs the tables name. Seven HTTP routes and the `t3` CLI are in [their own table](#http-routes-and-the-cli).

### Commands tern dispatches

`orchestration.dispatchCommand` carries 27 command types from tern (`crates/protocol/src/command.rs`). They move with different PRs:

| PR | Command types |
| :-- | :-- |
| 7b (done) | `thread.metadata.update` (a title), `thread.archive`, `thread.unarchive`, `thread.pin`, `thread.unpin`, `thread.pin.reorder`, `thread.active.reorder`, `thread.visit`, `thread.mark-unread`, `thread.delete`, `thread.runtime-mode.set`, `thread.interaction-mode.set`, `thread.settle`, `thread.unsettle`, `thread.snooze`, `thread.unsnooze` |
| 9a | `message.dispatch` (9a-1 done: a user's message to an idle thread; 9a-2 done: with attachments), `thread.model-selection.set` (9a-3 done on the thread's own provider instance: the adapter classifies the change; 10g done across instances, a provider switch; 10j done while a run is queued or under way, and steers by delivery intent; 10k done for slash commands and `/compact`) |
| 9b | `runtime-request.respond`, `thread.stop`, `queue.resume`, `queued-run.start`, `queued-run.edit`, `queued-run.cancel` (**done**); `queued-message.promote-to-steer` moved to PR 10 with steering (**done** in 10d) |
| 10 | `checkpoint.rollback` (**done** in 10e), `thread.fork` (**done** in 10l; with `sideChat` **done** in #622) |
| 15 | `thread.metadata.update` with `regenerateTitle` (**done** in 15b) |

`thread.project.adopt-folder` is a command only the server sends at the baseline: upstream's `dispatchCommand` refuses it with a schema defect, and own mode answers the same way. tern no longer sends it; moving a thread to another project continues it in a new thread there.

`thread.delete` and `thread.settle` also close terminals and device sessions (`orchestration-v2/ResourceCleanupService.ts`, `ThreadSettlementService.ts`), so their side effects are finished in PRs 11 and 13. Own mode closes terminals since 11a and settles threads automatically since 11c; storage cleanup (`server.runStorageCleanup`, `server.getStorageCleanupReport`) stays not ported, as tern calls neither and its rules are off by default.

### Methods tern does not port

At the cutover no upstream server is left to forward to. Own mode answers a method outside its table as upstream answers a tag it does not know: an `Exit` with the defect `Unknown request tag: <tag>` (`RpcServer.ts` in `effect`). Upstream's web client connected to own mode therefore fails those features, which is the price of not porting them. Their tables stay untouched in the file, as [Storage](server-orchestration.md#storage) says.

## HTTP routes and the CLI

Besides `/ws`, tern reaches the server over HTTP and through the `t3` CLI.

| Route or command | Callers | State it reads and writes | Class | PR |
| :-- | :-- | :-- | :-- | :-- |
| `GET /ws` (upgrade) | tern (core), web | Auth sessions; the socket's scopes; refuses an old `orchestrationProtocol` with 426 | Cutover | 2 (verify), 14a and 14b (own mode sessions and scopes, done) |
| `GET /.well-known/tern/environment` | tern (servers), web, `t3` CLI | The environment's id and label in the base folder | Cutover | 14a (own mode, done) |
| `POST /oauth/token` | tern (servers) | Consumes a pairing link and writes an auth session | Cutover | 14a (own mode, done) |
| `POST /api/auth/session/revoke` | web | Revokes the caller's own auth session | tern's own | #1822 (done) |
| `GET /api/auth/clients`, `POST /api/auth/clients/revoke`, `POST /api/auth/pairing-token` | None yet; this computer only | Reads and revokes paired devices' auth sessions; writes a pairing link | Upstream's routes, but for the list | #1822 (done) |
| `GET /api/remote-listener`, `POST /api/remote-listener/start`, `POST /api/remote-listener/stop` | None yet; this computer only | Whether the listener for other computers runs, in memory | tern's own | #1822 (done) |
| `GET /api/orchestration/threads/:threadId/history` | tern (backend), web | Reads thread projections for an older page | Cutover | 7b (own mode, done) |
| `POST /api/attachments/upload/*` | tern (backend), web | Writes the attachment file named by `attachments.createUploadUrl` | Cutover | 9a-2 (own mode, done) |
| `GET /api/assets/*` | tern (backend), web | Checks the asset signature; reads attachments, workspace files and app icons | Cutover | 9a-2 (own mode: attachments and media files, done) |
| `POST`, `DELETE /mcp` | Agents in tern's threads (the adapters), MCP clients | Thread credentials in memory; MCP client sessions; the toolkits' commands | Cutover | 13a (own mode: credentials and the pull request link tools, done; delegated tasks on this server: `orchestrator_capabilities`, `delegate_task`, `task_status` and `task_cancel`, with results, wakes, waits and cancels, #576) |
| `/api/device-hub/*`, HTTP and WebSocket | tern (devices), web | Proxies to the device hub's tool processes (streams, screenshots, accessibility, event log) | Cutover | 13b (own mode: done) |
| `t3 serve`, `t3 auth pairing create` | tern (servers) | Starts the upstream server; writes a pairing link row directly | Cutover | 14a (`tern-server auth pairing create`, done), 16 |

tern used to read upstream's runtime file (`userdata/server-runtime.json`) to find a running server; own mode writes it too (14a, done). Since PR 17a tern reads no runtime file: it starts `tern-server` itself and dials it with the session it prints. `tern-server auth pairing create --base-dir <dir>` mints pairing codes for clients on other machines, with `t3 auth pairing create`'s arguments.

Upstream's other routes are not ported: the auth management endpoints besides the token exchange and WebSocket tickets (`/api/auth/*`, used by the web client's settings and the `t3` CLI, which reaches only the server its own T3 home names), MCP OAuth (`/oauth/mcp/*`, `/.well-known/oauth-*`, decided in 13a), the shell and project snapshots over HTTP, voice (`/api/voice/*`), T3 Connect (`/api/connect/*`, `/api/t3-connect/*`), peer links, guest shares, webhooks (`/api/hooks/*`), previews (`/api/preview/*`, `/api/preview-stream`), OTLP traces, and the web client's static files.

## Upstream's web client and the done checklist

`docs/server.md` checked each step with upstream's web client through the proxy: threads, sending a message (Replay provider only), terminal, file search and settings. On those paths the web client also calls methods tern does not: `server.getConfig` and `server.probe` when it connects (`packages/client-runtime/src/rpc/session.ts`), `subscribeServerLifecycle`, `subscribeAuthAccess`, `terminal.open` and `terminal.observe`, and `subscribeVcsStatus` and `subscribeVcsBranch` for the branch next to the composer.

That check fit the proxy phases, where everything Rust did not serve was forwarded. It does not hold since the cutover: those methods are not ported, so a web client connected to own mode loses them. Own mode serves tern only, on its own data ([Decided: own mode starts fresh](server-orchestration.md#decided-own-mode-starts-fresh)), so T3 Code's clients keep their own server and these rows stay not ported.

## What the inventory changed in the plan

- **PR 3** shadows only `getTurnItem`. tern calls neither `getThreadTitles`, `getWorktreeThreadIds`, `getOlderSettledThreads` nor `getThreadFamily`. `getTurnItem` reads one projection row, but first imports a V1 thread's transcript when that is pending, so Rust forwards those threads.
- **PR 4** also takes `getArchivedShellSnapshot`, which PR 3 found runs the shell read model and the project enrichment the shell needs.
- **PR 5** shadows only `searchThreads`, without `olderSettledBefore`, which tern does not send. tern calls neither `searchThread` nor `searchThreadStream`. `tern_thread_search` is served on `/mcp` with active thread metadata and the same indexed message search. `tern_thread_configure` reads thread settings and dispatches the native model-selection command.
- **Thread interruption (#576):** `tern_thread_interrupt` is served on `/mcp` with run-scoped interruption and an explicit thread Stop option. The client RPC continues to refuse `run.interrupt`.
- **Batch thread creation (#576):** `create_threads` is served on `/mcp` for the provider that owns an active run. It creates top-level threads in that run's project and checkout and records them in the caller's timeline.
- **Background waits (#576):** `tern_background_wait` is served on `/mcp` for thread credentials from providers that support background waits. It marks and clears waits on the owning live session's background work, including between turns.
- **Thread titles (#576):** `tern_thread_update` is served on `/mcp` for renaming threads and requesting title regeneration. It uses the native metadata command and checks live caller ownership and mode limits in the write transaction.
- **Scheduled task tools (#576):** `schedule_task`, `list_scheduled_tasks`, `delete_scheduled_task`, and `run_scheduled_task_now` are served on `/mcp` through the native scheduler. Mutations check access and task modes, and manual runs require full-access/default. Webhook triggers remain outside own mode.
- **Workflow tools (#1413):** tern's own, on `/mcp` for the agents of threads while workflows are on. They list workflows, save definitions as drafts, and start, read, pause, resume and cancel runs. The server tells the thread that started a run how it goes ([The workflow tools](server-orchestration.md#the-workflow-tools-on-mcp)).
- **GitHub issues (#576):** `list_issues` and `read_issue` use the native GitHub client. URL reads require a configured host and repository match. `create_issue`, `comment_on_issue` and `set_issue_state` also use the native client and recheck the caller and project repository before sending a write. `list_thread_issues` reads the stored thread shell without GitHub access. `link_issue` and `unlink_issue` change thread-local links, scoped to the configured GitHub repository and guarded by caller ownership, access and mode. The GitHub write tools are served through MCP.
- **PR 7b** names the HTTP history route, which tern uses for older pages. Its thread commands left `thread.model-selection.set` to PR 9a, which brings the provider registry it checks.
- **PR 8** also takes the settings and keybindings files, `server.updateSettings` and `subscribeServerConfig`. The bridge gets each instance's settings from Rust, so Rust reads them first, and tern subscribes to the server config on every connection. Agents write settings too (`tern_environment_preferences_update`), which the MCP tool server routes to the same owner in PR 13.
- **PR 9a** also takes attachment upload and asset URLs, over RPC and HTTP (9a-2, done in own mode), and the two unstored streams, `subscribeCommandOutput` and `subscribePromptSuggestion`, which phase 1 left upstream (9a-3; both done in own mode, `subscribeCommandOutput` without the live tails of output deltas, which the bridge's drivers do not send). 9a-1 also applies `thread.create`, which tern does not send but the harness and agents do.
- **PR 11** also takes `terminal.clear`, which tern's Cmd-K sends. Terminals run with upstream's terminal manager in the bridge (11a).
- **PR 12** also takes the pull request reads tern makes (`pullRequests.checks`, `git.resolvePullRequest`), which use the server's source control credential. It splits in three (12a status and branches, 12b source control providers, which run in the bridge, 12c Git actions); review stays not ported, since only upstream's web client calls it.
- **PR 13** also takes the device hub's HTTP and WebSocket proxy (`/api/device-hub/*`), which tern's device mirror uses.
- **PR 14** also takes the environment descriptor, the token exchange and a pairing code command for tern.
- **PR 15** also takes provider setup (sign-in, install, usage limit reset credits, MCP server sign-in), the client activity leases that gate background work, and title generation with `regenerateTitle`, which tern sends.
- **The cutover** forwards nothing: no method tern uses is stateless, so no throwaway upstream is started.

## Methods

### Orchestration

| Method | Kind | Scope | Callers | State it reads and writes | Class | PR |
| :-- | :-- | :-- | :-- | :-- | :-- | :-- |
| `orchestration.dispatchCommand` | unary | `orchestration:operate` † | tern (backend), web, MCP: orchestrator, thread, message | Writes events, projections and the outbox; per command type, also runs, worktrees, terminals and devices | Cutover | 7b, 9a, 9b, 10 (by command) |
| `orchestration.getArchivedShellSnapshot` | unary | `orchestration:read` | tern (backend), web | Reads archived shell rows and every project, with project enrichment (no writes) | Rust | 4a (shadow, done), 7b (own mode, done) |
| `orchestration.getTurnDiff` | unary | `orchestration:read` | tern (backend), web | Reads checkpoint refs in the thread's repository and its projections | Cutover | 10 (10a done in own mode, through the bridge) |
| `orchestration.getTurnItem` | unary | `orchestration:read` | tern (backend), web | Reads one turn item projection row; imports a pending V1 transcript first | Rust | 3 (shadow, done), 7b (own mode, done) |
| `orchestration.launchThread` | unary | `orchestration:operate` † | tern (backend), web, MCP: project (`tern_thread_launch`), orchestrator | Writes a thread and its first message; may make a worktree and run setup scripts in a terminal | Cutover | 11 (own mode: 9a-3 a project's own folder, 11b worktrees and setup scripts) |
| `orchestration.searchThreads` | unary | `orchestration:read` | tern (backend), web | Reads the message search FTS5 table, and shell rows with `olderSettledBefore` | Rust | 5 (shadow, done), 7b (own mode, done) |
| `orchestration.subscribeCommandOutput` | stream | `orchestration:read` | tern (backend), web | Reads the in-memory command output hub (never stored) | Cutover | 9a (9a-3 done in own mode for stored output; live deltas at the cutover) |
| `orchestration.subscribePromptSuggestion` | stream | `orchestration:read` | tern (backend), web | Reads the provider session's in-memory prompt suggestion | Cutover | 9a |
| `orchestration.subscribeShell` | stream | `orchestration:read` | tern (backend, core), web | Reads the shell projection rows and project enrichment; follows commits | Rust | 4b (shadow, done), 7b (own mode, done) |
| `orchestration.subscribeThread` | stream | `orchestration:read` | tern (backend), web | Reads thread projections and events; writes a V1 import and registers the viewer | Cutover | 7b (own mode, done) |
| `orchestration.forceStopThread` | unary | `orchestration:operate` | web | Kills a thread's agent processes; writes run state | Not ported | — |
| `orchestration.getFullThreadDiff` | unary | `orchestration:read` | web | Reads checkpoint refs and projections | Cutover | 10 (10a done in own mode, through the bridge) |
| `orchestration.getNativeChildWork` | unary | `orchestration:read` | web | Reads a provider's native subagent work | Not ported | — |
| `orchestration.getOlderSettledThreads` | unary | `orchestration:read` | web | Reads older settled shell rows | Not ported | — |
| `orchestration.getThreadFamily` | unary | `orchestration:read` | web | Reads shell rows of a thread's family | Not ported | — |
| `orchestration.getThreadLinkMetadata` | unary | `orchestration:read` | web | Reads thread rows for link chips | Not ported | — |
| `orchestration.getThreadProjection` | unary | `orchestration:read` | web | Reads a bounded thread snapshot (compatibility) | Not ported | — |
| `orchestration.getThreadTitles` | unary | `orchestration:read` | web | Reads thread titles | Not ported | — |
| `orchestration.getWorkflowScript` | unary | `orchestration:read` | web | Reads a workflow script file | Not ported | — |
| `orchestration.getWorktreeThreadIds` | unary | `orchestration:read` | web | Reads shell rows by worktree | Not ported | — |
| `orchestration.searchThread` | unary | `orchestration:read` | web | Reads the FTS5 table for one thread | Not ported | — |
| `orchestration.searchThreadStream` | stream | `orchestration:read` | web | Reads the FTS5 table for one thread, streamed | Not ported | — |
| `orchestration.stopWorkflow` | unary | `orchestration:operate` | web, MCP: orchestrator (`tern_workflow_stop`) | Writes workflow run state; stops agents | Not ported | — |

tern's server answers one orchestration method upstream has not, so it is not counted above: `tern.coordination.subscribe`, a stream of the threads agents started with the threads that started them. It reads `orchestration_v2_projection_threads`, `_messages`, `_turn_items` and `_runtime_requests`, and stores nothing. It is on the wire and described in [Coordinators and their workers](server-orchestration.md#coordinators-and-their-workers-in-own-mode).

### Projects, files and attachments

| Method | Kind | Scope | Callers | State it reads and writes | Class | PR |
| :-- | :-- | :-- | :-- | :-- | :-- | :-- |
| `filesystem.browse` | unary | `filesystem:read` | tern (backend), web | Reads a folder | Rust | 2 (done) |
| `filesystem.getMetadata` | unary | `filesystem:read` | web | Reads a path's metadata | Rust | 2 (done) |
| `projects.listEntries` | unary | `filesystem:read` | tern (app), web | Reads the disk under `cwd`; own file index | Rust | 2 (done) |
| `projects.listIgnoredFiles` | unary | `filesystem:read` | web | Reads the disk under `cwd` | Rust | 2 (done) |
| `projects.readFile` | unary | `filesystem:read` | tern (backend), web | Reads a file under `cwd`; refuses upstream's databases and secrets | Rust | 2 (done) |
| `projects.searchContents` | unary | `filesystem:read` | tern (backend), web | Reads files under `cwd` | Rust | 2 (done) |
| `projects.searchEntries` | unary | `filesystem:read` | tern (app, backend), web | Reads the disk under `cwd`; own fff index | Rust | 2 (done) |
| `assets.createUrl` | unary | `orchestration:read` † | tern (backend), web | Reads the asset signing key and, by resource, attachments, workspace files or app icons; signs a URL for `GET /api/assets/*` | Cutover | 9a-2 (own mode: attachments and media files by absolute path, done), #1280 (a thread's pages, done) |
| `attachments.createUploadUrl` | unary | `orchestration:operate` | tern (backend), web, MCP: attachment (`tern_attachment_prepare_upload`) | Writes a pending attachment and signs a URL for `POST /api/attachments/upload/*` | Cutover | 9a-2 (own mode, done) |
| `projects.mutate` | unary | `orchestration:operate` † | tern (backend), web, MCP: project | Writes project events and `projection_projects` (`ProjectStore`) | Cutover | 7a (own mode: create, rename, a new folder and delete as tern sends them) |
| `projects.ensureScratch` | unary | `orchestration:operate` | tern (backend), web, MCP: project (`tern_thread_launch` with `scratch`) | Writes the No project and its folder, `~/.tern/scratch` (or `<base dir>/scratch` without a home), unless they are there; refused when inside a Git work tree | Rust | #1447, #1978 (done) |
| `agentSessions.import` | unary | `orchestration:operate` | web | Writes imported threads | Not ported | — |
| `agentSessions.scan` | unary | `orchestration:read` | web | Reads other agents' session files on disk | Not ported | — |
| `assets.persistChatAttachments` | unary | `orchestration:operate` | web | Writes chat attachments into the attachments folder | Not ported | — |
| `attachments.delete` | unary | `orchestration:operate` | web, MCP: attachment (`tern_attachment_discard`) | Deletes a pending attachment | Not ported | — |
| `projects.createFromThread` | unary | `orchestration:operate` | tern (app, backend), web | Promotes a scratch thread's folder into a project in place and moves its threads and scheduled tasks (`thread.project.adopt-folder`) | Rust | #1978 (done) |
| `projects.createNew` | unary | `orchestration:operate` | web, MCP: project (`tern_project_create`) | Writes a project and makes its folder | Not ported | — |
| `projects.writeFile` | unary | `filesystem:write` | tern (app), web | Writes a file under `cwd` in a folder the server knows; refreshes its index for a new file | Rust | #421 (done) |
| `shell.openInEditor` | unary | `orchestration:operate` | tern (app), web | Launches an editor or the file manager on the server's machine; reads no stored state (`crates/server/src/own/editors.rs`, which also fills the config's `availableEditors`) | Rust | #421 (done) |
| `workspace.addTaskFolderRepository` | unary | `source-control:write` | web | Writes a task folder and a Git worktree | Not ported | — |
| `workspace.approveLayoutCommands` | unary | `terminal:operate` | web | Writes layout command approvals | Not ported | — |
| `workspace.layoutCommands` | unary | `filesystem:read` | web | Reads a project's layout commands and approvals | Not ported | — |
| `workspace.listFolders` | unary | `filesystem:read` | web | Reads the project and task folder stores | Not ported | — |
| `workspace.scanFolders` | unary | `filesystem:read` | web | Reads the project and task folder stores and the disk | Not ported | — |
| `workspace.taskFolder` | unary | `filesystem:read` | web | Reads the task folder store | Not ported | — |

### Git and review

| Method | Kind | Scope | Callers | State it reads and writes | Class | PR |
| :-- | :-- | :-- | :-- | :-- | :-- | :-- |
| `vcs.listRefs` | unary | `orchestration:read` | tern (backend), web | Runs `git` in the folder; shares nothing | Rust | 3 (server.md, done); own mode 12a |
| `git.preparePullRequestThread` | unary | `source-control:write` † | tern (backend), web | Checks out a pull request locally or in a worktree; may write a thread | Cutover | 12 (own mode: Rust, step 18h) |
| `git.resolvePullRequest` | unary | `orchestration:read` | tern (backend), web | Reads a pull request through the source control provider and the server's credential | Cutover | 12 (own mode: 12b, through the bridge) |
| `git.runStackedAction` | stream | `source-control:write` † | tern (backend), web | Commits, pushes and opens a pull request; may link a thread; refreshes Git status | Cutover | 12 (own mode: Rust, step 18h) |
| `vcs.createRef` | unary | `source-control:write` | tern (backend), web | Runs `git`; checks the checkout is idle; refreshes Git status | Cutover | 12 (own mode: 12a) |
| `vcs.refreshStatus` | unary | `orchestration:read` | tern (backend), web, MCP: worktree | Refreshes `VcsStatusBroadcaster` | Cutover | 12 (own mode: 12a) |
| `vcs.switchRef` | unary | `source-control:write` | tern (backend), web | Runs `git checkout`; checks the checkout is idle; refreshes Git status | Cutover | 12 (own mode: 12a) |
| `review.getBranchCommits` | unary | `filesystem:read` | web | Runs `git`; admits only known workspaces (`KnownWorkspaces`) | Not ported | — |
| `review.getDiffFileContents` | unary | `filesystem:read` | web | Runs `git`; admits only known workspaces | Not ported | — |
| `review.getDiffPreview` | unary | `filesystem:read` | web | Runs `git`; admits only known workspaces | Not ported | — |
| `subscribeVcsBranch` | stream | `orchestration:read` | web | Reads `VcsStatusBroadcaster` | Not ported | — |
| `subscribeVcsStatus` | stream | `orchestration:read` | web, mobile | Reads `VcsStatusBroadcaster` | Not ported | — |
| `subscribeWorktreeSetup` | stream | `orchestration:read` | web | Reads the in-memory worktree setup tracker | Not ported | — |
| `vcs.createWorktree` | unary | `source-control:write` | web | Writes a Git worktree and a task folder | Not ported | — |
| `vcs.init` | unary | `source-control:write` | web | Runs `git init`; refreshes Git status | Not ported | — |
| `vcs.pull` | unary | `source-control:write` | web | Runs `git pull`; refreshes Git status | Not ported | — |
| `vcs.refreshBranch` | unary | `orchestration:read` | web | Refreshes `VcsStatusBroadcaster` | Not ported | — |
| `vcs.removeWorktree` | unary | `source-control:write` | web | Removes a Git worktree and its task folder | Not ported | — |
| `worktreeSetup.cancel` | unary | `orchestration:operate` | web | Cancels a setup script run | Not ported | — |

### Terminals

| Method | Kind | Scope | Callers | State it reads and writes | Class | PR |
| :-- | :-- | :-- | :-- | :-- | :-- | :-- |
| `subscribeTerminalMetadata` | stream | `terminal:read` | tern (terminal), web | Reads the terminal manager's metadata | Cutover | 11 (own mode: 11a) |
| `terminal.attach` | stream | `terminal:operate` | tern (terminal), web | Starts or attaches to a terminal process and its history; reads the thread's worktree | Cutover | 11 (own mode: 11a) |
| `terminal.clear` | unary | `terminal:operate` | tern (terminal), web | Clears a terminal's history | Cutover | 11 (own mode: 11a) |
| `terminal.close` | unary | `terminal:operate` | tern (terminal), web | Stops a terminal process and deletes its history | Cutover | 11 (own mode: 11a) |
| `terminal.resize` | unary | `terminal:operate` | tern (terminal), web | Resizes a terminal process | Cutover | 11 (own mode: 11a) |
| `terminal.write` | unary | `terminal:operate` | tern (terminal), web | Writes to a terminal process | Cutover | 11 (own mode: 11a) |
| `terminal.observe` | stream | `terminal:read` | web | Reads a terminal's output without attaching | Not ported | — |
| `terminal.open` | unary | `terminal:operate` | web | Starts a terminal process; reads the thread's worktree and settings | Not ported | — |

### Previews and devices

| Method | Kind | Scope | Callers | State it reads and writes | Class | PR |
| :-- | :-- | :-- | :-- | :-- | :-- | :-- |
| `device.action` | unary | `orchestration:operate` | tern (devices), web, MCP: device | Drives a device | Cutover | 13b (own mode: done) |
| `device.close` | unary | `orchestration:operate` | tern (devices), web, MCP: device | Closes a device session | Cutover | 13b (own mode: done) |
| `device.configure` | unary | `settings:write` | tern (devices), web | Writes device settings | Cutover | 13b (own mode: done) |
| `device.detail` | unary | `orchestration:read` | tern (devices), web, MCP: device | Reads a device's detail | Cutover | 13b (own mode: done) |
| `device.list` | unary | `orchestration:read` † | tern (devices), web, MCP: device | Reads the device hub; may install or restart tools | Cutover | 13b (own mode: done) |
| `device.open` | unary | `orchestration:operate` | tern (devices), web, MCP: device | Opens a device session; reads the thread's worktree | Cutover | 13b (own mode: done) |
| `device.shutdown` | unary | `orchestration:operate` | tern (devices), web, MCP: device | Shuts a device down | Cutover | 13b (own mode: done) |
| `subscribeDeviceState` | stream | `orchestration:read` | tern (devices), web, MCP: device | Reads the device hub's state | Cutover | 13b (own mode: done) |
| `device.easAccount` | unary | `settings:write` † | web | Reads an Expo account with a given credential | Not ported | — |
| `device.simlockIdentity` | unary | `settings:write` † | web | Reads an identity with a given credential | Not ported | — |
| `device.testHost` | unary | `settings:write` | web | Connects to a remote device host | Not ported | — |
| `preview.adjust` | unary | `preview:operate` | web, MCP: preview, previewControls | Changes a preview's settings | Not ported | — |
| `preview.clearProfile` | unary | `preview:operate` | web, MCP: preview, previewControls | Deletes a browser profile | Not ported | — |
| `preview.close` | unary | `preview:operate` | web, MCP: preview, previewControls | Closes a preview | Not ported | — |
| `preview.list` | unary | `orchestration:read` | web, MCP: preview, previewControls | Reads open previews | Not ported | — |
| `preview.open` | unary | `preview:operate` | web, MCP: preview, previewControls | Opens a preview in the server's browser | Not ported | — |
| `preview.reportProfiles` | unary | `preview:operate` | web, MCP: preview, previewControls | Writes the client's browser profiles | Not ported | — |
| `preview.reportStatus` | unary | `preview:operate` | web, MCP: preview, previewControls | Writes a client preview's status | Not ported | — |
| `preview.resize` | unary | `preview:operate` | web, MCP: preview, previewControls | Resizes a preview | Not ported | — |
| `preview.stopLocalServer` | unary | `terminal:operate` | web, MCP: preview, previewControls | Signals a discovered server's processes | Not ported | — |
| `subscribeDiscoveredLocalServers` | stream | `orchestration:read` | web | Scans ports of terminal processes | Not ported | — |
| `subscribePreviewEvents` | stream | `orchestration:read` | web | Reads the preview manager's events | Not ported | — |

### Providers

| Method | Kind | Scope | Callers | State it reads and writes | Class | PR |
| :-- | :-- | :-- | :-- | :-- | :-- | :-- |
| `provider.auth.cancel` | unary | `providers:manage` | tern (backend), web | In-memory sign-in flows per session; writes provider credentials and settings | Cutover | 15, 18o (own mode: the Rust registry) |
| `provider.auth.complete` | unary | `providers:manage` | web | Completes a sign-in flow with a redirect URL pasted from another computer | Cutover | 18o (own mode: the Rust registry) |
| `provider.auth.logout` | unary | `providers:manage` | tern (backend), web | In-memory sign-in flows per session; writes provider credentials and settings | Cutover | 15, 18o (own mode: the Rust registry) |
| `provider.auth.removeMethod` | unary | `providers:manage` | tern (backend), web | In-memory sign-in flows per session; writes provider credentials and settings | Cutover | 15, 18o (own mode: the Rust registry) |
| `provider.auth.respond` | unary | `providers:manage` | tern (backend), web | In-memory sign-in flows per session; writes provider credentials and settings | Cutover | 15, 18o (own mode: the Rust registry) |
| `provider.auth.start` | unary | `providers:manage` | tern (backend), web | In-memory sign-in flows per session; writes provider credentials and settings | Cutover | 15, 18o (own mode: the Rust registry) |
| `provider.auth.subscribe` | stream | `providers:manage` | tern (backend), web | In-memory sign-in flows per session; writes provider credentials and settings | Cutover | 15, 18o (own mode: the Rust registry) |
| `provider.consumeResetCredit` | unary | `providers:manage` | tern (backend), web | Reads a provider instance and its credential; spends a usage limit reset | Cutover | 15, 18o (own mode: the Rust registry) |
| `provider.install.cancel` | unary | `providers:manage` | tern (backend), web | Installs or removes a provider CLI; in-memory progress; writes settings | Cutover | 15, 18o (own mode: the Rust registry) |
| `provider.install.remove` | unary | `providers:manage` | tern (backend), web | Installs or removes a provider CLI; in-memory progress; writes settings | Cutover | 15, 18o (own mode: the Rust registry) |
| `provider.install.start` | unary | `providers:manage` | tern (backend), web | Installs or removes a provider CLI; in-memory progress; writes settings | Cutover | 15, 18o (own mode: the Rust registry) |
| `provider.install.subscribe` | stream | `orchestration:read` | tern (backend), web | Installs or removes a provider CLI; in-memory progress; writes settings | Cutover | 15, 18o (own mode: the Rust registry) |
| `provider.mcpSignIn.complete` | unary | `providers:manage` | tern (backend), web | Completes an MCP server sign-in | Cutover | 15 (own mode: 15a, the session's provider through the bridge) |
| `provider.mcpSignIn.start` | unary | `providers:manage` | tern (backend), web | Starts an MCP server sign-in through the provider; stores its credential | Cutover | 15 (own mode: 15a, the session's provider through the bridge) |
| `server.refreshProviders` | unary | `orchestration:read` | tern (backend), web | Refreshes the provider registry, models and usage limits | Cutover | 15, 18o (own mode: the Rust registry) |
| `mcpApps.callTool` | unary | `orchestration:operate` | web | A provider session's MCP apps | Not ported | — |
| `mcpApps.readResource` | unary | `orchestration:read` | web | A provider session's MCP apps | Not ported | — |
| `mcpApps.toolInfo` | unary | `orchestration:read` | web | A provider session's MCP apps | Not ported | — |
| `mcpApps.updateModelContext` | unary | `orchestration:operate` | web | A provider session's MCP apps | Not ported | — |
| `provider.chatgpt.handoff.subscribe` | stream | `providers:manage` | web | Reads a ChatGPT handoff flow | Not ported | — |
| `provider.chatgpt.import-profile` | unary | `providers:manage` | web | Writes a ChatGPT profile | Not ported | — |
| `provider.chatgpt.reconnect-profile` | unary | `providers:manage` | web | Writes a ChatGPT profile | Not ported | — |
| `provider.uploadFeedback` | unary | `orchestration:operate` | web | Reads a thread's provider thread; uploads feedback | Not ported | — |
| `server.acceptAcpRegistryUrlAuth` | unary | `providers:manage` | web | ACP registry catalog, managed binaries and sessions | Not ported | — |
| `server.deleteAcpRegistrySession` | unary | `orchestration:operate` | web | ACP registry catalog, managed binaries and sessions | Not ported | — |
| `server.disableAcpRegistryProvider` | unary | `providers:manage` | web | ACP registry catalog, managed binaries and sessions | Not ported | — |
| `server.getProviderRuntimeModeLimits` | unary | `orchestration:read` | web | Reads the provider registry | Not ported | — |
| `server.importAcpRegistrySession` | unary | `orchestration:operate` | web | ACP registry catalog, managed binaries and sessions | Not ported | — |
| `server.listAcpRegistryProviders` | unary | `orchestration:read` | web | ACP registry catalog, managed binaries and sessions | Not ported | — |
| `server.listAcpRegistrySessions` | unary | `orchestration:read` | web | ACP registry catalog, managed binaries and sessions | Not ported | — |
| `server.logoutAcpRegistry` | unary | `providers:manage` | web | ACP registry catalog, managed binaries and sessions | Not ported | — |
| `server.prepareAcpRegistryAgent` | unary | `providers:manage` | web | ACP registry catalog, managed binaries and sessions | Not ported | — |
| `server.searchAcpRegistry` | unary | `orchestration:read` | web | ACP registry catalog, managed binaries and sessions | Not ported | — |
| `server.setAcpRegistryProvider` | unary | `providers:manage` | web | ACP registry catalog, managed binaries and sessions | Not ported | — |
| `server.uninstallAcpRegistryManagedBinary` | unary | `providers:manage` | web | ACP registry catalog, managed binaries and sessions | Not ported | — |
| `server.updateProvider` | unary | `providers:manage` | web | Updates a provider CLI | Not ported | — |

### Server, settings and diagnostics

| Method | Kind | Scope | Callers | State it reads and writes | Class | PR |
| :-- | :-- | :-- | :-- | :-- | :-- | :-- |
| `server.getHostResources` | unary | `orchestration:read` | web | Reads host load and the disk where upstream keeps its data | Rust | 2 (done) |
| `server.probe` | unary | `orchestration:read` | web | Nothing; answers the server time | Rust | 1 (server.md, done) |
| `server.reportClientActivity` | unary | `orchestration:read` | tern (backend), web, mobile | Writes in-memory client activity leases (`BackgroundPolicy`) that gate background work | Cutover | 15 (own mode: 15a, through the bridge) |
| `server.updateSettings` | unary | `settings:write` † | tern (backend and New threads settings), web, MCP: environment (`tern_environment_preferences_update`) | Writes `settings.json`; global new-thread model, fallback, workspace and permissions are available on servers advertising `newThreadDefaults`. Custom prices and model mappings merge by model ID, with null removing an entry (#720). | Cutover | 8 (own mode: the changes tern sends) |
| `subscribeServerConfig` | stream | `orchestration:read` | tern (backend), web, MCP: environment, theme | Reads `settings.json`, `keybindings.json`, provider statuses, usage limit sources, themes and host pressure | Cutover | 8 (own mode: snapshot and settings), 14, 15 (own mode: 15a, provider statuses and secrets) |
| `cloud.getRelayClientStatus` | unary | `relay:read` | web | Reads the relay client install | Not ported | — |
| `cloud.installRelayClient` | stream | `relay:write` | web | Installs the relay client | Not ported | — |
| `server.checkOtlpEndpoint` | unary | `settings:write` | web | Calls an OTLP endpoint | Not ported | — |
| `server.checkSecretSource` | unary | `settings:write` † | web | Reads a named secret | Not ported | — |
| `server.commitDesktopUpdate` | unary | `environment:maintain` | web | Commits a desktop update | Not ported | — |
| `server.discoverSourceControl` | unary | `orchestration:read` | web | Reads installed source control tools | Not ported | — |
| `server.getConfig` | unary | `orchestration:read` | web | Reads settings, keybindings, providers and more (`loadServerConfig`) | Not ported | — |
| `server.getDatabaseStorage` | stream | `orchestration:read` | web | Reads database size | Not ported | — |
| `server.getNpmRelease` | unary | `orchestration:read` | web | Reads the npm registry | Not ported | — |
| `server.getProcessDiagnostics` | unary | `diagnostics:read` | web | Reads the server's child processes | Not ported | — |
| `server.getProcessResourceHistory` | unary | `diagnostics:read` | web | Reads in-memory process history | Not ported | — |
| `server.getResourceTelemetryHistory` | unary | `diagnostics:read` | web | Reads in-memory telemetry history | Not ported | — |
| `server.getSettings` | unary | `orchestration:read` | none | Reads effective server settings, including custom prices and model mappings, with credentials redacted as on `subscribeServerConfig` (#720). | Rust | — |
| `server.getStorageCleanupReport` | stream | `orchestration:read` | web | Reads storage cleanup reports | Not ported | — |
| `server.getTraceDiagnostics` | unary | `diagnostics:read` | web | Reads trace files | Not ported | — |
| `server.getUsageSummary` | unary | `diagnostics:read` | web | Reads token usage from Claude's and Codex's transcripts and Antigravity's conversations in the folders the user allowed. Transcripts are parsed on up to half the cores (at most 8), and what each held is kept in `userdata/usage-cache`, so a restart reads only new and changed transcripts. A summary goes over those entries a batch at a time and merges the copies of each message by its counts alone, and between summaries the server holds only an index of the entries, so its memory does not grow with the user's history (#1459, held by `crates/server-usage/tests/memory.rs`). Each summary applies the server's current model mappings and custom prices, including to cached records. Automatic estimates use the last good public LiteLLM catalog. A fresh offline install uses five exact model rates from the pinned 2026-12-12 catalog. | Rust | — |
| `server.listTextGeneratorModels` | unary | `settings:write` † | web | Calls a text generator with a stored key | Not ported | — |
| `server.prepareTriage` | unary | `orchestration:operate` | web | Starts an agent session on the server's logs | Not ported | — |
| `server.reclaimDatabaseSpace` | unary | `environment:maintain` | web | Vacuums the database; restarts the server | Not ported | — |
| `server.refreshUsageRates` | unary | `diagnostics:read` | web | Reads model prices | Not ported | — |
| `server.removeKeybinding` | unary | `settings:write` | web | Writes `keybindings.json` | Not ported | — |
| `server.retryResourceTelemetry` | unary | `diagnostics:read` † | web | Restarts telemetry collection | Not ported | — |
| `server.runStorageCleanup` | unary | `settings:write` | web | Deletes worktrees and data no thread uses | Not ported | — |
| `server.signalProcess` | unary | `environment:maintain` | web | Signals a child process | Not ported | — |
| `server.updateServer` | unary | `environment:maintain` | web | Updates and restarts the upstream server | Not ported | — |
| `server.updateServerWithProgress` | stream | `environment:maintain` | web | Updates and restarts the upstream server | Not ported | — |
| `server.upsertKeybinding` | unary | `settings:write` | web | Writes `keybindings.json` | Not ported | — |
| `subscribeAuthAccess` | stream | `access:read` | web | Reads auth sessions and pairing links and their changes | Not ported | — |
| `subscribeResourceTelemetry` | stream | `diagnostics:read` | web, mobile | Reads in-memory resource telemetry | Not ported | — |
| `subscribeServerLifecycle` | stream | `orchestration:read` | web | Reads in-memory lifecycle events | Not ported | — |
| `tools.list` | unary | `orchestration:read` | web | Reads a thread and the providers' skills and tools | Not ported | — |

### Scheduled tasks and workflows

| Method | Kind | Scope | Callers | State it reads and writes | Class | PR |
| :-- | :-- | :-- | :-- | :-- | :-- | :-- |
| `scheduledTasks.delete` | unary | `orchestration:operate` | tern (scheduled), web, MCP: orchestrator (`schedule_task`), thread (`run_scheduled_task_now`) | Deletes a scheduled task row | Cutover | 15 (own mode: 15d) |
| `scheduledTasks.runNow` | unary | `orchestration:operate` | tern (scheduled), web, MCP: orchestrator (`schedule_task`), thread (`run_scheduled_task_now`) | Starts a scheduled run, which launches a thread | Cutover | 15 (own mode: 15d) |
| `scheduledTasks.setEnabled` | unary | `orchestration:operate` | tern (scheduled), web, MCP: orchestrator (`schedule_task`), thread (`run_scheduled_task_now`) | Writes a scheduled task row | Cutover | 15 (own mode: 15d) |
| `scheduledTasks.subscribe` | stream | `orchestration:read` | tern (backend), web, MCP: orchestrator (`schedule_task`), thread (`run_scheduled_task_now`) | Reads scheduled task rows | Cutover | 15 (own mode: 15d) |
| `scheduledTasks.upsert` | unary | `orchestration:operate` | tern (scheduled), web, MCP: orchestrator (`schedule_task`), thread (`run_scheduled_task_now`) | Writes a scheduled task row | Cutover | 15 (own mode: 15d) |
| `agentFeedback.answerRequest` | unary | `orchestration:operate` | web, MCP: feedback | Answers an agent's feedback request | Not ported | — |
| `scheduledTasks.getWebhookDelivery` | unary | `orchestration:operate` | web | Reads a webhook delivery row | Not ported | — |
| `scheduledTasks.listWebhookDeliveries` | unary | `orchestration:operate` | web | Reads webhook delivery rows | Not ported | — |
| `scheduledTasks.rotateWebhookToken` | unary | `orchestration:operate` | web | Writes a webhook token | Not ported | — |
| `secrets.answerRequest` | unary | `orchestration:operate` † | web, MCP: orchestrator (`request_secret`) | Answers an agent's secret request; may read a secret | Not ported | — |
| `workflows.about` | unary | `orchestration:read` | web, MCP: workflow | Workflow run rows and the workflow engine | Not ported | — |
| `workflows.answer` | unary | `orchestration:operate` | tern (scheduled), web, MCP: workflow | Workflow run rows and the workflow engine | Rust | #1180 |
| `workflows.cancel` | unary | `orchestration:operate` | tern (scheduled), web, MCP: workflow | Workflow run rows and the workflow engine | Rust | #1180 |
| `workflows.counts` | stream | `orchestration:read` | web, MCP: workflow | Workflow run rows and the workflow engine | Not ported | — |
| `workflows.deleteDefinition` | unary | `terminal:operate` | web | Workflow definition files | Not ported | — |
| `workflows.get` | unary | `orchestration:read` | web, MCP: workflow | Workflow run rows and the workflow engine | Not ported | — |
| `workflows.getDefinition` | unary | `filesystem:read` | web | Workflow definition files | Not ported | — |
| `workflows.resume` | unary | `orchestration:operate` | tern (scheduled), web, MCP: workflow | Workflow run rows and the workflow engine | Rust | #1180 |
| `workflows.saveDefinition` | unary | `terminal:operate` | web | Workflow definition files | Not ported | — |
| `workflows.subscribe` | stream | `orchestration:read` | tern (backend), web, MCP: workflow | Workflow run rows and the workflow engine | Rust | #1180 |

tern's server answers twenty-one workflow methods upstream has not, so they are not counted above: `workflows.start`, `workflows.plan`, `workflows.pause`, `workflows.setPinned`, `workflows.rename`, `workflows.delete`, `workflows.setStepAgents`, `workflows.retryWithAgents`, `workflows.history`, `workflows.withdraw`, `workflows.removeWorktree` and `workflows.subscribeRun`, and for the schedules that start workflows, or look for what on GitHub starts one, `workflows.subscribeTriggers`, `workflows.saveTrigger`, `workflows.setTriggerEnabled` and `workflows.deleteTrigger`, and for the [definitions](workflow-definitions.md) people and agents write `workflows.subscribeDefinitions`, `workflows.readDefinition`, `workflows.saveDraft`, `workflows.approveDefinition` and `workflows.removeDefinition`, which are not upstream's `workflows.getDefinition`, `workflows.saveDefinition` and `workflows.deleteDefinition`: those hold scripts. `workflows.subscribeRun` takes the place of `workflows.get`, and the snapshots of `workflows.subscribe` hold what `workflows.counts` streams. Of these, tern has calls for `workflows.start`, `workflows.plan`, `workflows.history` and `workflows.withdraw` (scheduled) and `workflows.subscribeRun` (backend), and the app does not use the first two yet. See [Workflows on the connection](server-orchestration.md#workflows-on-the-connection).

### Pull requests, issues and source control

| Method | Kind | Scope | Callers | State it reads and writes | Class | PR |
| :-- | :-- | :-- | :-- | :-- | :-- | :-- |
| `pullRequests.checks` | unary | `orchestration:read` | tern (backend), web, MCP: pullRequests | Reads checks through the source control provider and the server's credential; in-memory cache | Cutover | 12 (own mode: 12b, through the bridge) |
| `issueTrackers.bindProject` | unary | `settings:write` | web, MCP: issues | Issue trackers, their credentials and project bindings | Not ported | — |
| `issueTrackers.connect` | unary | `settings:write` | web, MCP: issues | Issue trackers, their credentials and project bindings | Not ported | — |
| `issueTrackers.list` | unary | `orchestration:read` | web, MCP: issues | Issue trackers, their credentials and project bindings | Not ported | — |
| `issues.candidates` | unary | `orchestration:read` | web, MCP: issues | Issue trackers, their credentials and project bindings | Not ported | — |
| `issues.comment` | unary | `source-control:write` | web, MCP: issues | Issue trackers, their credentials and project bindings | Not ported | — |
| `issues.comments` | unary | `orchestration:read` | web, MCP: issues | Issue trackers, their credentials and project bindings | Not ported | — |
| `issues.create` | unary | `source-control:write` | web, MCP: issues | Issue trackers, their credentials and project bindings | Not ported | — |
| `issues.detail` | unary | `orchestration:read` | web, MCP: issues (`read_issue`) | Reads the issue's body, latest comments and closing pull requests from GitHub. The MCP read requires a project repository match | Rust | #636, #576 (own mode, GitHub only) |
| `issues.linkedThreads` | unary | `orchestration:read` | web, MCP: issues | Issue trackers, their credentials and project bindings | Not ported | — |
| `issues.list` | unary | `orchestration:read` | web, MCP: issues (`list_issues`) | Searches configured GitHub repositories with the server's credential. The MCP listing reads one project | Rust | #636, #576 (own mode, GitHub only) |
| `issues.react` | unary | `source-control:write` | web, MCP: issues | Issue trackers, their credentials and project bindings | Not ported | — |
| `issues.setState` | unary | `source-control:write` | web, MCP: issues | Issue trackers, their credentials and project bindings | Not ported | — |
| `issues.templates` | unary | `orchestration:read` | web, MCP: issues | Issue trackers, their credentials and project bindings | Not ported | — |
| `issues.update` | unary | `source-control:write` | web, MCP: issues | Issue trackers, their credentials and project bindings | Not ported | — |
| `projectClone.cancel` | unary | `source-control:write` | web, MCP: project (`tern_project_clone`) | Clones a repository and writes a project | Not ported | — |
| `projectClone.retry` | unary | `source-control:write` | web, MCP: project (`tern_project_clone`) | Clones a repository and writes a project | Not ported | — |
| `projectClone.start` | unary | `source-control:write` | web, MCP: project (`tern_project_clone`) | Clones a repository and writes a project | Not ported | — |
| `pullRequests.activity` | unary | `orchestration:read` | web, MCP: pullRequests | Pull request service: source control provider, caches, viewed files and sync rows | Not ported | — |
| `pullRequests.changeBreakdown` | unary | `orchestration:read` | web, MCP: pullRequests | Pull request service: source control provider, caches, viewed files and sync rows | Not ported | — |
| `pullRequests.comment` | unary | `source-control:write` | web, MCP: pullRequests | Pull request service: source control provider, caches, viewed files and sync rows | Not ported | — |
| `pullRequests.detail` | unary | `orchestration:read` | web, MCP: pullRequests | Routes the pull request through its project's remote and reads its detail, checks and the viewer from GitHub, as the watch and sync reactors do (no writes) | Rust | #636 (own mode, GitHub only) |
| `pullRequests.diffFileContents` | unary | `orchestration:read` | web, MCP: pullRequests | Pull request service: source control provider, caches, viewed files and sync rows | Not ported | — |
| `pullRequests.filesViewed` | unary | `orchestration:read` | web, MCP: pullRequests | Pull request service: source control provider, caches, viewed files and sync rows | Not ported | — |
| `pullRequests.filterOptions` | unary | `orchestration:read` | web, MCP: pullRequests | Pull request service: source control provider, caches, viewed files and sync rows | Not ported | — |
| `pullRequests.generateReviewGuide` | unary | `orchestration:operate` | web, MCP: pullRequests | Pull request service: source control provider, caches, viewed files and sync rows | Not ported | — |
| `pullRequests.invalidate` | unary | `orchestration:read` | web, MCP: pullRequests | Pull request service: source control provider, caches, viewed files and sync rows | Not ported | — |
| `pullRequests.labelCandidates` | unary | `orchestration:read` | web, MCP: pullRequests | Pull request service: source control provider, caches, viewed files and sync rows | Not ported | — |
| `pullRequests.linkedThreads` | unary | `orchestration:read` | web, MCP: pullRequests | Pull request service: source control provider, caches, viewed files and sync rows | Not ported | — |
| `pullRequests.list` | unary | `orchestration:read` | web, MCP: pullRequests | Reads every project's GitHub remote and searches each host's repositories with the server's credential, a hundred to a search (no writes) | Rust | #636 (own mode, GitHub only) |
| `pullRequests.listStats` | unary | `orchestration:read` | web, MCP: pullRequests | Routes each pull request through its project's remote and reads its line counts from GitHub, fifty to a query (no writes) | Rust | #636 (own mode, GitHub only) |
| `pullRequests.preview` | unary | `orchestration:read` | web, MCP: pullRequests | Pull request service: source control provider, caches, viewed files and sync rows | Not ported | — |
| `pullRequests.replyToThread` | unary | `source-control:write` | web, MCP: pullRequests | Pull request service: source control provider, caches, viewed files and sync rows | Not ported | — |
| `pullRequests.reportState` | unary | `orchestration:read` | web, MCP: pullRequests | Pull request service: source control provider, caches, viewed files and sync rows | Not ported | — |
| `pullRequests.requestReviewers` | unary | `source-control:write` | web, MCP: pullRequests | Pull request service: source control provider, caches, viewed files and sync rows | Not ported | — |
| `pullRequests.reviewGuide` | unary | `orchestration:read` | web, MCP: pullRequests | Pull request service: source control provider, caches, viewed files and sync rows | Not ported | — |
| `pullRequests.reviewerCandidates` | unary | `orchestration:read` | web, MCP: pullRequests | Pull request service: source control provider, caches, viewed files and sync rows | Not ported | — |
| `pullRequests.routing` | unary | `orchestration:read` | web, MCP: pullRequests | Pull request service: source control provider, caches, viewed files and sync rows | Not ported | — |
| `pullRequests.routingIdentity` | unary | `orchestration:read` | web, MCP: pullRequests | Pull request service: source control provider, caches, viewed files and sync rows | Not ported | — |
| `pullRequests.runAction` | unary | `source-control:write` | web, MCP: pullRequests | Pull request service: source control provider, caches, viewed files and sync rows | Not ported | — |
| `pullRequests.setFilesViewed` | unary | `source-control:write` | web, MCP: pullRequests | Pull request service: source control provider, caches, viewed files and sync rows | Not ported | — |
| `pullRequests.setLabels` | unary | `source-control:write` | web, MCP: pullRequests | Pull request service: source control provider, caches, viewed files and sync rows | Not ported | — |
| `pullRequests.setReaction` | unary | `source-control:write` | web, MCP: pullRequests | Pull request service: source control provider, caches, viewed files and sync rows | Not ported | — |
| `pullRequests.setThreadResolution` | unary | `source-control:write` | web, MCP: pullRequests | Pull request service: source control provider, caches, viewed files and sync rows | Not ported | — |
| `pullRequests.stack` | unary | `orchestration:read` | web, MCP: pullRequests | Pull request service: source control provider, caches, viewed files and sync rows | Not ported | — |
| `pullRequests.submitReview` | unary | `source-control:write` | web, MCP: pullRequests | Pull request service: source control provider, caches, viewed files and sync rows | Not ported | — |
| `pullRequests.subscribeLinkedThreadRefreshes` | stream | `orchestration:read` | web, MCP: pullRequests | Pull request service: source control provider, caches, viewed files and sync rows | Not ported | — |
| `pullRequests.subscribeRefreshes` | stream | `orchestration:read` | web, MCP: pullRequests | Pull request service: source control provider, caches, viewed files and sync rows | Not ported | — |
| `pullRequests.summary` | unary | `orchestration:read` | web, MCP: pullRequests | Pull request service: source control provider, caches, viewed files and sync rows | Not ported | — |
| `pullRequests.threadComments` | unary | `orchestration:read` | web, MCP: pullRequests | Pull request service: source control provider, caches, viewed files and sync rows | Not ported | — |
| `pullRequests.update` | unary | `source-control:write` | web, MCP: pullRequests | Pull request service: source control provider, caches, viewed files and sync rows | Not ported | — |
| `pullRequests.updateComment` | unary | `source-control:write` | web, MCP: pullRequests | Pull request service: source control provider, caches, viewed files and sync rows | Not ported | — |
| `sourceControl.appAccess` | unary | `orchestration:read` | web | Source control provider and the server's credential | Not ported | — |
| `sourceControl.cloneRepository` | unary | `source-control:write` | none | Source control provider and the server's credential | Not ported | — |
| `sourceControl.lookupRepository` | unary | `orchestration:read` | web | Source control provider and the server's credential | Not ported | — |
| `sourceControl.publishRepository` | unary | `source-control:write` | web | Source control provider and the server's credential | Not ported | — |
| `sourceControl.signInCancel` | unary | `settings:write` | web | Source control provider and the server's credential | Not ported | — |
| `sourceControl.signInStart` | unary | `settings:write` | web | Source control provider and the server's credential | Not ported | — |
| `sourceControl.signInWait` | unary | `settings:write` | web | Source control provider and the server's credential | Not ported | — |
| `sourceControl.star` | unary | `source-control:write` | tern (app), web | Stars a repository with the server's GitHub credential | Rust | — |
| `sourceControl.starred` | unary | `orchestration:read` | tern (app), web | Reads whether the server's GitHub account starred a repository | Rust | — |
| `subscribeProjectClones` | stream | `orchestration:read` | web, MCP: project (`tern_project_clone`) | Clones a repository and writes a project | Not ported | — |

### Peer links and sharing

| Method | Kind | Scope | Callers | State it reads and writes | Class | PR |
| :-- | :-- | :-- | :-- | :-- | :-- | :-- |
| `guestShare.create` | unary | `access:write` † | web | Writes a guest share and its credential | Not ported | — |
| `peerLinks.answerRequest` | unary | `access:write` | web, MCP: orchestrator (`tern_environment_link`) | Peer link rows and other environments' threads | Not ported | — |
| `peerLinks.link` | unary | `access:write` | web, MCP: orchestrator (`tern_environment_link`) | Peer link rows and other environments' threads | Not ported | — |
| `peerLinks.list` | unary | `access:read` | web, MCP: orchestrator (`tern_environment_link`) | Peer link rows and other environments' threads | Not ported | — |
| `peerLinks.names` | unary | `orchestration:read` | web, MCP: orchestrator (`tern_environment_link`) | Peer link rows and other environments' threads | Not ported | — |
| `peerLinks.pairClient` | unary | `access:write` | web, MCP: orchestrator (`tern_environment_link`) | Peer link rows and other environments' threads | Not ported | — |
| `peerLinks.pairLink` | unary | `access:write` † | web, MCP: orchestrator (`tern_environment_link`) | Peer link rows and other environments' threads | Not ported | — |
| `peerLinks.subscribeThread` | stream | `orchestration:read` | web, MCP: orchestrator (`tern_environment_link`) | Peer link rows and other environments' threads | Not ported | — |
| `peerLinks.threadHistoryPage` | unary | `orchestration:read` | web, MCP: orchestrator (`tern_environment_link`) | Peer link rows and other environments' threads | Not ported | — |
| `peerLinks.threadItem` | unary | `orchestration:read` | web, MCP: orchestrator (`tern_environment_link`) | Peer link rows and other environments' threads | Not ported | — |
| `peerLinks.unlink` | unary | `access:write` | web, MCP: orchestrator (`tern_environment_link`) | Peer link rows and other environments' threads | Not ported | — |
