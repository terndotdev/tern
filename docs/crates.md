# Crates

tern is built from micro features (µFeatures), as large iOS apps are with Tuist and as Toss describes it. A change rebuilds and tests only the crate it touches and the crates above it, and a feature builds, tests and runs on its own. This page holds the layers, the rules, each crate and the graph between them, what stays where it is and why, and the record of the fifteen stages that split the app and `tern-core` into these crates, each stage's PR named with its timings below, and the server's own crates with the six steps that split them. Change it when a crate is added, renamed or moved.

## Layers

Four layers. Dependencies point down only, and a lower layer never knows an upper one.

| Layer | Crates | Holds |
| --- | --- | --- |
| **App** | `tern` | The composition root: the window, the workspace shell, the settings page frame, prefs, menus and the key map. It wires each feature's implementation into the interfaces other features use. |
| **Feature** | `tern-<feature>`, `tern-<feature>-view`, `tern-<feature>-interface` | One feature each: its logic, its views, its strings, its fakes and its example. |
| **Core** | `tern-core`, `tern-backend`, `tern-command-output` | The connection with a generic call and subscribe, the shell state, and the small types several features share. A shared type that changes often, such as command output, gets a Core crate of its own. |
| **Foundation** | `tern-protocol`, `tern-l10n`, `tern-ui` | Wire types; the locale and the text framework; the design system. |

The server's crates, `tern-server` and the `tern-server-<area>` crates under it, sit outside these layers. They may use only each other and `tern-protocol`, nothing else uses them, and inside they have tiers of their own (see The server's crates).

Third-party crates tern patches sit outside them too. They live on branches of tern's forks under [terndotdev](https://github.com/terndotdev), and `[patch.crates-io]` puts them in place of the registry's by commit: `markdown` is markdown-rs with CJK-friendly emphasis (branch `tern/1.0.0` of `terndotdev/markdown-rs`), and GPUI Kit's crates carry upstream's option to turn off the tooltip move transition, backported, the title bar's leading and trailing regions, and a fix to the editor's search field for input methods (branch `tern/v0.11.0-find-composition` of `terndotdev/gpui-kit`). Each fork's `TERN.md` says what changed and how to update it.

## Rules

1. **Foundation knows no feature.** `tern-ui` is a design system: theme, controls, icons, surfaces, and the GPUI side of the text framework. `tern-l10n` is the GPUI-free side: `Locale` and choosing a table by it. Neither holds a feature's strings or types.
2. **Core stays small and stable.** The connection, the shell and shared state only. A type moves down into Core only when two features need it, such as git's `Tone`. A shared module that still changes often goes into a Core crate of its own that depends on nothing above Foundation, such as `tern-command-output`, so an edit to it rebuilds only the crates that use it, not everything above `tern-core`.
3. **Strings live with their features.** Each feature owns its English and Korean strings (see Text), so editing a device string rebuilds only the device crates and the app. `docs/l10n.md` still governs how they read, and every translation moves as it is.
4. **Features use each other only through interface crates.** `tern-<feature>-interface` holds the traits, actions and small types other features call. It exists only when another feature needs it; a leaf has none.
5. **Each feature has a logic crate and a view crate.** `tern-<feature>` is GPUI-free, so `cargo test -p tern-<feature>` links no GPUI. `tern-<feature>-view` holds its GPUI views and depends only on `tern-ui`, its own logic, Core, and other features' interfaces.
6. **Each feature has fakes and, where it can run alone, an example.** Fakes sit behind a `testing` cargo feature of the crate they fake. A view crate that can run alone has `examples/` that open its view on fakes or on a scratch server, such as `cargo run -p tern-git-view --example changes`.
7. **The app only composes.** It holds no feature logic or feature view. The views that read the workspace's state are the exception until the workspace hands each feature its state (see What stays).
8. **No cycles and no sibling implementation edges.** `scripts/check-layers.py` enforces the layer order and rules 1, 4 and 5 in CI, and keeps each crate within a size budget ([Budgets](#budgets)) and its integration tests in one binary ([Integration tests](#integration-tests)).
9. **`serde_json` has one feature set.** The root `[workspace.dependencies]` turns on `float_roundtrip`, `preserve_order` and `raw_value` for every crate, client and server alike, and a crate takes it with `serde_json.workspace = true` and no `features`. Cargo unifies features per build, so a crate that asked for its own would give the crates beside it a different `serde_json::Map` depending on the command: GPUI turns on `preserve_order` for the app, but `cargo test -p tern-protocol` alone used to sort keys. With one set, objects keep the order they came in everywhere, as upstream's JavaScript does, and switching between `-p` and `--workspace` builds does not compile `serde_json` and everything above it again.

## A feature's parts in Rust

µFeatures give each feature five parts: interface, implementation, testing, tests and example. In Rust each part need not be a crate, and every crate costs its own metadata, link and scheduling. So:

- **Interface**: a crate only when another feature needs it. Traits and actions defined in the logic or view crate would make callers depend on the implementation.
- **Implementation**: two crates, logic and view. One crate with a `view` cargo feature would save a crate, but cargo refuses it as soon as a crate between the two uses the logic, and the logic's tests would link GPUI whenever the workspace builds.
- **Testing**: a `testing` cargo feature, not a crate. Other crates turn it on in `[dev-dependencies]`.
- **Tests**: `#[cfg(test)]` modules in each crate, as today. Integration tests are one binary per crate ([Integration tests](#integration-tests)). Fixtures recorded from a real server stay in `crates/protocol/tests/fixtures`.
- **Example**: `examples/` in the view crate.

## Text

`tern-l10n` holds `Locale` and `pick(locale, &EN, &KO)`, which chooses a table by it. `tern-ui` adds the GPUI side in its `text` module: `locale(cx)` and `pick(cx, &EN, &KO)`. The app keeps `text::ChosenLocale` in step with the chosen language (`prefs::install`) and sets `text::SystemLocale` at launch. A feature's strings are its own table:

```rust
// crates/devices-view/src/text.rs
pub struct Text { pub tab: &'static str, /* … */ }
static EN: Text = Text { tab: "Devices", /* … */ };
static KO: Text = Text { tab: "기기", /* … */ };
pub fn t(cx: &App) -> &'static Text { tern_ui::text::pick(cx, &EN, &KO) }
```

GPUI-free logic that writes text takes a `Locale`, as `timestamps` and `snooze` do. `tern-ui` keeps only the words its own controls draw, and holds no table of its own. A word two features show is kept in each, or in the interface of the feature it belongs to. Each feature's view crate has its table in `src/text.rs`: devices, terminal, Git, Docker, the scheduled tasks, the providers, the servers, the sidebar, the composer, the conversation, search, the notifications, the work board and the Usage page. The views the app still draws (the menu bar, the settings page and its shortcuts, the model picker, the thread panel and the dialogs) have theirs in `crates/app/src/l10n.rs`, which moved there from `tern-ui` in stage 15.

## Crates

A crate's name says what it does without its layer's context: on 2026-12-02 `tern-files` became `tern-explorer` (the Files tab's file explorer), `tern-servers` became `tern-connections` (the servers tern connects to, apart from `tern-server`), `tern-text` became `tern-l10n` (the languages tern speaks), and `tern-board` became `tern-work-board`, each with its `-view` crate. The stages below use the names of today.

| Crate | Layer | Holds |
| --- | --- | --- |
| `tern` (`crates/app`) | App | The GPUI app: the window, the workspace, the settings page, prefs, the menus, the key map and its bindings (`keybindings`), and the views that still read the workspace's state (see What stays), with their text (`l10n.rs`). |
| `tern-devices` | Feature, logic | Device hub state, simulator frames and upstream's device shapes, the controls rail's and the tools' rules, what the tools read from the hub (`hub`), the floating player, Xcode lookup, Mac app mirroring (`mac_app`: the windows offered, the recent apps, keeping an app light, building an Xcode project's Mac app, the permissions, the zoom, the input, and what an agent's request turns into in `agent`), the device calls, and the device stream with its video decoder. Fakes behind `testing`. |
| `tern-devices-view` | Feature, view | The device tab, its setup, the device's screen, controls rail and tools, the Xcode setting, the Mac app tab with its picker, build log and rail, the pop-out window, and the device text. Example `device_list`. |
| `tern-terminal` | Feature, logic | The thread's terminals, the emulator, and the terminal streams and calls (`server.rs`). Fakes behind `testing`. |
| `tern-terminal-view` | Feature, view | A terminal's screen, the drawer's height and edge, the terminal commands and key context, and the terminal text. Example `terminal`. |
| `tern-preview` | Feature, logic | The browser tab's logic, GPUI-free: what the address bar opens (`address`), which pages a tab may load (`navigation`), why a page did not load, the find bar's script, the local servers and their calls (`discovery`, `servers`), what agents ask of a tab and the script that reads the page for them (`automation`), and the tab's `Session` over the platform's web view, whose boundary (`host`: `WebView`, `HostEvent`) every platform implements. A fake web view behind `testing`. |
| `tern-preview-view` | Feature, view | The browser tab: its top row, find bar, local servers and the page that did not load, what agents do in it (`panel/automation`), the size and appearance they give it (`panel/viewport`), the page's dialogs (`panel/dialog`), the platform's web view (`host`: macOS's `WKWebView` as a GPUI `NativeView`, Linux's offscreen WebKitGTK view composited by GPUI on Wayland and X11, and a stand-in elsewhere), the page's editing keys, and the browser text. Example `browser`. |
| `tern-git` | Feature, logic | The Git logic and the `git` CLI runner the stashes use. A thread's recorded changes behind `testing`. |
| `tern-git-view` | Feature, view | The Changes and Pull Request tabs, the Git action and stash dialogs, checking a pull request out, and the Git text. Example `changes`. |
| `tern-docker` | Feature, logic | The Docker logic and the `docker` CLI runner (`cli.rs`). A fake runtime with recorded containers behind `testing`. |
| `tern-docker-view` | Feature, view | The Docker tab, the docker CLI setting it reads, and the Docker text. Example `containers`. |
| `tern-scheduled` | Feature, logic | Scheduled tasks' schedules in words, their next runs, and the calls that change a task. Fake tasks behind `testing`. |
| `tern-scheduled-view` | Feature, view | The scheduled tasks settings section, its form, and their text. Example `scheduled_tasks`. |
| `tern-providers` | Feature, logic | The models and the model picker's lists, the AI services settings, usage limits, the Claude Code CLI's sign-in and the Claude accounts, adding an account to an agent, and choosing the Claude account to switch to. Fake providers and accounts behind `testing`. |
| `tern-providers-view` | Feature, view | The AI services settings with the Claude accounts card, the account switch a usage limit offers, a provider's usage marks and window rows, account emails masked until the cursor is over them (`email`), and the providers' text. Example `providers`. |
| `tern-providers-interface` | Feature, interface | `ModelChoice` and `modes`, which the scheduled tasks and the composer offer, and `provider_status`, which the composer checks. |
| `tern-composer` | Feature, logic | Drafts, attachments, the `@` `/` `$` menu, how a message goes to a run under way (`dispatch`), starting a new thread, moving a thread to another project (`relocate`), and the commands the composer sends. |
| `tern-composer-view` | Feature, view | What the composer takes in to attach (`intake`), the chips in its text, its menu's catalog, and the composer's text. Example `chips`. |
| `tern-conversation` | Feature, logic | The open thread's state as its stream builds it (`Thread`), the timeline and work log, messages, which context links in a user message show as chips (`message_context`), the messages sent and not yet echoed (`outbox`), tool output, MCP notices and sign-ins, Markdown, rewinds, questions, the context meter, the message rail, the image viewer's zoom, links to files with their menu, where a file a link names opens and reading one from this Mac (`file_open`), which files the file panel draws as a picture (`file_preview`), the last change the agent made to its folder (`folder_changes`), and the commands the conversation sends. |
| `tern-conversation-view` | Feature, view | The images the conversation shows and their menu, the chips in a sent message's text (`message_chips`), the image viewer, code blocks, the file panel with its SVG preview, the notice that a file could not open, and the conversation's text. They reach the thread view through `images::ImageHost`. Example `images`. |
| `tern-conversation-interface` | Feature, interface | A message waiting for the run under way (`QueuedMessage`), who sent a message (`Attribution`, `Sender`) and the attachments a message carries, which the composer's commands take. |
| `tern-connections` | Feature, logic | The servers tern follows, pairing with a server on another machine, `tern-server`, which tern runs as this Mac's server (`front`, `local_server`), the Node it runs the agents with (`node`), a server's folders, the project changes, and the saved servers with their tokens in the Keychain (`saved`). |
| `tern-connections-view` | Feature, view | The connect form and its card for this Mac's server (`local`), the route each server's backend dials and the server tern runs (`front`), the folder browser, the window's presence, and the servers' text, over the workspace's `host::Host`. Example `connect`. |
| `tern-sidebar` | Feature, logic | The sidebar's list, its groups and order, pins, snoozes, settles and their undo, the archive, the picked threads and what an action on them takes, the read marks, title regeneration, visits, what a thread's hover card lists (`hover_card`), the message search and the commands the sidebar sends. A fake server's threads behind `testing`. |
| `tern-sidebar-view` | Feature, view | A thread's card in the sidebar, its project badge and status, the shelf headings, a thread's hover card (`hover_card`), which the app also hands the work board, and the sidebar's text. Example `cards`. |
| `tern-sidebar-interface` | Feature, interface | The actions that open the threads the sidebar lists first, whose shortcuts the command palette shows. |
| `tern-search` | Feature, logic | The command palette's ranking of commands, threads and projects, and the text search of a thread's folder. A fake project's files behind `testing`. |
| `tern-search-view` | Feature, view | The command palette and the file picker over the workspace's `palette::Host`, the Search tab, and search's text. Example `search`. |
| `tern-explorer` | Feature, logic | The Files tab's tree of a thread's folder: listing it a folder at a time, its order, the folders it opens and remembers, its search, its keys, the crumbs of the file it shows (`location`), and the files' icons (`icons`). A fake project behind `testing`. |
| `tern-explorer-view` | Feature, view | The Files tab: its tree, the rows' menu, the crumbs and their folder menus, the files' icons, and the Files text. Example `files`. |
| `tern-notifications` | Feature, logic | Which thread changes notify, how (the notification mode and where the user is), the Dock badge's count, and the muted threads' file. |
| `tern-notifications-view` | Feature, view | The macOS notifications, their sounds and permission, the Dock badge, the muted threads the window reads and changes, the setting the app keeps in step, and the notifications' text. |
| `tern-work-board` | Feature, logic | The work board: where each thread of a project stands (`work`), the open GitHub issues of its repository matched to threads and grouped by milestone (`issues`), when to read them (`read`), the wide board's counts (`summary`), and where the wide board shows (`spot`). Fake threads and issues behind `testing`, and in a debug build. |
| `tern-work-board-view` | Feature, view | The wide work board a right panel tab, a floating card or a window shows (`panel`), the marks its rows share, and its text. Example `panel`. |
| `tern-listings` | Feature, logic | The workspace's Pull Requests and Issues pages without their views: the search box's qualifiers (`query`), the pull requests' order and groups with their sizes read later (`pulls`), the issues' pages and groups (`issues`), when a read is current and what a failed one says (`read`), and the threads a row links (`links`). Fake pull requests, issues and threads behind `testing`, and in a debug build. |
| `tern-listings-view` | Feature, view | The workspace's Pull Requests and Issues pages (`pulls_page`, `issues_page`) with their search, menus, rows and an item's detail beside them (`pull_detail`, `issue_detail`), the key context and `ClosePage` Esc sends, the functions the app hands them (`host::Host`), and the pages' text. Example `pages`. |
| `tern-usage` | Feature, logic | The Usage page without its views: the periods and the window each asks `server.getUsageSummary` for (`period`), the providers' names, colors and order and the provider picker (`providers`), what an answer sums to for the providers shown (`summary`), the chart's scale and curves (`chart`), how tokens, shares, days and hours read (`format`), which read lands and what the page draws in each state (`read`), the servers the page reads at once with their statuses and which are picked (`servers`), and several servers' answers summed with each transcript folder counted once (`merge`). A made-up answer behind `testing`, and in a debug build. |
| `tern-usage-view` | Feature, view | The Usage page over the whole window (`page`, `overlay`) with its pickers, totals, chart (`chart`), share bar and tables, the key context, `ClosePage` and the period actions, the functions the app hands it (`host::Host`), and its text. Example `usage`. |
| `tern-core` | Core | The connection to a server and the shell state kept from it, ported from `upstream/packages/client-runtime`, and the small types and commands several features share. |
| `tern-backend` | Core | Runs the connection off the UI thread, with a generic call and subscribe a feature sends its own calls and streams through, and work on the connection at its start (`on_connect`) or at once (`with_connection`). It dials where its `Route` leads, at the server's address or at the server tern runs on this Mac, and moves the connection when the route changes. |
| `tern-command-output` | Core | Command output, which the conversation and the Docker tab both show: the ANSI parsing and the styled lines, with GPUI highlights behind its `view` feature. |
| `tern-protocol` | Foundation | Wire types shared by client and server, ported from `upstream/packages/contracts`, and their schema as text (`schema/`, [CI](ci.md#the-wire-schema)). |
| `tern-l10n` | Foundation | The languages tern speaks (`Locale`) and picking a table of text by them. |
| `tern-ui` | Foundation | The design system: theme, controls, icons, surfaces, the hover card and its timing (`hover_card`), the find bar the Changes tab and the terminal share (`find_bar`), and the language a window shows (`text.rs`). |
| `tern-server` | Server, app | The Rust port of `upstream/apps/server` (`docs/server.md`): the binary and `Own`, over the server's other crates. |
| `tern-server-scheduled` | Server, feature | Scheduled tasks in own mode: subscribe, upsert, setEnabled, delete and runNow, and the runner that starts due tasks. |
| `tern-server-projects` | Server, feature | `projects.mutate`, which deletes a project's threads, and the folders a project works in (`folders`). |
| `tern-server-acp-adapter` | Server, feature | The generic ACP adapter (step 18k): its sessions, the tool calls they show and the `acpRegistry` instances it runs, with the drivers the server lends it (`AcpHost::drivers`), the check of a local agent (`probe`) and the MCP subcommands agents run (`mcp_bridge`). |
| `tern-server-acp-antigravity` | Server, feature | Antigravity on the ACP adapter (step 18k): its flavor and the driver that gives it (`driver`), what it makes of agy's messages and of the files agy keeps, and the profile, sign-in and setup the provider registry runs around it. |
| `tern-server-codex` | Server, feature | The Codex app-server client, session and thread lifecycle, turn and tool projection, managed installer and private token broker (step 18l). |
| `tern-server-claude` | Server, feature | Claude's adapter (step 18n): the pipe to the Claude agent SDK's Node program (`bridge/src/claude`), what a query starts with, and the adapter (`adapter`) that, as the step goes on, maps what upstream's `ClaudeAdapterV2.ts` makes of the SDK's messages. |
| `tern-server-providers` | Server, feature | The provider registry (step 18o): each provider instance's status, models and usage limits on their schedule, sign-in, installation, the model manifest and the client activity leases that gate background checks, with the Claude, Codex, Antigravity and local ACP drivers. Text generation's routing (step 18p-1) chooses the instance that writes a text and prepares or runs it. `tern-server`'s `own/providers.rs` serves the provider RPCs over it. |
| `tern-server-usage` | Server, feature | Token usage for `server.getUsageSummary`: Claude's and Codex's transcripts read into records, several at a time (`parallel`) and from where the last read stopped when a file only grew (`transcript`, `claude`, `codex`), and kept on disk in the server's state folder so a restart reads only what changed (`cache`), Antigravity's conversation databases with each call counted once across them (`antigravity`), the folders the provider instances name and the ones still waiting for the user's leave (`sources`), and the records summed by day or hour, provider, model and folder (`aggregate`, `service`). `tern-server`'s `own/usage.rs` answers the RPC over it. |
| `tern-server-terminals` | Server, feature | Terminal sessions, PTY manager, history store, port discovery (`subscribeDiscoveredLocalServers`, `preview.stopLocalServer`), and project setup/settle scripts (`run_script`). |
| `tern-server-threads` | Server, feature | Threads and turns in own mode: thread commands, their effects, launches and settlement (`threads`), and turns from a user's message to the settled run, with steering, forks, rollback and recovery (`turns`). |
| `tern-server-vcs` | Server, feature | Git in own mode (refs, status, checkout and the `git` runner), a launch's worktrees (`worktrees`), GitHub source control reads (`source_control`), and pull request sync and watch decisions (`pull_requests`). |
| `tern-server-mcp` | Server, feature | Streamable HTTP, MCP session credentials and provider MCP configuration. |
| `tern-server-agent-tools` | Server, feature | MCP tool catalog and native handlers for threads, projects, pull requests, devices, the Mac app tab (tern's own tools in `fixtures/mac-app-tools.json`) and the panel's browser tabs, which it reaches through the tern app (`preview`), and pages agents wrote, which the app draws for the agent or shows in the conversation (`html`). |
| `tern-server-devices` | Server, feature | Device hosts, sessions and state, the hub proxy, and the Mac app tab's window as agents and clients reach it through the tern app on this Mac (`mac_app`: what it shares, the requests it answers, and how long they wait). |
| `tern-server-assets` | Server, feature | Uploads and their route, asset URLs and the asset route, claiming a message's uploads for its thread, and office/RTF/EPUB/notebook document text extraction (`document`). |
| `tern-server-auth` | Server, feature | The credential a socket or request carries and DPoP, own mode's sessions, pairing links and tickets with the auth routes' answers (`access`), and the scope each RPC needs (`scopes`). |
| `tern-server-command-output` | Server, feature | `subscribeCommandOutput` and the terminal emulation it renders a command's output with. |
| `tern-server-projection` | Server, feature | The read model: the shell and its stream, thread search, turn items, repository identity and the project enrichment, the shell's RPCs (`shell_reads`), a thread's reads (`reads`), the V1 transcript import (`legacy`), a message's composer context (`composer_context`) and the thread row (`thread`). |
| `tern-server-store` | Server, core | What the server keeps on disk: own mode's database, the snapshot the reads take, its baseline and migration ledger, the owner lock, the maintenance in the background with the purge of swept and deleted threads, the secret store and the settings file. |
| `tern-server-wire` | Server, core | The Effect RPC envelope on `/ws`, Effect Schema, Base64Url, an RPC's answer, and JavaScript's time, URI and terminal-text rules, as upstream writes them, and the body of an HTTP answer. |
| `tern-server-files` | Server, core | The stateless reads of the disk: host resources, browsing, project file reads and search, and a folder's Git refs; and the folder copy the server's repairs of a copied database use. |
| `tern-server-bridge` | Server, core | The JSON-RPC codec, peer and Node process handling that the Claude SDK pipe, Codex's app-server client and the ACP client use. It keeps the provider bridge's name. |
| `tern-server-provider` | Server, core | The adapter seam: the provider adapter and session runtime traits, their events and errors, the id allocator (from `tern-server-ids`), the runtime request flow, how tool calls read (`tool_activity`, `tern_mcp_tools`, `tool_output`, `text_diff` and the rest), provider failures (`failure`), the notice of finished background work (`notification`), upstream's tagged adapter errors and the entities' schemas every Rust adapter reports with (`adapter_error`, `schema`), an instance's environment (`instance_environment`), and the instance-to-adapter registry, whose adapter for a driver tern does not run refuses every operation. |
| `tern-server-acp-core` | Server, core | What every ACP agent runs on (step 18k): the agent's process and the JSON-RPC connection on its stdio (`rpc`), the handshake, the client policy, the session model and runtime, and the traits a driver implements for the adapter (`flavor`). |
| `tern-server-ids` | Server, core | The ids the server and its adapters write, as upstream's `IdAllocator` makes them. |

Every logic, interface and Core crate is GPUI-free, so its tests link no window.

## Graph

![The crates by layer](crates.svg)

`docs/crates.svg` is drawn from `cargo metadata` and the layer tags by `python3 scripts/crate-graph.py > docs/crates.svg`; run it again when an edge changes. Every crate may use `tern-protocol` and `tern-l10n`, a feature crate `tern-core`, a view crate `tern-ui` and a server crate `tern-server-wire`, the app uses every crate but the server's, and `tern-server` every server crate. The picture and this table leave those edges out; a dev-dependency is marked (dev).

| Layer | Crate | Other workspace crates it uses |
| --- | --- | --- |
| App | `tern` | every crate below but `tern-server` |
| Feature | `tern-scheduled` | `tern-backend` |
| | `tern-scheduled-view` | `tern-scheduled`, `tern-providers-interface`, `tern-backend` |
| | `tern-providers` | `tern-providers-interface` |
| | `tern-providers-view` | `tern-providers`, `tern-providers-interface`, `tern-backend` |
| | `tern-providers-interface` | |
| | `tern-composer` | `tern-providers-interface`, `tern-conversation-interface` |
| | `tern-composer-view` | `tern-composer` |
| | `tern-conversation` | `tern-conversation-interface` |
| | `tern-conversation-view` | `tern-conversation` |
| | `tern-conversation-interface` | |
| | `tern-git` | `tern-conversation` (dev) |
| | `tern-git-view` | `tern-git`, `tern-backend` |
| | `tern-docker` | `tern-command-output` |
| | `tern-docker-view` | `tern-docker`, `tern-command-output` |
| | `tern-terminal` | `tern-backend` |
| | `tern-terminal-view` | `tern-terminal`, `tern-backend` |
| | `tern-preview` | `tern-backend` |
| | `tern-preview-view` | `tern-preview`, `tern-backend` |
| | `tern-devices` | `tern-backend` |
| | `tern-devices-view` | `tern-devices`, `tern-backend` |
| | `tern-connections` | |
| | `tern-connections-view` | `tern-connections`, `tern-backend` |
| | `tern-explorer` | |
| | `tern-explorer-view` | `tern-explorer` |
| | `tern-notifications` | |
| | `tern-notifications-view` | `tern-notifications` |
| | `tern-work-board` | |
| | `tern-work-board-view` | `tern-work-board` |
| | `tern-listings` | |
| | `tern-listings-view` | `tern-listings`, `tern-backend` |
| | `tern-usage` | |
| | `tern-usage-view` | `tern-usage`, `tern-backend` |
| | `tern-search` | |
| | `tern-search-view` | `tern-search`, `tern-sidebar-interface`, `tern-backend`, `tern-sidebar` (dev) |
| | `tern-sidebar` | |
| | `tern-sidebar-view` | `tern-sidebar` |
| | `tern-sidebar-interface` | |
| Core | `tern-core` | |
| | `tern-backend` | `tern-core` |
| | `tern-command-output` | |
| Foundation | `tern-protocol` | |
| | `tern-l10n` | |
| | `tern-ui` | |
| Server | `tern-server` | every server crate below |
| | `tern-server-scheduled` | `tern-server-store`, `tern-server-threads`, `tern-server-projects`, `tern-server-mcp`, `tern-server-projection` |
| | `tern-server-projects` | `tern-server-files`, `tern-server-store`, `tern-server-projection`, `tern-server-assets`, `tern-server-threads`, `tern-server-vcs` (dev) |
| | `tern-server-threads` | `tern-server-bridge`, `tern-server-provider`, `tern-server-store`, `tern-server-projection`, `tern-server-assets`, `tern-server-mcp`, `tern-server-vcs`, `tern-server-terminals`, `tern-server-text-generation` |
| | `tern-server-text-generation` | `tern-server-store`, `tern-server-assets` |
| | `tern-server-vcs` | `tern-server-files`, `tern-server-store`, `tern-server-projection`, `tern-server-ids`, `tern-server-text-generation` |
| | `tern-server-mcp` | `tern-server-store` |
| | `tern-server-agent-tools` | `tern-server-mcp`, `tern-server-threads`, `tern-server-projection`, `tern-server-vcs`, `tern-server-files`, `tern-server-assets`, `tern-server-devices`, `tern-server-scheduled` |
| | `tern-server-assets` | `tern-server-files`, `tern-server-store` |
| | `tern-server-auth` | `tern-server-files`, `tern-server-store` |
| | `tern-server-command-output` | `tern-server-store` |
| | `tern-server-projection` | `tern-server-files`, `tern-server-store` |
| | `tern-server-acp-adapter` | `tern-server-acp-core`, `tern-server-bridge`, `tern-server-provider`, `tern-server-acp-antigravity` (dev) |
| | `tern-server-acp-antigravity` | `tern-server-acp-core`, `tern-server-provider` |
| | `tern-server-claude` | `tern-server-bridge`, `tern-server-files`, `tern-server-provider`, `tern-server-wire` |
| | `tern-server-codex` | `tern-server-bridge`, `tern-server-provider`, `tern-server-store`, `tern-server-wire` |
| | `tern-server-providers` | `tern-server-acp-adapter`, `tern-server-acp-antigravity`, `tern-server-acp-core`, `tern-server-bridge`, `tern-server-claude`, `tern-server-codex`, `tern-server-provider`, `tern-server-store`, `tern-server-text-generation`, `tern-server-wire` |
| | `tern-server-usage` | `tern-server-provider` |
| | `tern-server-store` | |
| | `tern-server-wire` | |
| | `tern-server-files` | |
| | `tern-server-bridge` | |
| | `tern-server-provider` | `tern-server-bridge`, `tern-server-ids` |
| | `tern-server-acp-core` | `tern-server-bridge`, `tern-server-provider` |
| | `tern-server-ids` | |

Not every feature crate uses `tern-core`: `tern-composer-view`, `tern-devices-view`, `tern-terminal-view`, `tern-preview-view`, `tern-notifications-view`, `tern-work-board-view` and the interfaces do without it.

## What stays, and why

The stages moved what the rules asked for and left the rest where a move would have changed behavior or broken a rule. One line each:

- **`tern-core::command`** keeps `new_id`, which every feature's commands use, and the commands two features send: `respond_to_approval` (the approvals and the composer), `answer_questions` and `continue_run` (the conversation and the account switch), and `rename_thread` and `delete_thread` (the dialogs the sidebar and the title bar open).
- **`tern-core::menus`** keeps `thread_folder`, which the terminals, Git, search, the right panel and the thread menus read through the workspace, and `relative_path` and `path_at_line`, which the conversation's image menu and the Search tab both copy with.
- **`tern-core::timestamps`, `tone`, `cli`, `file_picker` and `text_find`** are each used by two features or more (rule 2): `Ago` by the sidebar and the stash list, `Tone` by Git and Docker, the CLI checks by Git, Docker and the servers, the file matching by the composer's `@` menu and the file picker, and find's case folding by the conversation and the Changes tab.
- **`tern-core::activity`** stays because the backend's session loop reports the window's presence on each connection, and Core cannot use a feature crate (stage 10).
- **`tern-core::outgoing`** stays because the backend stores a message's attachments before it sends the message (stage 12).
- **`tern-core::panel`** is the app's alone, but hiding the panel's tools (`show`, `arrange`) is tested and not yet wired to a setting, so in the app's binary it would be dead code; it moves to the app when a setting hides the tools.
- **`tern-backend`** keeps the Git, text search, message and scheduled task stream calls, which name only protocol and Core types, so no rule asks for the move, and on the generic call they would outlive the session that started them (stages 6, 8, 12 and 14).
- **The app's views over the workspace's state** stay in the app with their words in `l10n.rs`: the thread view, where the conversation, the composer and Git meet (stage 13); the model picker, the usage limits (the status bar until the thread panel took them) and the MCP sign-in (stage 9); the thread panel; the sidebar list, a thread's menu and the archive page (stage 11); the Git, Docker, device, terminal and Search glue (stages 4 to 7 and 14); the settings page's CLI and local server rows (stages 6, 7 and 10); the Claude account store (stage 9) and the floating player (stage 4). They move when the workspace hands each feature its state, which no stage did.
- **Interfaces:** all three are used. `tern-providers-interface` by the composer, the scheduled tasks and the providers; `tern-conversation-interface` by the composer; `tern-sidebar-interface` by search.
- **Words two features show** are kept in each, as the Text section says. The four copies the app's table kept that nothing read (the file picker's three words for the composer's `@` menu, which reads them from `tern-composer-view`, and "Choose path…", which the stash dialog reads from `tern-git-view`) went in stage 15.

## The check

Every crate tags itself in its `Cargo.toml`:

```toml
[package.metadata.tern]
layer = "feature"      # app, feature, core, foundation or server
feature = "devices"    # feature crates only
part = "view"          # logic, view or interface; feature crates only
tier = "core"          # app, feature or core; server crates only
```

`scripts/check-layers.py` (Python 3, standard library only) reads `cargo metadata --format-version 1 --no-deps` and fails when a normal or build dependency between workspace crates:

- points up a layer (app > feature > core > foundation), or comes from a crate with no tag;
- goes from one feature to another feature's logic or view crate;
- goes from a logic or interface crate to a view crate, or from a logic crate to `tern-ui`;
- goes from a server crate to anything but a server crate or `tern-protocol`, or from anything else to a server crate;
- points up the server's tiers (app > feature > core).

It also fails when more than one server crate is the app tier.

A dev-dependency may also use another feature's logic crate for its `testing` fakes. An edge that breaks a rule would be listed in `scripts/layers-allowed.txt` (`from -> to`), and the check fails on a listed edge that no longer breaks one, so the list only shrinks. Each stage deleted the lines it fixed, and the file has been empty since stage 12. Keep it so: a new edge that breaks a rule is a design question, not a line to add.

### Budgets

The same script checks how heavy each crate is. Cargo checks and compiles a crate as one unit, so an edit to a large one waits for all of it, and an edit to a crate many others use rebuilds them too.

| Crate | Warns above | Fails above |
| --- | --- | --- |
| Any crate | 12,000 lines | 20,000 lines |
| A hub, which 10 or more workspace crates depend on | | 5,000 lines |

- **Lines** are the non-test lines of Rust under `src/`, comments and blank lines included (`scripts/crate_size.py`). Items under `#[cfg(test)]` and the files of modules declared that way do not count. Code behind a `testing` feature does.
- **Dependents** are the crates that name the crate in `[dependencies]` or `[build-dependencies]`. Dev-dependencies do not count.
- **Hubs** are listed in `scripts/hubs.txt`. The check fails until a new hub is added there, and until a crate that is no longer one is removed, so a new hub shows up in review.
- **Crates over budget** are listed in `scripts/sizes-allowed.txt`, each with the issue that will split it. The list only shrinks: the check fails on a crate the base branch does not list and on a listed crate that fits its budget again. A crate that goes over budget is split, not listed.

A change to a hub's public API goes in its own pull request, before the feature that needs it, as a bump of the upstream baseline goes in its own commit. The rebuild it costs every other branch then happens once, and its review is about the API alone. A type only one feature uses belongs in that feature's crate, not in a hub.

### Integration tests

Cargo builds each file directly under a crate's `tests/`, and each folder there with a `main.rs`, as a test binary of its own, and every binary links the crate and all it depends on again. So a crate has one, and the same script fails on a second.

- **One test file** stays `tests/<name>.rs`.
- **More than one** are modules of `tests/it/main.rs`, as in `tern-server`. The crate's `Cargo.toml` sets `autotests = false` and names the `it` target. A test keeps its file's name in its path, so `cargo test -p tern-server --test it own_vcs::` runs one file's tests.
- **A new file** is added to `main.rs` as a `mod`. Cargo does not look for it, so without the line its tests would never run, and the check fails.

`cargo test` runs the modules as threads of one process, while CI's `cargo nextest` gives each test a process of its own. A test must not rely on either: it changes no environment variable or working folder of the process.

## Generics and dyn

A generic is compiled in the crate that uses it, once for each set of types it is used with. A public generic in a lower crate is therefore compiled again in every crate above it that calls it, and an edit to its body re-runs code generation up to `crates/server` and `crates/app`. Code behind `dyn` is compiled once, in its own crate, so an edit to it rebuilds only that crate and relinks the ones above. So:

- **Traits that cross a crate boundary are object-safe and used as `dyn`**, or are an enum when the set of kinds is closed. Generics over such traits stay inside one crate. The server's provider traits work this way: `ProviderAdapter`, `SessionRuntime` and `McpSessions` in `tern-server-provider`, and `Handler` in `tern-server-bridge`, are held as `Arc<dyn …>` and return boxed futures.
- **A public generic function is a thin wrapper around a non-generic one.** The generic part only converts its arguments; the work happens in a private function that is compiled once:

	```rust
	pub fn open<P: AsRef<Path>>(path: P) -> Result<Store> {
		open_inner(path.as_ref())
	}

	fn open_inner(path: &Path) -> Result<Store> {
		// The real work, compiled once in this crate.
	}
	```

	The same goes for a method that takes a closure, such as a transaction that runs `impl FnOnce(&Transaction) -> T`: keep what comes before and after the closure (locks, pools, commit) in non-generic functions, so only the call of the closure is compiled per caller. `impl Into<String>` and similar arguments that are converted on the first line are already thin.
- **Async traits at a boundary return `Pin<Box<dyn Future<Output = T> + Send + '_>>`** (`futures_util::future::BoxFuture`), not `impl Future` or `async fn`, so they stay object-safe and their state machines are compiled in the crate that implements them. A plain `pub async fn` is not compiled once either: its state machine, and those of the private async functions it awaits, are compiled in each crate that awaits or spawns it, even when none has type parameters, so a large one is compiled again in `tern-server`. A large async function that a lower crate exposes, or that one layer hands to the next, is a thin wrapper that boxes it there:

	```rust
	pub fn run(&self, input: Input) -> BoxFuture<'_, Result<Output, Error>> {
		Box::pin(self.run_inner(input))
	}

	async fn run_inner(&self, input: Input) -> Result<Output, Error> {
		// The state machine is compiled once, in this crate.
	}
	```
- **Generic inside a crate is fine.** Private generics, generics whose every caller is in the same crate, and small helpers such as `pick<T>` cost nothing across a boundary. The rule is about public items that other crates instantiate.

### Checking it with `llvm-lines`

`scripts/llvm-lines.sh` runs [`cargo llvm-lines`](https://github.com/dtolnay/cargo-llvm-lines) on the composition roots (`tern`, `tern-server`) and the largest crates, and prints the functions that produce the most LLVM IR in each, with how many copies of each were compiled, and then the share of the lines by the crate that defines each function. Another tern crate's share is code that crate hands up, its public generics and the async functions others await, and is compiled again whenever that crate changes. A lower crate's function that shows up near the top of a crate above it, or a large share for a lower tern crate, is the one to turn into a thin wrapper or `dyn`. Run it by hand before and after a big refactor and compare; CI does not run it. Install the tool once with `cargo install cargo-llvm-lines --locked`; the script says so when it is missing. `scripts/llvm-lines.sh tern-server-store` (or `<package>:lib`, `<package>:bin=<name>`) looks at other crates, `-n <count>` prints more or fewer functions, and `-s copies` sorts by copies, which brings generics that many callers instantiate to the top. Rust names symbols with the v0 scheme, which keeps each copy's type arguments in its name, so `cargo llvm-lines` alone lists every copy on a line of its own; the script drops the type arguments and crate hashes and adds the copies of each function together.

### First pass (2026-12-10)

`main` at 4fac74f5, dev profile. The full report is on #467.

- **Provider traits** already follow the rule: `ProviderAdapter`, `SessionRuntime`, `McpSessions` and `ContinuationGuard` in `tern-server-provider`, `Handler` in `tern-server-bridge`, and `Providers` in `tern-server-threads` are used as `dyn`, and the futures they return are boxed.
- **Public generics in hub crates** that other crates instantiate: `tern-core`'s `Connection::call` and `subscribe`, called mostly from `tern-backend`; `tern-backend`'s `Backend::call` and `subscribe`, called from the features and the app; `tern-server-store`'s `Database::snapshot`, `read` and `write` (199 calls in other server crates) and `Source::view`, which takes a closure and so is not object-safe; `tern-server-projection`'s `shell::stream::run` with its `Feed`, `Commits` and `Link` traits, which return `impl Future`; and `Transport::serve` in `tern-server-mcp`, `GitActions::run_stacked`, `open_pull` and `run_commit` in `tern-server-vcs`, and `LocalCodex::resolve` in `tern-server-codex`, which take the caller's progress or call closures.
- **What the report shows.** In `tern-server`'s library (852,870 lines of IR), 15.5% is code from other tern server crates, nearly all of it the state machines of their non-generic `async fn`s: `tern-server-vcs` 38,264 lines (`GitActions`, `Stage::preview`, `Reads::resolve_pr`), `tern-server-devices` 23,975, `tern-server-agent-tools` 21,443 (`AgentTools::launch`, `device`, `pull_request`, `watch`), `tern-server-threads` 10,028 (`Threads::send`, `wait`), `tern-server-codex` 9,587 and `tern-server-store` 9,293 (`Settings::update`). `tern-server-threads` likewise compiles `tern-server-vcs`'s (4.3% of its lines). The generics above are small next to that: `shell::stream::run` 2,950 lines, the three `GitActions` methods 5,446, `Transport::serve` 1,663, `LocalCodex::resolve` 1,128 and `Database`'s three 3,431. Tokio's task harness is 198,168 lines (23%), compiled once for each type of future the server spawns. In the app (1,186,956 lines), other tern crates are 4.5%, mostly `tern-protocol`'s `Deserialize` impls compiled for `serde_json` and the views that are generic over the workspace; GPUI's `update_entity` and `listener` and `async_task` are most of the rest, once per closure and future the app hands them.

## The server's crates

`tern-server` was one crate of about 76,000 lines in about 150 files. Threads that edited its modules at once met in rebase conflicts (a combined merge of 15d with 10j panicked), and every change, however small, rebuilt and re-checked the whole crate. On 2026-12-05 it was split into fourteen crates, as the app had been, in six stacked PRs that each moved code without changing behavior (#292 to #297, planned in #291).

### Layers inside the server

The server keeps apart from the app's four layers: nothing outside it uses a server crate, and a server crate uses only server crates and `tern-protocol`. Inside, three tiers point down only, as the app's layers do. A crate's tier is its `tier` tag, beside `layer = "server"`.

| Tier | Crates | Holds |
| --- | --- | --- |
| **App** | `tern-server` (`crates/server`) | The binary and the composition: `Own`, which opens a base folder and wires the areas together, the `/ws` socket and its routing (`socket`), the HTTP routes (`http`, the `/mcp` route, the device hub proxy `devices`), the config stream (`config`), the environment descriptor, the runtime file, the provider registry's pass-through (`providers`), the fake program the process tests run, and the tests and harnesses that run the binary or open `Own`. |
| **Feature** | `tern-server-<area>` | One area of the server each: its state, its RPCs and its unit tests. |
| **Core** | `tern-server-wire`, `tern-server-files`, `tern-server-bridge`, `tern-server-ids`, `tern-server-provider`, `tern-server-acp-core`, `tern-server-store` | What every area uses: how upstream writes things on the wire, the stateless reads of the disk, the JSON-RPC codec, peer and Node process handling, the ids rows are named with, the adapter seam every provider adapter sits behind, what every ACP agent runs on, and the database with the files beside it. |

Rules:

1. **Nothing outside the server uses it, and it uses only `tern-protocol`** besides its own crates.
2. **Tiers point down.** A core crate never uses a feature crate or the app; a feature crate never uses the app.
3. **One composition root.** Only `tern-server` is the app tier, and only it holds `Own`, the binary and code that reads `Own`.
4. **Features may use features below them.** Unlike the app's features, a server area may use another directly: threads open MCP sessions, run Git and claim assets, and projects delete their threads. Breaking those edges with interface crates would mean traits where calls are direct, which is a change in design, not a move. The order is the table below, and cargo refuses a cycle. An edge that would point up the table is a design question for this page first.
5. **Public paths stay.** `tern-server` re-exports each moved module where it was (`tern_server::own::threads`, `tern_server::orchestration::shell`, `tern_server::store`, and the rest), so the binary, the tests and the examples kept their paths.

`scripts/check-layers.py` enforces rules 1 to 3 (see The check).

### What each crate took

| Crate | Tier | Uses (server crates) | Took |
| --- | --- | --- | --- |
| `tern-server-wire` | Core | | `envelope.rs` (the Effect RPC envelope, which the socket and the read model's recorded tests read), `orchestration/schema.rs` (Effect Schema and JavaScript's string rules), `auth/encoding.rs` (Base64Url), the answer an RPC handler gives (`threads::Answer`), the times written as upstream writes them (`time`: `iso` and `parse_millis` from the thread row, `format_iso` from `own/projects.rs`), `encodeURIComponent` (`uri`, from `own/projects.rs`), and the HTTP body type (`own::Body`). |
| `tern-server-files` | Core | | `reads/`: host resources, browsing, project file reads, search and its index, a folder's Git refs, with Node's paths and errors (`node`), lenient JSON (`json`) and ICU's collation; `tests/it/` (`reads`, `refs` and `support`). |
| `tern-server-bridge` | Core | | `bridge/`: the provider bridge's process, peer and codec, with the log time helper (`millis`) from `lib.rs`. |
| `tern-server-provider` | Core | wire, bridge, ids | Added by step 18a of [the bridge's move to Rust](bridge-to-rust.md), not split off: the `ProviderAdapter` and `SessionRuntime` traits with the normalized events and errors, the runtime request table Rust adapters share, and the registry that `tern-server` composes and `tern-server-threads` reaches each instance's adapter through. The bridge-backed adapter every row pointed at until a Rust adapter took it went in step 18p, with the registry's fallback: a driver tern does not run reaches an adapter that refuses every operation. |
| `tern-server-ids` | Core | wire | Split from `tern-server-provider` with `tern-server-acp` (#463): the id allocator (`turns/ids.rs`, ported in full from `IdAllocator.ts`), which `tern-server-vcs` names its checkpoints with and `tern-server-provider` re-exports as `ids`. |
| `tern-server-acp-core` | Core | wire, bridge, provider | Split from `tern-server-acp` (#463), which step 18k had added: the ACP client (`rpc`, `handshake`, `stderr`), on `tern-server-bridge`'s codec, the client policy (`policy`), the session model (`model`), the session runtime (`runtime`), and what the adapter and a driver share: `Flavor` with the hooks a driver sets, and `FlavorDriver`, which gives the adapter an instance's flavor (`flavor`). Both are used as `dyn`, so neither side names the other. |
| `tern-server-store` | Core | wire | `store/` (snapshot, source, the baseline and its migration ledger `ledger.txt`), `own/db.rs`, `own/lock.rs`, `own/secrets.rs`, `own/settings.rs` and `own/settings_secrets.rs` with their baseline JSON, `own/maintenance.rs`, `own/threads/purge.rs`, which maintenance and thread deletion both run, the projection's `SCHEMA_VERSION`, and `statev2-baseline.sql` (now `src/baseline/`), which `db.rs` creates a new database from; `tests/store.rs`. |
| `tern-server-projection` | Feature | wire, files, store | The read model: `orchestration/` but `schema.rs` (the shell and its stream, search, turn items, repository identity and the project enrichment), the shell's RPCs (`own/shell.rs`, as `shell_reads`), a thread's reads (`own/reads/`), the V1 transcript import (`own/legacy.rs`) and the thread row (`own/threads/thread.rs`); `tests/it/` (`shell`, `search`, `turn_item` and `identity`, with `fixture_db`), their fixtures and recorders. The writers read through it. |
| `tern-server-command-output` | Feature | wire, store | `own/command_output/`: `subscribeCommandOutput` and its terminal emulation. |
| `tern-server-auth` | Feature | wire, files, store | `auth/` (credentials, DPoP), `own/access/` (sessions, pairing, tickets, the auth routes' answers) and `own/scopes.rs` with `rpc-scopes.json`; `tests/it/auth.rs` and `tests/it/issuance.rs` with their fixtures and recorders. |
| `tern-server-assets` | Feature | wire, files, store | `own/assets/`: uploads, asset URLs and their routes, claims, with `image-extensions.json`, plus document text extraction (`document`, moved from the bridge in step 18b). |
| `tern-server-mcp` | Feature | wire, store | MCP Streamable HTTP, provider credentials and tool configuration. |
| `tern-server-agent-tools` | Feature | wire, mcp, threads, projection, vcs, devices | The recorded MCP catalog and its handlers. |
| `tern-server-vcs` | Feature | wire, files, store, projection, ids, text-generation | `own/vcs/` and `own/source_control.rs`: Git in own mode, the `git` runner turns use, a launch's worktrees, and the GitHub source control client, which since step 18p reads a token's 1Password reference itself (`tern-server-store`'s `secret_reference`, which the device hosts' credentials use too). |
| `tern-server-acp-adapter` | Feature | wire, bridge, provider, acp-core | Split from `tern-server-acp` (#463): the generic adapter, the check of a local agent (`probe`) and the MCP subcommands agents run (`mcp_bridge`, `tern-server acp-mcp-bridge` and `acp-mcp-call`). `tern-server`'s `rust_adapters` routes `acpRegistry` and `antigravity` to it and lends it Antigravity's driver. Since step 18p it hands no instance to the bridge: a local agent at an absolute path runs on the generic v1 path, and an agent from the ACP registry or one that speaks ACP v2 fails with why. |
| `tern-server-acp-antigravity` | Feature | wire, provider, acp-core | Split from `tern-server-acp` (#463): Antigravity's flavor and its driver, the files agy keeps (`native`), and the profile, sign-in and setup `tern-server-providers` uses. The adapter's tests that run its flavor in a session stay in `tern-server-acp-adapter`, with a dev-dependency on it. |
| `tern-server-claude` | Feature | bridge, files, provider, wire | Added by step 18n: the pipe to the Node program that runs the Claude agent SDK (`pipe`), on `tern-server-bridge`'s process handling, the model catalog and usage (`model`, `usage`), a query's options (`query`) and the adapter (`adapter`), which takes the `claudeAgent` row of `tern-server`'s registry and, since step 18p, runs every Claude instance. |
| `tern-server-providers` | Feature | wire, acp-adapter, acp-antigravity, acp-core, bridge, claude, codex, provider, store, text-generation | Added by step 18o, in parts, not split off: the provider registry's rules first (`usage_limits`, the list's `merge` and status `cache`, the instances the settings ask for, the background policy's leases), then the registry itself and each driver's checks, which replaced the bridge's registry behind `own/providers.rs` at the switch. The drivers stand on the crates whose sessions they serve: Claude's SDK pipe, Codex's app-server client and installer, and the ACP runtime that checks a local agent. Step 18p-1 added text generation's routing (`text_generation`): the source control writer's model, the fallback, the installation gate, Claude's launch, Codex's from its driver and Antigravity's run (`drivers/antigravity/text.rs`), behind `tern-server-text-generation`'s `Router`. |
| `tern-server-terminals` | Feature | wire, store | Terminal viewer ownership, shared grid sizing, `portable-pty` PTY lifecycle, `HistoryStore`, `PortDiscovery`, and project setup/settle scripts (step 18d). |
| `tern-server-text-generation` | Feature | wire, store, assets | Thread titles, branch names, commit messages and pull request text (step 18e): upstream's prompts, sanitizing and title context, the title retries, a title's linked context (`links`, read through a `LinkResolver` tern-server-vcs implements for GitHub), and its Claude (`claude -p`) and Codex (`codex exec`) runners. Since step 18p-1 a `Router`, which `tern-server-providers` implements, chooses the instance and answers with a launch these runners run or a runner of its own (Antigravity). It holds `foldLatinDiacritics`, which the No project's folders use too. |
| `tern-server-threads` | Feature | wire, bridge, provider, store, projection, assets, mcp, vcs, terminals, text-generation | `own/threads/` and `own/turns/`: thread commands, effects, launches, settlement, and turns from intake to rollback. They call each other in both directions in nearly every module (about 200 references), so they share a crate, whose root names what they read beside them under `own`. |
| `tern-server-projects` | Feature | threads, projection, assets, store, wire | `own/projects.rs` (now `lib.rs`) and `own/folders.rs`: `projects.mutate`, which deletes a project's threads. |
| `tern-server-scheduled` | Feature | threads, projects, store, wire | `own/scheduled_tasks/`: the tasks and their runner. |

Six small edges pointed the wrong way, and each step moved the item they named down with the move, unchanged: `threads::Answer` (read by `vcs`, `shell`, `providers`), `threads::thread::iso` and `parse_millis` (read by `access`, `legacy`, `maintenance`, `command_output`), `projects::format_iso` (read by the thread row), `projects::encode_uri_component` (read by `turns::ids`), `threads::purge` (read by `maintenance`), and `orchestration::shell::stream`'s `Feed` and `Commits`, which `db.rs` implemented: the impl moved beside the traits, so the store names no reader. Items another crate now reaches went from `pub(crate)` or `pub(super)` to `pub`, and nothing else about them changed.

### What stays in `tern-server`, and why

- **`Own`, the socket, the HTTP routes, the config stream, the environment descriptor and the runtime file** compose every area, which is the app tier's job (rule 3).
- **The `/mcp` route** (`own/mcp.rs`) reads `Own` for the access and the environment; it calls `tern-server-mcp`'s checks, which became `pub`, and re-exports the crate where the module was.
- **The editors** (`own/editors.rs`): which editors this machine can open files in, which the config stream reports, and `shell.openInEditor`, which launches one. It is one module that only the config stream and the socket read, too small for a crate.
- **The device hub proxy** (`own/devices.rs`) is an HTTP route over `Own` and the routes' helpers in `own/http.rs`.
- **The provider registry's pass-through** (`own/providers.rs`, 433 lines) passes RPCs to the provider registry and keeps the registry's last list for the config stream; it reads `Turns` and is small enough that a crate would cost more than it saves.
- **The scheduled tasks' tests that open `Own`** (`own/scheduled_tasks_tests.rs`) run beside it; the one that does not (`a_task_without_a_mode_continues_a_thread_it_is_given`) stays in `tern-server-scheduled`, so `Upsert` stays private.
- **The integration tests in `tests/`, such as `tests/it/own.rs`, `tests/it/exit.rs` and `tests/it/bridge.rs`,** run the binary or the fake program, which only `tern-server`'s tests can name (`CARGO_BIN_EXE_*`).
- **`baseline.rs` holds both `SCHEMA_VERSION` and `PROJECTION_SCHEMA_VERSION`**, both upstream's `ORCHESTRATION_V2_PROJECTION_SCHEMA_VERSION`; folding them into one was left out of the moves.

### Steps (done)

Stacked PRs, each from the one before (`chore/server-crates-<n>`), merged in order after CI, each listing old path → new path in its body.

1. **The check and the leaves** (#292). `scripts/check-layers.py` learned the server's tiers and rules 1 to 3; `scripts/crate-graph.py` draws the server in bands of its own. `tern-server-wire`, `tern-server-files` and `tern-server-bridge`.
2. **The store** (#293). `tern-server-store`, with the `Feed` impl moved beside its trait first.
3. **The read model** (#294). `tern-server-projection` and `tern-server-command-output`; `envelope.rs` moved to `tern-server-wire` with them, a change from the plan, so the read model's recorded tests moved too.
4. **The areas below threads** (#295). `tern-server-auth`, `tern-server-assets`, `tern-server-mcp` and `tern-server-vcs`.
5. **Threads and turns** (#296). `tern-server-threads`.
6. **The areas above threads, and finish** (#297). `tern-server-projects` and `tern-server-scheduled`; `tern-server` dropped the dependencies only the moved code used; this section became the record, and `CLAUDE.md`'s Layout and `docs/server.md` name the crates.

Scripts that write into the moved files (`scripts/record-store-baseline.py`, `scripts/record-terminal-tables.mjs`, `scripts/record-own-baseline.ts`, which picks each baseline's crate by its name) and `docs/server-orchestration.md`'s paths followed each move.

Each step ran `cargo fmt --all`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo clippy -p <crate> --all-targets -- -D warnings` for each new crate alone, `cargo test --workspace --locked` (1442 tests, every `own_*` differential harness among them, none failing at any step) with a scratch `HOME` and `TERN_KEYCHAIN=off`, and `./scripts/check-layers.py`; and ran the binary as tern runs it (`--listen 127.0.0.1:0 --own <scratch> --exit-with-stdin --no-dev-session --app-session`), which printed its session and listening lines and exited 0 when its standard input closed. No step renamed the `tern-server` package or binary, which `scripts/bundle-macos.sh` builds and copies by name.

### Timings

Before is `main` at b871d14f, the last commit with one server crate; after is step 6. The `dev` profile without debug info (`CARGO_PROFILE_DEV_DEBUG=0`, as CI builds), `CARGO_BUILD_JOBS=3`, a warm target folder, two runs each, after adding a public function to the file named:

| Edit, then | Before | After |
| --- | --- | --- |
| `turns/intake.rs`, `cargo build -p tern-server` | 6.5s, 5.1s | 3.3s, 3.1s |
| `vcs/status.rs`, `cargo build -p tern-server` | 3.6s, 3.5s | 3.6s, 4.0s |
| `vcs/status.rs`, Git's unit tests (`cargo test -p tern-server --lib` before, `cargo test -p tern-server-vcs --lib` after) | 4.7s, 4.5s | 1.0s, 1.0s |
| `settings.rs`, `cargo build -p tern-server` | 4.3s, 4.5s | 4.7s, 4.5s |
| `schema.rs`, `cargo build -p tern-server` | 4.2s, 4.1s | 4.8s, 4.6s |

An edit deep in threads and turns builds faster, and an area's unit tests now build and run without the rest of the server. An edit to a core crate costs a little more than before, as every crate above it builds again. Incremental builds of the binary were already short, so most of the gain is in what a change touches: a thread that edits Git, auth or the store rebuilds and re-checks only that crate and the crates above it, and two threads editing different areas no longer edit the same crate.

## Stages

All fifteen stages are done. They are kept as the record of what moved and why. One PR per stage, each on its own branch from the latest `main`, merged by squash after CI. A stage moves code without changing behavior, adding only the traits, actions and globals its interfaces need. Every stage:

- runs `cargo fmt --all`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo test --workspace --locked`, `./scripts/check-colors.sh`, `./scripts/check-layers.py` (from stage 1), and `cargo build -p tern` on macOS (Linux CI skips `cfg(target_os = "macos")` code);
- runs `cargo clippy -p <crate> --all-targets -- -D warnings` for each new crate alone, since a library's public types meet lints a binary's do not;
- uses its own `CARGO_TARGET_DIR` and `TERN_KEYCHAIN=off`;
- moves files with `git mv`, updates every path and the docs that name them, and lists old path → new path in the PR;
- measures, before and after, on the `dev` profile with a warm target folder, twice each: the time of `cargo build -p tern` after adding a public function to one file of the moved feature; the time of that feature's logic tests (`cargo test -p <logic crate>`); and the time of `cargo build -p tern` after adding a public function to `crates/ui/src/look.rs`. Put the numbers and the crate graph (crates and their workspace edges) in the PR body;
- deletes the lines it fixes from `scripts/layers-allowed.txt`, updates the graph and marks the stage done on this page, and updates `CLAUDE.md`'s Layout when crates are added or renamed.

### 1. The check and link settings (done)

- **Scope:** add `[package.metadata.tern]` to every crate's `Cargo.toml` (today's crates: `tern` app; `tern-devices`, `tern-terminal`, `tern-git`, `tern-docker` feature logic; `tern-client` and `tern-backend` core; `tern-ui` and `tern-protocol` foundation; `tern-server` server). Write `scripts/check-layers.py`, list today's violations in `scripts/layers-allowed.txt`, and run the check in `.github/workflows/ci.yml` beside `check-colors.sh`.
- **Link settings:** measure `cargo build -p tern` after an edit with today's dev profile, with `[profile.dev] debug = "line-tables-only"`, and with a faster linker if one is available on macOS without new installs (for example `-C link-arg=-fuse-ld=lld` when `lld` is present, or Apple's default `ld-prime`). Keep a setting only if it shortens the edit loop and backtraces still name files and lines. Write down what was chosen and why, here and in the PR.
- **Done:** CI runs the check and passes; the allow list holds exactly today's violations; the timings and the chosen profile are recorded below.
- **Chosen:** today's dev profile, unchanged. Linking `tern` takes about 1.0 s of the 3.5 to 4.5 s an edit costs, and no setting tried shortened it (see Timings). `rust-lld`, the only lld on a stock Mac (it ships with the Rust toolchain), cannot read the `.tbd` files of the macOS 27.2 SDK and fails to link. Apple's `ld-prime` (ld-27106) is already the default linker, and `-Wl,-no_deduplicate` left the link at 1.0 s. `debug = "line-tables-only"` left it at 1.0 s too, since on macOS the dev profile's debug info stays in the object files (`split-debuginfo = "unpacked"`) and the linker never reads it; it would only cost the debugger its variables.

### 2. Foundation: `tern-l10n` (done)

- **Scope:** create `tern-l10n` (GPUI-free) with `Locale` from `crates/client/src/locale.rs` and a `pick(locale, &EN, &KO)` helper. Give `tern-ui` a `text` module with `locale(cx)` and `pick(cx, &EN, &KO)` on top of it, replacing `l10n::locale` and `ChosenLocale`/`SystemLocale` without changing behavior. `tern-client` and the feature crates take `Locale` from `tern-l10n`.
- **Done:** `tern-ui`'s text lookup no longer needs `tern-client` for `Locale`; nothing else changes.
- **Result:** `crates/client/src/locale.rs` moved to `crates/l10n/src/locale.rs`. `tern_ui::text` holds `SystemLocale`, `ChosenLocale`, `system_locale`, `locale(cx)` and `pick(cx, &EN, &KO)`; `l10n::strings` picks through `tern_l10n::pick`. No allow-list line goes yet: `tern-ui` still uses `tern-client` for the types its strings name, until each feature takes its strings.

### 3. Core: `tern-core` (done)

- **Scope:** rename `tern-client` to `tern-core` (crate and folder) and move into it the shared types the features need from each other: `pull_request::Tone` (from `tern-git`), the command output module `terminal` (from `tern-terminal`), the `cli` helpers (from the app's `docker.rs`), and `snooze::is_snoozed` (so `shell` no longer needs `snooze`). Merge `tern-backend`'s runner into Core as a generic call and subscribe if it can be done without changing behavior; otherwise leave `tern-backend` in Core and note it.
- **Done:** `tern-docker` no longer depends on `tern-git` or `tern-terminal`; the allow list loses those edges.
- **Result:** `crates/client` moved to `crates/core` (`tern-core`). `Tone` moved from `tern_git::pull_request` to `tern_core::tone`; `crates/terminal/src/terminal/` moved to `crates/core/src/terminal/`, and `tern-terminal` now uses it from Core; `is_executable`, `error_text` and `CheckError` moved from the app's `docker.rs` to `tern_core::cli`, and the app's `local_server.rs` uses that `CheckError` in place of its own copy; `snooze::is_snoozed` moved to `shell::is_snoozed`. `tern-backend` stays a separate Core crate: its runner names each feature's calls (`DeviceCall`, `SetupCall`, `ScheduledTaskCall`, the terminal calls) and uses `tern-devices` and `tern-terminal`, so Core could not take it without pointing up a layer, and a generic call and subscribe changes every caller. Stages 4 and 5 move the device stream and the terminal calls out of it, and the runner turns generic as they do. An edit to the command output now rebuilds everything above Core, as the shared types are meant to change rarely.

### 4. devices (done)

- **Scope:** `tern-devices` gains `device_stream` and `device_video` (from `tern-backend`, macOS only). Create `tern-devices-view` with `device_art`, `device_list`, `device_panel`, `device_setup`, `xcode`, `mac_app`, `mac_app_panel`, `place` and `pop_out` from `crates/app/src`, the device glue from `workspace/devices.rs`, its strings (`DeviceStrings`, `MacAppStrings` and the other device words in `l10n.rs`) in its own `text.rs`, its settings global (`device_frame`, `xcode_path`), and the `SetUpDevices` action. Its calls go through Core's call and subscribe, which this stage adds to `tern-backend` (stage 3 left the runner as it was). Add a `testing` feature with a fake device state, and an example that shows the device list on it.
- **Partial start:** a partial start is on `wip/3c-view-crates` (view crates, prefs globals, actions and CLI runners for devices, terminal, git and docker, built on `main` before stage 1). Its strings are still in `tern-ui`, and its `tern-docker-view` uses `tern-git-view` and `tern-terminal-view` directly. Reuse it or drop it.
- **Done:** the app holds no device view or device string; `cargo run -p tern-devices-view --example <name>` opens; the allow list loses the device edges.
- **Result:** `crates/backend/src/device_stream.rs` and `device_video.rs` moved to `crates/devices/src/`. `tern-backend` gained `Backend::call` (a method and its input, answered on a oneshot), `Backend::subscribe` (a stream opened again on every connection, each item handed to the feature's state on the backend's thread) and `Backend::with` (work on that state, which lasts across connections until the backend stops); a feature's events reach the UI as `Event::Feature`, which it downcasts. `tern_devices::server` holds `DeviceCall`, `DeviceCallError`, `Watch` and `DeviceEvent`, and the device calls, the device state stream (`follow_state`, which the app calls as it starts a backend) and the hub stream on top of them, so `tern-backend` no longer uses `tern-devices`. `device_art`, `device_list`, `device_panel`, `device_setup`, `xcode`, `mac_app`, `mac_app_panel`, `place` and `pop_out` moved from `crates/app/src/` to `crates/devices-view/src/`, with the setup's dialog from `workspace/devices.rs`, the settings page's Xcode row (`xcode::setting`), the `SetUpDevices` action and a `prefs` global that the app sets in `prefs::install`. `DeviceStrings`, `MacAppStrings` and 33 other device words moved from `l10n.rs` to `crates/devices-view/src/text.rs`; five words other features show too (cancel, dismiss, more, choose, reset) are kept in both. The app's menus, palette, settings page and floating player read the device words there, and `keymap::Shortcut`'s label takes the locale so the device toggle's can. `tern-devices` has a `testing` feature (`testing::device_state`), and `cargo run -p tern-devices-view --example device_list` opens the list on it. The workspace's device state (`devices`, `device`, `user_devices`, `closed_device`) and `workspace/mini_player.rs` stay in the app: the floating player, the panel tabs and the thread selection all reach into them, so they move when the workspace hands each feature its state. `tern-devices`' tests now build `tern-core` and `tern-backend` before them.

### 5. terminal (done)

- **Scope:** `tern-terminal-view` with `terminal_view.rs` and the terminal glue from `workspace/terminals.rs`, its strings, its key context and actions (bound by the app's key map). Terminal calls go through Core. Example: a terminal view on a fake session, if it costs little. Also give command output a crate of its own below the features that share it: stage 3 put it in `tern-core`, so an edit to it rebuilt everything above Core.
- **Partial start:** a partial start is on `wip/3c-view-crates` (view crates, prefs globals, actions and CLI runners for devices, terminal, git and docker, built on `main` before stage 1). Its strings are still in `tern-ui`, and its `tern-docker-view` uses `tern-git-view` and `tern-terminal-view` directly. Reuse it or drop it.
- **Done:** as for devices.
- **Result:** `crates/core/src/terminal/` moved to the new Core crate `tern-command-output` (`crates/command-output/src/lib.rs` and its modules), with `crates/terminal/src/command_output.rs` as its `view` module behind a `view` feature; it depends only on `tern-protocol`, and `tern-terminal` keeps its own `Rgb` alias, so an edit to it rebuilds only it, `tern-docker` and `tern`. It sits in Core, not Foundation, because it is a type two features share (rule 2), not part of the design system or the text framework. `tern-backend` gained `Backend::with_connection` (work on a feature's state with the connection that is up), `Backend::on_connect` (work at the start of this connection and each one after) and `Events::try_send`; `crates/backend/src/terminals.rs` moved to `crates/terminal/src/server.rs` on top of them, with the server's list of terminals, so the terminal streams reach the UI as `TerminalEvent` in `Event::Feature` and `tern-backend` no longer uses `tern-terminal`. The app calls `tern_terminal::server::follow` as it starts a backend. `crates/app/src/terminal_view.rs` moved to `crates/terminal-view/src/terminal_view.rs`, with the terminal commands (`ToggleTerminal`, `NewTerminal`, `CloseTerminal`, `NextTerminal`, `PreviousTerminal`) from `main.rs` and the drawer's height and resize edge from `workspace/terminals.rs` (`drawer.rs`). The ten terminal words moved from `l10n.rs` to `crates/terminal-view/src/text.rs`, and a shortcut group's heading takes the locale. `tern-terminal` and `tern-backend` have `testing` features (a shell's first snapshot, a backend with no server), and `cargo run -p tern-terminal-view --example terminal` opens a terminal's screen on them. The workspace's terminal state (`ServerTerminals`) and the drawer's layout stay in the app: the tabs, the thread selection and the focus moves all reach into the workspace, so they move when the workspace hands each feature its state.

### 6. git (done)

- **Scope:** `tern-git` gains the `git` CLI runner (`crates/app/src/git_cli.rs`). `tern-git-view` with `changes_panel`, `pull_request_panel`, the glue from `workspace/git.rs`, `git_actions.rs`, `pull_requests.rs` and `stash.rs`, its strings and the `CopyPullRequestNumber` action. Add `tern-git-interface` only for what docker's view needs. Example: the Changes tab on a recorded diff.
- **Partial start:** a partial start is on `wip/3c-view-crates` (view crates, prefs globals, actions and CLI runners for devices, terminal, git and docker, built on `main` before stage 1). Its strings are still in `tern-ui`, and its `tern-docker-view` uses `tern-git-view` and `tern-terminal-view` directly. Reuse it or drop it.
- **Done:** as for devices.
- **Result:** `crates/app/src/git_cli.rs` moved to `crates/git/src/cli.rs` (`tern_git::cli`). `changes_panel` and `pull_request_panel` moved from `crates/app/src/` to `crates/git-view/src/`, with the `CopyPullRequestNumber` action. From the glue, the dialogs moved: the commit and push-to-default dialogs, the Git actions' icons and labels and a running action's label (`git_actions`, from `workspace/git_actions.rs`), the dialog that checks a pull request out (`checkout`, from `workspace/pull_requests.rs`), and the stash and drop dialogs with a stash's title, why a stash command is blocked and how the last one ended (`stash`, from `workspace/stash.rs`). Each dialog hands what it asked for to a callback the workspace gives it. 146 Git words moved from `l10n.rs` to `crates/git-view/src/text.rs`; seven words other features show too (cancel, choose path, copy path, copy link, open in tern, files changed, how long ago) are kept in both, and `show_changes_tooltip`, which only the conversation shows, stays in `l10n.rs`. The app's menus, key map, palette, panel tabs, sidebar and settings page read the Git words there. `tern-git` has a `testing` feature (`testing::turns`, `testing::turn_diff`) with patches recorded by `git diff` in a scratch repository, and `cargo run -p tern-git-view --example changes` opens the Changes tab on them. `tern-ui` no longer uses `tern-git` or `tern-protocol`. No `tern-git-interface` yet: the Docker tab is still in the app and draws a pull request's tone with `pull_request_panel::tone_color`, so stage 7 adds the interface when `tern-docker-view` needs it. The Git state of the thread on screen (`ThreadGit`), the stashes (`ThreadStashes`) and the Source Control tab's list, the new thread's branch picker (`DraftGit` in `workspace/git.rs`), the Git actions control and the pull request mark in the title bar stay in the workspace: they read the selected thread, the panel tabs and the Changes tab, so they move when the workspace hands each feature its state. The backend's Git calls (refs, status, Git actions, turn diffs, pull requests) stay in `tern-backend` too: they name only protocol types, so no layer rule asks for the move, and their events go to the workspace that keeps that state. The git CLI's setting row stays on the settings page, which draws it with the Docker and `t3` CLI rows.

### 7. docker (done)

- **Scope:** `tern-docker` gains the `docker` CLI runner (`crates/app/src/docker.rs`). `tern-docker-view` with `docker_panel.rs`, the glue from `workspace/docker.rs`, its strings and its settings global (`docker_cli`).
- **Partial start:** a partial start is on `wip/3c-view-crates` (view crates, prefs globals, actions and CLI runners for devices, terminal, git and docker, built on `main` before stage 1). Its strings are still in `tern-ui`, and its `tern-docker-view` uses `tern-git-view` and `tern-terminal-view` directly. Reuse it or drop it.
- **Done:** as for devices.
- **Result:** `crates/app/src/docker.rs` moved to `crates/docker/src/cli.rs` (`tern_docker::cli`), with the tokio features it runs the CLI with. `docker_panel` moved from `crates/app/src/` to `crates/docker-view/src/`, with a `prefs` global (`docker_cli` and how to save it) that the app sets in `prefs::install`. No `tern-git-interface`: the one thing the tab used of the Git views was `pull_request_panel::tone_color`, which turns Core's `Tone` into a theme color, and the tab keeps its own copy of those nine lines, as two features each keep a word they share, rather than add a crate and an edge for it. The interface leaves the target graph until a feature needs Git. 50 Docker words moved from `l10n.rs` to `crates/docker-view/src/text.rs`; retry, which the local server's setup shows too, and cancel, remove and close are kept in both, and the words every CLI setting shows (automatic, checking, cannot run, no file, not a program) stay in `l10n.rs` for the git and `t3` rows. The app's menus, key map, palette, panel tabs and settings page read the Docker words there. `tern-docker` has a `testing` feature (`testing::containers`, `testing::runtime` and `cli::Docker::detached`) with the containers `docker inspect` recorded for its tests, `DockerPanel::on` opens the tab on a runtime already started, and `cargo run -p tern-docker-view --example containers` opens the tab on the fake. `tern-ui` no longer uses `tern-docker`. The glue in `workspace/docker.rs` stays in the workspace: showing the tab reads the panel tabs and whether the server is on this Mac, and the thread's folders read the selected thread, the new thread's project and the shell's projects, so it moves when the workspace hands each feature its state. `ToggleDocker` stays in `main.rs` beside `ToggleDevices`, as only the app dispatches and handles it, and the docker CLI's setting row stays on the settings page with the git and `t3` rows, reading its words from `tern-docker-view`.

### 8. scheduled (done)

- **Scope:** `tern-scheduled` with `crates/core/src/scheduled_tasks.rs` and its tests; `tern-scheduled-view` with `crates/app/src/scheduled_tasks.rs`, `workspace/scheduled.rs`, `ScheduledStrings`, and its calls on Core. The settings page hosts its section.
- **Done:** as for devices.
- **Result:** `crates/core/src/scheduled_tasks.rs` and its tests moved to `crates/scheduled/src/schedule.rs` (`tern_scheduled::schedule`). `ScheduledTaskCall` moved from `tern-backend` to `tern_scheduled::server`, whose `call` sends each change through `Backend::call` and answers with the same error text, so the backend no longer has a scheduled task request. The scheduled task stream stays in the backend's session loop (`Event::ScheduledTasks`, `Event::ScheduledTasksUnavailable`), as it names only protocol types: on `Backend::on_connect` it would run in a task of its own, which a dropped connection ends with an error, and the app would then show the server as having no scheduled tasks until it reconnects. `crates/app/src/scheduled_tasks.rs` moved to `crates/scheduled-view/src/scheduled_tasks.rs`, with `ScheduledState`, `ScheduledTasksShown`, `TaskChoices` and `TaskProject` from `workspace/mod.rs` and `workspace/scheduled.rs` in `tern_scheduled_view::host`. The section reaches the workspace through `host::Host`, a global of functions the app sets at launch (`workspace::install_scheduled`): the backend, the task choices, a project's default model, a task's latest run thread, leaving the settings for a thread, and a project's default branch, which the app still reads with `tern_git::branches`, since a view crate may not use another feature's logic. The workspace keeps `show_scheduled`, opening the section, and `thread_title`, which the conversation reads. `ScheduledStrings` (67 words) moved from `l10n.rs` to `crates/scheduled-view/src/text.rs`; three words other features show too (cancel, save, and the delete dialog's button) are kept in both. The settings page, the palette and the mark on a message a schedule sent read the scheduled words there. The `OpenScheduledTasks` and `NewScheduledTask` actions stay in the app, which binds them to open its settings window. `tern-scheduled` has a `testing` feature (`testing::task_list`), and `cargo run -p tern-scheduled-view --example scheduled_tasks` opens the section on it. No allow-list line goes: the scheduled strings named no `tern-core` or `tern-docker` type.

### 9. providers (done)

- **Scope:** `tern-providers` (which already holds `claude_add`, `claude_switch`, `accounts` and `account_setup`) gains `models`, `model_picker`, `provider_settings`, `provider_status`, `usage_limits`, `claude_sign_in` and `claude_accounts` from `crates/core/src`; `tern-providers-view` with `provider_settings.rs`, `claude_accounts.rs`, `workspace/model_picker.rs`, `providers.rs`, `mcp_sign_in.rs`, the usage items of `status_bar.rs`, `ProviderStrings`; `tern-providers-interface` with what the composer needs of provider status.
- **Done:** as for devices.
- **Result:** `models`, `model_picker`, `provider_settings`, `usage_limits`, `claude_sign_in` and `claude_accounts` moved from `crates/core/src/` to `crates/providers/src/` with their tests. `ModelChoice` moved to `tern-providers-interface` (`crates/providers-interface/src/model_choice.rs`), which the scheduled tasks' form uses in place of `tern_core::models`; `tern_providers::models` re-exports it. `provider_status` stays in `tern-core`: `new_thread`, composer logic still in Core, picks a new thread's model with it, so it moves to the interface with the composer (stage 12). `crates/app/src/provider_settings.rs` and its `accounts` and `add_account` modules moved to `crates/providers-view/src/`, with the provider marks (`assets/providers`). The views reach the workspace through `host::Host`, a global of functions the app sets at launch (`workspace::install_providers`): saving, forgetting, setting up and checking a provider instance, and switching, adding, ordering, naming, forgetting and showing Claude accounts. `ProvidersState`, `SetupState`, `ProvidersShown`, `AccountsShown`, `AddShown` and `ClaudeAddShown` moved from `workspace/providers.rs` and `workspace/accounts.rs` to `host.rs`; `AddShown` holds the sign-in's terminal as an `AnyView`, since a view crate may not use another feature's view. The Claude account settings reach the views through a `prefs` global the app sets in `prefs::install`. `AccountError` moved from the app's account store to `tern_providers::claude_accounts`. The account switch a usage limit offers (`switch_control`) moved to `switch.rs`, and from `workspace/status_bar.rs` the usage item, its meter and share, a window's row and `provider_icon` moved to `usage.rs`. The settings page's segmented control (`choices`) moved to `tern_ui::look`, as the settings page and the Claude accounts card both draw it. `ProviderStrings` and `AccountStrings`, with the notice above the composer when its provider cannot run and its Refresh button, moved from `l10n.rs` to `crates/providers-view/src/text.rs`; five words other features show too (cancel, remove, choose, reset to automatic, and a path field's automatic) are kept in both, and `tern-ui` no longer names `NoticeKind`. The settings page, the composer's notice, the status bar and the automatic switch's notices read the providers' words there. `tern-providers` has a `testing` feature (`testing::providers`, `testing::claude_accounts`), and `cargo run -p tern-providers-view --example providers` opens the settings on them. Four parts stay in the app, with their words in `l10n.rs`: the model picker (`workspace/model_picker.rs`), which reads and changes the composer's model, the thread's settings and the server's favorites through the workspace; the status bar itself, its usage details, the banked resets and their dialogs, which read the active server's providers and refresh their limits through the workspace; the MCP sign-in (`workspace/mcp_sign_in.rs`), which tells the thread view's MCP notices how it goes and uses `tern_core::mcp`, the conversation's logic (stage 13); and the Claude account store (`claude_accounts.rs`), which keeps credentials with `saved`'s token store (stage 10). They move when the workspace hands each feature its state. No allow-list line goes: `tern-ui` still names `tern-core` types for other features' words, and `tern-docker`'s `Elapsed`.

### 10. servers (done)

- **Scope:** `tern-connections` with `servers`, `pairing`, `local_server`, `folders`, `project`, `activity` from `crates/core/src` and `saved.rs` from the app; `tern-connections-view` with `local_server.rs`, `workspace/connect.rs`, `local.rs`, `folder_browser.rs`, `presence.rs`.
- **Done:** as for devices.
- **Result:** `servers`, `pairing`, `local_server`, `folders` and `project` moved from `crates/core/src/` to `crates/connections/src/` with their tests, and the recorded `t3` CLI output from `crates/core/tests/fixtures/t3-cli` to `crates/connections/tests/fixtures/t3-cli`. From the app, `saved.rs` moved to `tern_connections::saved`, and `local_server.rs`, which runs the `t3` CLI and supervises the server tern starts, to `tern_connections::cli`, as stages 6 and 7 moved the `git` and `docker` CLI runners to their logic crates. `activity` stays in `tern-core`: the backend's session loop reports the window's presence on each connection, raced against the session, and Core cannot use a feature crate. The Claude account store maps the token store's refusal by hand, since `AccountError` and `StoreError` now live in two other crates. `workspace/connect.rs`, `local.rs`, `folder_browser.rs` and `presence.rs` moved from `crates/app/src/workspace/` to `crates/connections-view/src/`. The connect form's and the local server's functions are generic over `host::Host`, which the workspace implements in `workspace/connect.rs`: the form's and the local server's state, whether it follows a server, its notice, and connecting, following and dropping a server. The form's fields, error and pairing state moved into `connect::ConnectForm`; `LocalState`, `Phase`, `LocalSupervisor`, `finish_local_server` and `choose_cli` (from the settings page) into `local.rs`. `folder_browser::open` takes the backend and hands the workspace the browser that takes the server's answers, and `presence::Watcher` is told where its owner keeps it. The server settings reach the views through a `prefs` global the app sets in `prefs::install`. The connect form's words with the pairing and session errors, the local server's words with the retry stage 7 kept for it, the `t3` CLI's choose prompt and the folder browser's words moved from `l10n.rs` to `crates/connections-view/src/text.rs`; five words other features show too (cancel, connecting, choose path, add project and its prompt) are kept in both, and `tern-ui` no longer names `PairingError`. The local server's settings rows and the `t3` CLI row stay on the settings page, which draws them with the `git` CLI row and shares their words. `tern-connections` has a `testing` feature (`testing::local_look`), and `cargo run -p tern-connections-view --example connect` opens the connect form beside it. No allow-list line goes: `tern-ui` still names `tern-core` types for other features' words.

### 11. sidebar (done)

- **Scope:** `tern-sidebar` with `sidebar/`, `pin_order`, `snooze`, `visits`, `title`, `archive`, `selection`, `undo`, `search` and the sidebar's commands from `command.rs`; `tern-sidebar-view` with `workspace/sidebar.rs`, `archive_page.rs` and the sidebar's part of `threads.rs`; `tern-sidebar-interface` with the thread actions other features offer.
- **Done:** as for devices.
- **Result:** `crates/core/src/sidebar/` moved to `crates/sidebar/src/` as `tern-sidebar`, its `mod.rs` now the crate's `lib.rs`, and `pin_order`, `snooze`, `visits`, `title`, `archive`, `selection`, `undo` and `search` moved from `crates/core/src/` beside it with their tests. `Shell::sidebar` and `Shell::after_settling_in` became the `ShellSidebar` trait, since another crate cannot add methods to `Shell`. The commands the sidebar sends (`pin_thread`, `reorder_pin`, `reorder_active`, `unpin_thread`, `settle_thread`, `unsettle_thread`, `restore_unsettled`, `snooze_thread`, `wake_thread`, `archive_thread`, `unarchive_thread`, `mark_unread`) moved from `tern_core::command` to `tern_sidebar::command`, on `tern_core::command::new_id`; `visit` stays in Core, as `tern_core::menus::mark_read` sends it, and so do `rename_thread` and `delete_thread`, which the dialogs send. `sidebar::status::Ago` moved to `tern_core::timestamps`, as the Git views' stash list shows it too (rule 2). From `workspace/sidebar.rs`, a thread's card moved to `crates/sidebar-view/src/card.rs`: its lines and height, the project badge (which the title bar shows too), the status chip and the shelf headings. `card::card` draws a card from a `Card` the app fills in, with the agent's mark as a function, since a view crate may not use the providers' views, and the app adds what a click and a right-click do. 87 words moved from `l10n.rs` to `crates/sidebar-view/src/text.rs`: the list, its cards and footer, the sidebar's settings, a thread's menu and the archive's, the menu of picked threads, a title's regeneration, the undo notice, and the sidebar's commands in the menu bar, the key map and the palette. Words other features show too (new thread, add project, rename, delete, dismiss, mark read and unread, the server words) stay in `l10n.rs`. `tern-sidebar` has a `testing` feature (`testing::shell`), and `cargo run -p tern-sidebar-view --example cards` draws the list on it. The list itself (`SidebarList`, its rows and how they follow the servers), the search, the group headers with the project menu, the footer, a thread's menu, the archive page and the actions in `threads.rs` stay in the app: they read and change the workspace's servers, selection, picked threads, undo and notices, so they move when the workspace hands each feature its state. No `tern-sidebar-interface` yet: no feature crate offers a thread action, as the palette, the title bar and the conversation's menus are still in the app, so stage 14 adds it when the search crates need it. No allow-list line goes: `tern-ui` still names `tern-core` types for other features' words.

### 12. composer (done)

- **Scope:** `tern-composer` with `composer_menu`, `composer_attachments`, `attachments`, `drafts`, `dispatch`, `modes`, `new_thread`, `relocate` and the composer's commands; `tern-composer-view` with `thread_view/composer.rs`, `composer_menu.rs`, `attach.rs`, `queue.rs`. `provider_status` moves from `tern-core` to `tern-providers-interface`, since `new_thread` was the reason it stayed in Core (stage 9).
- **Done:** as for devices.
- **Result:** `composer_menu`, `composer_attachments`, `attachments`, `drafts`, `dispatch`, `new_thread` and `relocate` moved from `crates/core/src/` to `crates/composer/src/` with their tests, and the commands the composer sends (`send_message`, `stop_thread`, `resume_queue`, `edit_queued`, `steer_queued`, `cancel_queued`, `set_model`, `set_runtime_mode` and `set_interaction_mode`) from `tern_core::command` to `tern_composer::command`. `respond_to_approval` stays in Core, as the approvals and the composer both send it, and so do `answer_questions` and `continue_run`, which the conversation and the account switch send. The backend stores a message's attachments before it sends the message, so what it takes for them (`Outgoing`, `ChipRecord` and `context_records`) moved from `composer_attachments` to `tern_core::outgoing`, a chip's record saying whether it is an image with a `bool` where it held the composer's `Kind`; the backend no longer names a composer type, and its message calls stay where they are. `provider_status` moved from `tern-core` to `tern-providers-interface`. `modes` went there too rather than to `tern-composer`: the scheduled tasks' form offers the runtime and interaction modes as the composer does, a view crate may not use another feature's logic, and the modes are the ones a model runs in, which the interface already offers the form as `ModelChoice::runtime_modes`. From the views, what does not read the thread view moved to `crates/composer-view/src/`: reading what is picked, pasted or dropped, and an image's preview (`intake.rs`, from `thread_view/attach.rs`); an attachment's chip, a file mention's chip and the text with its chips (`chips.rs`, from `attach.rs` and `composer_menu.rs`); and the `/` and `$` menu's `CommandCatalog` (`catalog.rs`). The card (`composer.rs`), the menu (`composer_menu.rs`), the attachment strip (`attach.rs`) and the queue (`queue.rs`) stay in `thread_view/`: each is an `impl ThreadView` over the thread view's own state (the text field, the drafts, the menu's state, the thread's approvals, questions and queue, the stop and the suggestion), so they move when the composer becomes a view of its own beside the conversation, which stage 13 decides with the thread view. 45 composer words moved from `l10n.rs` to `crates/composer-view/src/text.rs`: the placeholder, the menu, the card's controls with the attachment errors, the queue, the menu items and shortcuts that steer a queued message, suggest a prompt or send the other way, the shortcut group's heading, and the settings the composer reads (prompt suggestions, skills in the `/` menu, follow-up behavior). Six words other features show too (stopping, cancel, save, and the file picker's searching, no matching files and no files) are kept in both, and `tern-ui` no longer names `AttachError`. The thread view, the menus, the palette, the key map and the settings page read the composer's words there. The model picker's words, with the permission mode's, stay in `l10n.rs` with the model picker (stage 9), and so do the questions', the approvals', the context meter's and a sent message's steer mark, which the conversation shows. `image` became a workspace dependency, which the app and the view crate share. `cargo run -p tern-composer-view --example chips` shows the chips in a text field. No `tern-composer` testing feature: no other crate's tests or examples need composer fakes. The allow list's last line goes: with the sidebar's words gone in stage 11 and `AttachError` here, `tern-ui` no longer uses `tern-core`, so `scripts/layers-allowed.txt` is empty.

### 13. conversation (done)

- **Scope:** `tern-conversation` with `thread/`, `timeline`, `work_log`, `user_message`, `tool_output`, `mcp`, `markdown`, `rewind`, `questions`, `context`, `message_rail`, `image_viewer`, `file_links` and the conversation's commands; `tern-conversation-view` with the rest of `thread_view/` and `file_panel.rs`; `tern-conversation-interface` with opening a thread or a link and a thread's title.
- **Done:** as for devices.
- **Result:** `thread/`, `timeline`, `work_log`, `user_message`, `tool_output`, `mcp`, `markdown`, `rewind`, `questions`, `context`, `message_rail`, `image_viewer` and `file_links` moved from `crates/core/src/` to `crates/conversation/src/` (`tern-conversation`) with their tests, a link's menu (`LinkItem`, `link_items`) from `tern_core::menus` to `file_links`, and `fork_thread` from `tern_core::command` to `tern_conversation::command`. `menus` keeps a thread's menu, which the sidebar and the title bar show, with `relative_path` and `path_at_line`, which the image menu and the Search tab use too, and `respond_to_approval`, `answer_questions` and `continue_run` stay in Core as stage 12 left them. `QueuedMessage` and `SentAttachment` went to `tern-conversation-interface`, which `tern-conversation` re-exports: the composer's commands take a queued message, and the composer's logic may not use another feature's logic. From the views, what does not read the thread view moved to `crates/conversation-view/src/`: `file_panel.rs` from the app, and `viewer.rs`, `images.rs` and `code_block.rs` from `thread_view/`, with the sent images' cache (`SentImage`, `SentImages`, `SentImageRef`) from `attach.rs`. The images and the viewer opened the viewer and an image's menu on the thread view and read its sent images; they now ask that of `images::ImageHost`, which the thread view implements in `thread_view/image_host.rs` with the same code, and `ImageViewer` holds the host it opens over. 109 words moved to `crates/conversation-view/src/text.rs`, 103 of them out of `l10n.rs`: the rows and their actions, the menus of messages, links, commands and images, the image viewer, code blocks, the MCP sign-in, rewinds, the context meter, a sent message's sender and steer mark, the approvals and questions, what a turn changed (with `show_changes_tooltip`, which stage 6 left in `l10n.rs`), and the file panel. Six words other features show too (copy, copy path, reveal in Finder, select all, show less, cancel) are kept in both, and Search keeps its own copies of open in tern, copy relative path and copy path with line (stage 14). The thread view, the image viewer, the file panel and the MCP sign-in dialog read the conversation's words there; the composer's menu keeps reading `l10n.rs`. `cargo run -p tern-conversation-view --example images` shows images, the viewer, an image's menu, a code block and the file panel with no server. The thread view itself stays in the app: its rows, the work log's groups, folded messages, the message rail, the approvals and questions, rewind and fork, and the composer's card, menu, attachment strip and queue are each an `impl ThreadView` over one state. That state holds the conversation's (the thread, its rows, the steps and turns opened), the composer's (`Drafts`, `Staged`, the menu's state, the text field) and Git's (`TurnChanges`); the rows draw other features' views (the account switch a usage limit offers, a scheduled task's title, the Changes tab's counts); and the composer's parts read the thread's approvals, questions, queue and run. A view crate may use only its own feature's logic and no other feature's view, so neither `tern-conversation-view` nor `tern-composer-view` can take it whole, and making the composer a view of its own would rebuild a composer that has to stay as it is. It stays in the app, where the two features meet, until the composer reads what it needs of the thread through `tern-conversation-interface`. That interface holds no way to open a thread or a link, or a thread's title, yet: the thread view, which needs them, stays in the app with the workspace that does them. No `testing` feature: `tern-git`'s test still builds a `Thread` from the recorded stream itself, now through a dev-dependency on `tern-conversation`. The allow list stays empty.

### 14. search and notifications (done)

- **Scope:** `tern-search` and `-view` with `palette`, `project_search`, `file_picker`, `search_panel.rs`, `workspace/palette.rs`, `project_search.rs`; `tern-notifications` with `notifications`, `mutes` and the macOS notification code (`notifications.rs`, `user_notifications.rs`).
- **Done:** as for devices.
- **Result:** `palette` and `project_search` moved from `crates/core/src/` to `crates/search/src/` (`tern-search`) with their tests. `file_picker` stays in `tern-core`: the composer's `@` menu matches files with it as the file picker does, and the backend sizes its file search by it, so two features share it (rule 2). The text search's call stays in `tern-backend`, as the Git calls did in stage 6: `Event::ContentsFound` now carries the ticket's number and the server's `RpcError`, which the Search tab reads into its `Ticket` and `Failure`, so the backend names only protocol and Core types. On `Backend::with_connection` a search's call would hold the connection open past the session that started it, where the session now aborts it, and its answer could arrive after a reconnect. `crates/app/src/search_panel.rs` and the pickers from `workspace/palette.rs` moved to `crates/search-view/src/` (`search_panel`, `palette`), with `ToggleCommandPalette`, `ToggleFilePicker`, `RevealPickedFile` and `FILE_PICKER_CONTEXT`. The command palette and the file picker are generic over `palette::Host`, which the workspace implements in `workspace/palette.rs`: the commands the palette lists (`commands`, which names every feature's actions and words, so it stays in the app), the shell, the threads in the sidebar's order and those the jump shortcuts open, the thread on screen, the focus the shortcuts are bound to, the backend, and opening a picked thread or project, the palette and the file picker. `JumpToThread1` to `JumpToThread9` and `jump_action` moved from `main.rs` to the new `tern-sidebar-interface`, as the palette shows a thread's jump shortcut; the app's key map binds them and the workspace handles them. The Search tab's glue (`workspace/project_search.rs`) stays in the app: it reads the panel tabs, the thread's folder and the new thread's project, sends the searches and opens a found line in the file panel, so it moves when the workspace hands each feature its state; `ToggleProjectSearch` stays in `main.rs` with it, as stage 7 kept `ToggleDocker`. `crates/core/src/notifications.rs` moved to `crates/notifications/src/lib.rs` (`tern-notifications`), and the muted threads' file from the app's `mutes.rs` to `tern_notifications::mutes`. `notifications.rs` and `user_notifications.rs` moved from `crates/app/src/` to `crates/notifications-view/src/` (`notify`, `user_notifications`) with the UserNotifications bindings, and the muted threads the window reads and changes to `tern_notifications_view::mutes`. A notification and a mute name a thread by the key the app hands them (`ServerThread::key`), since a view crate may not use `tern-connections`, and the notification setting reaches the view through a `prefs` global the app sets in `prefs::install`. No `tern-conversation-interface` edge yet: a picked file and a found line open through the host and the workspace's file panel, and a clicked notification through the workspace, which stage 13 turns into the conversation's interface. 31 search words (the palette, the file picker, the Search tab, and the search commands in the menu bar, the key map and the palette) moved from `l10n.rs` to `crates/search-view/src/text.rs`; eight words other features show too (the composer's three file states, Reveal in Finder, Open in tern and the three Copy Path items) are kept in both. 11 notification words (a notification's four titles, Mute Notifications, the menu item that turns notifications on or off, and the Notifications settings section) moved to `crates/notifications-view/src/text.rs`. The menu bar, the key map, the palette, the panel tabs, a thread's menu and the settings page read them there. `tern-search` has a `testing` feature (`testing::contents`, a fake project's lines), and `cargo run -p tern-search-view --example search` opens the command palette over `tern-sidebar`'s fake threads, the file picker, and the Search tab answered from the fake project. Notifications have no example: what they show is macOS's own banner, which needs an app bundle, and their tests post nothing. No allow-list line goes: stage 12 had emptied the list.

### 15. Finish (done)

- **Scope:** `tern-core` holds only the connection, shell and shared state; `tern-ui` holds no feature string or type; the app holds only composition. Update this page and `CLAUDE.md`'s Layout to the final graph.
- **Done:** `scripts/layers-allowed.txt` is empty.
- **Result:** what a thread's menu and the menu of picked threads offer (`ReadMark`, `read_mark`, `mark_read`, `Bulk`, `bulk`) moved from `tern_core::menus` to `tern_sidebar::menus` with their tests, and `visit` from `tern_core::command` to `tern_sidebar::command`, which stage 11 had kept in Core only because `mark_read` sent it. `crates/core/src/keymap.rs` moved to `crates/app/src/keybindings.rs`, as only the app's key map and its shortcuts settings use it. `crates/ui/src/l10n.rs` moved to `crates/app/src/l10n.rs`: every feature's text had its own table, and only the app read this one, so `tern-ui` no longer holds a table of text. As a binary the app reports fields it never reads, and four were copies other crates read already (the file picker's three words and "Choose path…"); they went. `panel` stays in `tern-core` (see What stays). No interface crate went: all three are used. This page became the final record (the crates, the graph and `crates.svg`, what stays, and the timings across the stages), and `CLAUDE.md`'s Layout keeps one line per layer. The allow list stays empty.

## Timings

### Across the stages

What each stage's PR measured before and after its move, from the table further down: the moved feature's logic tests, and `cargo build -p tern` after an edit to its logic, to one of its words and to `crates/ui/src/look.rs`. A single figure is the median of three runs; a range is two runs (stages 2 to 4). The machine's load differed from stage to stage (each stage's note says how), so read a row's before against its after, not one row against another.

| Stage | Logic tests | Logic edit, build | A word, build | `look.rs`, build |
| --- | --- | --- | --- | --- |
| 1, the check (#157) | moved nothing | 4.4 to 4.5 s (`device.rs`) | | 3.7 to 3.8 s |
| 2, `tern-l10n` (#159) | 4.0 to 5.5 → 0.8 to 0.9 s | 4.9 to 7.9 → 5.3 to 8.1 s | | |
| 3, `tern-core` (#161) | 1.5 to 1.7 → 4.8 to 5.0 s (command output into Core) | 3.9 to 4.6 → 5.1 to 6.4 s | | 3.6 → 3.6 s |
| 4, devices (#163) | 1.6 to 3.3 → 2.2 to 9.0 s | 4.9 to 5.8 → 4.7 to 5.1 s | | 4.3 → 6.5 to 7.7 s |
| 5, terminal (#167) | 2.1 → 1.6 s; command output 6.3 → 1.8 s | 7.5 → 4.5 s | | 12.3 → 4.6 s |
| 6, git (#165) | 1.3 → 1.3 s | 6.1 → 5.1 s | 4.9 → 3.6 s | 4.3 → 4.7 s |
| 7, docker (#170) | 1.2 → 1.3 s | 11.7 → 6.9 s | 6.2 → 4.3 s | 5.9 → 5.8 s |
| 8, scheduled (#168) | 5.4 → 2.1 s | 8.2 → 3.9 s | 4.5 → 3.7 s | 4.4 → 5.4 s |
| 9, providers (#169) | 4.1 → 1.9 s | 7.5 → 3.8 s | 5.6 → 4.8 s | 5.7 → 6.5 s |
| 10, servers (#171) | 4.1 → 1.5 s | 18.1 → 16.2 s | 15.0 → 10.7 s | 18.6 → 15.7 s |
| 11, sidebar (#172) | 6.5 → 2.7 s | 17.4 → 14.4 s | 18.0 → 14.6 s | 12.8 → 5.9 s |
| 12, composer (#174) | 4.7 → 2.3 s | 12.5 → 6.6 s | 6.0 → 6.0 s | 14.1 → 17.0 s |
| 13, conversation (#175) | 3.9 → 2.5 s | 18.3 → 5.2 s | 5.9 → 3.6 s | 6.7 → 7.0 s |
| 14, search and notifications (#173) | 3.7 → 2.1 s; notifications 3.7 → 1.3 s | 19.5 → 3.7 s | 13.7 → 4.6 s | 5.5 → 9.0 s |
| 15, finish | read marks 2.3 → 1.9 s; key bindings 2.0 → 3.8 s (into the app) | 18.1 → 10.2 s (read marks); 19.0 → 9.8 s (key bindings) | 18.1 → 10.2 s (an app word) | 18.2 → 15.3 s |

What got faster is what the plan was for. A feature's logic tests run in its own crate in 1.3 to 2.7 s where `tern-core`'s took 4 to 6.5 s, and they link no GPUI. An edit to a feature's logic rebuilds that feature's crates and the app, not `tern-core` and every crate above it. An edit to a word rebuilds the feature's view crate and the app, not `tern-ui` and every view crate.

### Where it got slower

- **Foundation edits.** An edit to `tern-ui` rebuilds every view crate before the app can link, and there are now twelve of them where there was none before stage 4. Cargo builds them side by side, but each is a GPUI crate with its own codegen and metadata, and the app waits for the last. On the quietest runs an edit to `look.rs` went from about 3.6 s (stages 1 and 3) to 7 to 9 s (stages 13 and 14), about twice as long, and an edit to `tern-protocol` or `tern-l10n` reaches even more crates. This was the trade for taking each feature's words and views out of `tern-ui` and the app; the design system is meant to change less often than a feature does.
- **An edit inside a view that moved** costs about a second more (stages 4, 6, 9, 11 and 13), as the view crate and then the app rebuild where the app alone did.
- **The key bindings' tests** run with the app's since stage 15, in 3.8 s where `tern-core`'s took 2.0 s, as the app's test binary is larger. Their edit rebuilds only the app now, so the build is about nine seconds shorter, which an edit pays far more often than the tests.
- **A module moved down into Core** rebuilds everything above Core, as command output did in stage 3 until stage 5 gave it a crate of its own. So only types that rarely change go down.

### Every measurement

Measured on the `dev` profile on an M1 Mac (8 cores) with a warm target folder. The edit adds a public function to one file, so the crate's API changes and everything above it rebuilds. "Build" is `cargo build -p tern`; "test" is building and running the tests that cover the file. Each figure is the range of two runs, except stages 5 and 6's (see below).

| Edit in | Build before | Build after | Test before | Test after | Split |
| --- | --- | --- | --- | --- | --- |
| a devices file | 4.5 to 7.1 s | 3.6 to 4.6 s | 4.5 to 5.8 s (`tern-client`) | 1.1 to 1.4 s (`tern-devices`) | devices logic |
| a terminal file | 5.9 to 7.0 s | 4.8 to 5.0 s | 5.1 to 6.3 s (`tern-client`) | 2.8 to 3.2 s (`tern-terminal`) | terminal logic |
| a git file (`diff.rs`) | 4.3 s | 3.9 to 4.2 s | 4.6 s (`tern-client`) | 1.3 to 3.0 s (`tern-git`) | git logic |
| `look.rs` | 3.3 to 3.6 s | 4.0 to 4.3 s | 3.1 to 3.3 s (`tern`) | 3.5 to 4.0 s (`tern`) | `tern-ui` |
| `backend.rs` | 3.5 to 4.0 s | 4.2 to 4.6 s | 3.2 to 3.4 s (`tern`) | 1.9 to 2.0 s (`tern-backend`, no tests) | `tern-backend` |
| an app view (`device_panel.rs`) | | 3.3 s | | 3.3 s (`tern`) | before the view crates |
| `locale.rs` | 4.9 to 7.9 s | 5.3 to 8.1 s | 4.0 to 5.5 s (`tern-client`) | 0.8 to 0.9 s (`tern-l10n`) | `tern-l10n` |
| command output (`terminal/mod.rs`) | 3.9 to 4.6 s | 5.1 to 6.4 s | 1.5 to 1.7 s (`tern-terminal`) | 4.8 to 5.0 s (`tern-core`) | `tern-core` (stage 3) |
| `docker/src/lib.rs` | 3.4 to 3.5 s | 3.6 to 4.2 s | 1.1 to 1.6 s (`tern-docker`) | 1.3 s (`tern-docker`) | `tern-core` (stage 3) |
| `timestamps.rs` | 4.7 to 4.8 s | 5.4 to 5.9 s | 4.1 to 4.3 s (`tern-client`) | 4.7 to 5.1 s (`tern-core`) | `tern-core` (stage 3) |
| `git/src/pull_request.rs` | 3.6 to 3.8 s | 3.8 to 5.7 s | 1.3 to 1.4 s (`tern-git`) | 1.6 s (`tern-git`) | `tern-core` (stage 3) |
| `look.rs` | 3.6 s | 3.6 s | 2.6 to 2.9 s (`tern`) | 3.0 to 3.1 s (`tern`) | `tern-core` (stage 3) |
| `devices/src/device.rs` | 4.9 to 5.8 s | 4.7 to 5.1 s | 1.6 to 3.3 s (`tern-devices`) | 2.2 to 9.0 s (`tern-devices`) | devices (stage 4) |
| `device_panel.rs` | 3.7 to 10.3 s | 4.1 to 4.9 s | 3.2 to 3.4 s (`tern`) | 6.7 to 21.2 s (`tern-devices-view`, no tests, builds the example) | devices (stage 4) |
| `backend/src/lib.rs` | 6.9 to 7.0 s | 13.9 to 14.5 s | | | devices (stage 4) |
| `look.rs` | 4.3 s | 6.5 to 7.7 s | 3.9 to 4.2 s (`tern`) | 6.8 to 8.5 s (`tern`) | devices (stage 4) |
| `git/src/diff.rs` | 6.1 s (5.0 to 33.3 s) | 5.1 s (4.2 to 6.0 s) | 1.3 s (1.3 to 7.5 s) (`tern-git`) | 1.3 s (1.3 to 2.6 s) (`tern-git`) | git (stage 6) |
| `changes_panel.rs` | 3.1 s (2.9 to 5.6 s) | 4.0 s (3.8 to 4.6 s) | 3.7 s (3.1 to 4.9 s) (`tern`) | 3.6 s (3.2 to 10.1 s) (`tern-git-view`, no tests, builds the example) | git (stage 6) |
| a Git word (`l10n.rs`, then `git-view/src/text.rs`) | 4.9 s (4.4 to 7.9 s) | 3.6 s (3.6 to 5.9 s) | | | git (stage 6) |
| `look.rs` | 4.3 s (4.3 to 5.0 s) | 4.7 s (4.6 to 6.3 s) | | | git (stage 6) |
| command output (`terminal/mod.rs`, now `command-output/src/lib.rs`) | 14.0 s (9.2 to 21.9) | 5.1 s (5.1 to 5.5) | 6.3 s (5.5 to 7.3, `tern-core`) | 1.8 s (1.7 to 1.8, `tern-command-output`) | terminal (stage 5) |
| `terminal/src/sessions.rs` | 7.5 s (6.5 to 12.4) | 4.5 s (3.8 to 10.9) | 2.1 s (1.4 to 2.5, `tern-terminal`) | 1.6 s (1.5 to 2.9, `tern-terminal`) | terminal (stage 5) |
| `terminal_view.rs` | 3.2 s (3.1 to 9.2) | 3.7 s (3.6 to 3.8) | | | terminal (stage 5) |
| `backend/src/lib.rs` | 5.8 s (5.7 to 6.9) | 5.2 s (5.1 to 5.8) | | | terminal (stage 5) |
| `look.rs` | 12.3 s (5.7 to 17.1) | 4.6 s (4.5 to 4.7) | 3.7 s (2.9 to 5.3, `tern`) | 3.2 s (3.1 to 3.3, `tern`) | terminal (stage 5) |
| `scheduled_tasks.rs` (core, then `scheduled/src/schedule.rs`) | 8.2 s (6.1 to 20.4) | 3.9 s (3.7 to 13.9) | 5.4 s (4.9 to 5.7, `tern-core`) | 2.1 s (1.9 to 2.2, `tern-scheduled`) | scheduled (stage 8) |
| `scheduled_tasks.rs` (app, then `scheduled-view`) | 6.3 s (6.1 to 13.8) | 5.6 s (5.4 to 11.1) | | | scheduled (stage 8) |
| a scheduled word (`l10n.rs`, then `scheduled-view/src/text.rs`) | 4.5 s (4.4 to 6.0) | 3.7 s (3.6 to 4.0) | | | scheduled (stage 8) |
| `look.rs` | 4.4 s (4.3 to 4.4) | 5.4 s (5.4 to 5.8) | | | scheduled (stage 8) |
| `provider_settings.rs` (core, then `providers/src/provider_settings.rs`) | 7.5 s (6.2 to 20.1) | 3.8 s (3.7 to 4.0) | 4.1 s (3.9 to 4.4, `tern-core`) | 1.9 s (1.6 to 1.9, `tern-providers`) | providers (stage 9) |
| `provider_settings.rs` (app, then `providers-view`) | 2.9 s (2.9 to 3.5) | 4.5 s (4.3 to 5.6) | | | providers (stage 9) |
| a provider word (`l10n.rs`, then `providers-view/src/text.rs`) | 5.6 s (5.2 to 13.5) | 4.8 s (4.3 to 11.5) | | | providers (stage 9) |
| `look.rs` | 5.7 s (4.8 to 15.3) | 6.5 s (5.7 to 17.9) | | | providers (stage 9) |
| `servers.rs` (core, then `servers/src/servers.rs`) | 18.1 s (17.9 to 24.9) | 16.2 s (14.7 to 22.5) | 4.1 s (4.1 to 4.2, `tern-core`) | 1.5 s (1.5 to 1.6, `tern-connections`) | servers (stage 10) |
| `folder_browser.rs` (app, then `servers-view`) | 11.8 s (6.0 to 16.9) | 15.2 s (3.6 to 15.5) | | | servers (stage 10) |
| a servers word (`l10n.rs`, then `servers-view/src/text.rs`) | 15.0 s (9.1 to 15.8) | 10.7 s (9.9 to 12.6) | | | servers (stage 10) |
| `look.rs` | 18.6 s (13.7 to 23.3) | 15.7 s (5.9 to 17.1) | | | servers (stage 10) |
| `pin_order.rs` (core, then `sidebar/src/pin_order.rs`) | 17.4 s (16.1 to 21.5) | 14.4 s (11.0 to 16.5) | 6.5 s (6.2 to 9.7, `tern-core`) | 2.7 s (2.4 to 2.9, `tern-sidebar`) | sidebar (stage 11) |
| a card (`workspace/sidebar.rs`, then `sidebar-view/src/card.rs`) | 11.3 s (10.3 to 16.4) | 15.5 s (13.6 to 16.1) | | | sidebar (stage 11) |
| a sidebar word (`l10n.rs`, then `sidebar-view/src/text.rs`) | 18.0 s (9.4 to 21.7) | 14.6 s (11.9 to 17.1) | | | sidebar (stage 11) |
| `look.rs` | 12.8 s (5.4 to 13.5) | 5.9 s (5.4 to 17.9) | | | sidebar (stage 11) |
| `composer_menu.rs` (core, then `composer/src/composer_menu.rs`) | 12.5 s (12.5 to 16.3) | 6.6 s (6.2 to 10.8) | 4.7 s (4.7 to 4.8, `tern-core`) | 2.3 s (2.3 to 2.5, `tern-composer`) | composer (stage 12) |
| what the composer takes in (`attach.rs`, then `composer-view/src/intake.rs`) | 18.7 s (11.1 to 18.7) | 12.6 s (9.3 to 17.0) | | | composer (stage 12) |
| a composer word (`l10n.rs`, then `composer-view/src/text.rs`) | 6.0 s (5.9 to 11.7) | 6.0 s (3.5 to 9.8) | | | composer (stage 12) |
| `look.rs` | 14.1 s (10.1 to 22.2) | 17.0 s (13.3 to 19.9) | | | composer (stage 12) |
| `palette.rs` (core, then `search/src/palette.rs`) | 19.5 s (17.4 to 21.9) | 3.7 s (3.5 to 11.1) | 3.7 s (3.7 to 9.3, `tern-core`) | 2.1 s (2.0 to 3.1, `tern-search`) | search (stage 14) |
| `notifications.rs` (core, then `notifications/src/lib.rs`) | | | 3.7 s (3.7 to 9.3, `tern-core`) | 1.3 s (1.2 to 1.3, `tern-notifications`) | notifications (stage 14) |
| `search_panel.rs` (app, then `search-view`) | 5.8 s (2.8 to 19.9) | 5.6 s (4.3 to 21.0) | | | search (stage 14) |
| a search word (`l10n.rs`, then `search-view/src/text.rs`) | 13.7 s (12.7 to 22.0) | 4.6 s (4.1 to 5.1) | | | search (stage 14) |
| `look.rs` | 5.5 s (5.4 to 5.5) | 9.0 s (8.0 to 13.0) | | | search (stage 14) |
| `timeline.rs` (core, then `conversation/src/timeline.rs`) | 18.3 s (8.1 to 21.7) | 5.2 s (3.9 to 12.2) | 3.9 s (3.7 to 4.2, `tern-core`) | 2.5 s (1.9 to 3.2, `tern-conversation`) | conversation (stage 13) |
| the image viewer (`thread_view/viewer.rs`, then `conversation-view/src/viewer.rs`) | 2.8 s (2.7 to 3.3) | 3.6 s (3.6 to 3.9) | | | conversation (stage 13) |
| a conversation word (`l10n.rs`, then `conversation-view/src/text.rs`) | 5.9 s (5.7 to 7.5) | 3.6 s (3.5 to 11.4) | | | conversation (stage 13) |
| `look.rs` | 6.7 s (6.4 to 6.7) | 7.0 s (6.7 to 9.3) | | | conversation (stage 13) |
| the read marks (`core/src/menus.rs`, then `sidebar/src/menus.rs`) | 18.1 s (17.3 to 20.1) | 10.2 s (9.9 to 11.2) | 2.3 s (2.0 to 2.7, `tern-core`) | 1.9 s (1.9, `tern-sidebar`) | finish (stage 15) |
| the key bindings (`core/src/keymap.rs`, then `app/src/keybindings.rs`) | 19.0 s (18.4 to 19.2) | 9.8 s (8.9 to 9.8) | 2.0 s (1.9 to 2.1, `tern-core`) | 3.8 s (3.3 to 4.2, `tern`) | finish (stage 15) |
| an app word (`ui/src/l10n.rs`, then `app/src/l10n.rs`) | 18.1 s (17.5 to 20.1) | 10.2 s (9.3 to 10.2) | | | finish (stage 15) |
| `look.rs` | 18.2 s (17.3 to 19.7) | 15.3 s (14.9 to 15.5) | | | finish (stage 15) |
| `docker/src/lib.rs` | 11.7 s (4.4 to 15.6) | 6.9 s (4.0 to 11.2) | 1.2 s (1.2 to 1.3, `tern-docker`) | 1.3 s (1.2 to 1.5, `tern-docker`, now with the CLI runner) | docker (stage 7) |
| the CLI runner (`app/src/docker.rs`, then `docker/src/cli.rs`) | 2.9 s (2.8 to 3.6); 8.3 s (3.8 to 15.2) | 3.9 s (3.8 to 5.8) | | | docker (stage 7) |
| `docker_panel.rs` | 9.8 s (3.6 to 12.1) | 3.9 s (3.5 to 5.5) | | | docker (stage 7) |
| a Docker word (`l10n.rs`, then `docker-view/src/text.rs`) | 6.2 s (5.9 to 6.6) | 4.3 s (4.3 to 5.2) | | | docker (stage 7) |
| `look.rs` | 5.9 s (5.4 to 7.7) | 5.8 s (5.1 to 5.8) | | | docker (stage 7) |

An edit that reaches the app costs about 3.4 s whatever file it is in. Splitting shortens the logic's test loop most. Moving a module down into Core does the opposite for it: stage 3's command output now rebuilds everything above Core and its tests run with Core's, so only types that rarely change go down.

Stage 4's figures were taken with Spotlight indexing (load average about 6), alternating `main` and the branch in one target folder, so they run higher than the rows above and the first run of a pair is often an outlier. What they show is the chain: an edit to `tern-backend` now rebuilds `tern-devices`, `tern-devices-view` and `tern` one after another, and an edit to `tern-ui` rebuilds `tern-devices-view` before `tern`, so both cost more than before. An edit inside a device view stays where it was, as `tern` still rebuilds after it.

Stage 6's figures are the median of three runs with the range in brackets, `main` and the branch in their own worktrees sharing one target folder. Spotlight was indexing again: the load average stayed above 3 for ten minutes of waiting and was 4.2 to 8.7 during the runs, so the first run of a series is often an outlier. An edit to a Git word now rebuilds `tern-git-view` and `tern` in place of `tern-ui`, the device views and `tern`, about a second less. An edit inside the Changes tab costs about a second more, as `tern-git-view` and then `tern` rebuild where `tern` alone did. Git logic and `look.rs` cost about the same.

Stage 7's figures are the median of three runs with the range in brackets, `main` (`eda1541`) and the branch in their own worktrees sharing one target folder, each tree built warm again before its own runs. Each run waited for the 1-minute load average to fall under 3, for at most ten minutes, while stage 8 built beside it; every run but two started under 3, and those two (the CLI runner after the move, at 4.4 and 20.9) were taken again in a second pass, where all six started under 3. The CLI runner's row shows both passes for "before"; the "after" figure is the second pass. The clear result is the Docker word: it now rebuilds `tern-docker-view` and `tern` in place of `tern-ui`, every view crate and `tern`, about two seconds less. An edit to the CLI runner now rebuilds `tern-docker`, `tern-docker-view` and `tern` where `tern` alone did, about a second more on a quiet machine, and its tests now run with `tern-docker`'s in 1.3 s. The "before" columns of `docker/src/lib.rs` and `docker_panel.rs` are noisy (one run of each near 4 s, the others 10 to 16 s), so they show no change beyond the noise; `look.rs` costs the same.

Stage 5's figures are the median of three runs, with the range in brackets. Each run waited until the 1-minute load average was under 3, but other builds on the machine, stage 6's measurements among them, pushed it up during some "before" runs (one to 8), so the "before" column is noisy; a second "before" pass, taken after the "after" runs, ran higher still (`look.rs` 32 to 61 s) and is left out. "Before" is `e3bdfb5`, `main` before stage 6 merged. The clear result is command output: its tests went from `tern-core`'s 5.5 to 7.3 s to 1.7 to 1.8 s in its own crate, and its edit no longer rebuilds `tern-core`, `tern-backend` and every feature above them. An edit to a terminal view now rebuilds `tern-terminal-view` before `tern`, so it costs a little more than when the view was in the app (3.5 to 3.6 s in the second pass against 3.6 to 3.8 s).

Stage 8's figures are the median of three runs with the range in brackets, alternating `main` and the branch, each worktree with a target folder of its own: sharing one, as stage 6 did, makes each tree rebuild what the other just built, since cargo names a workspace crate's build by its path inside the workspace. The runs waited for a load average under 3 and ran at 2.7 to 4.9, while other threads built. A schedule edit now rebuilds `tern-scheduled`, `tern-scheduled-view` and `tern` in place of `tern-core` and everything above it, and its tests run alone. A scheduled word rebuilds `tern-scheduled-view` and `tern` in place of `tern-ui` and the views under it. `look.rs` costs about a second more, as one more view crate rebuilds under the app.

Stage 9's figures are the median of three runs with the range in brackets, alternating `main` (`0401481`) and the branch item by item, each worktree with a target folder of its own. Each run waited for a 1-minute load average under 3 and ran at 2.4 to 3.0. The first run of a series is often an outlier, as the series before it left other crates' builds in the cache. A provider logic edit now rebuilds `tern-providers`, `tern-providers-view` and `tern` in place of `tern-core` and everything above it, and its tests run alone. A provider word rebuilds `tern-providers-view` and `tern` in place of `tern-ui` and the views under it. An edit inside the settings costs about a second and a half more, as `tern-providers-view` and then `tern` rebuild where `tern` alone did, and `look.rs` about a second more, as one more view crate rebuilds under the app.

Stage 10's figures are the median of three runs with the range in brackets, alternating `main` (`679a77e`) and the branch item by item, each worktree with a target folder of its own. Each run waited for a 1-minute load average under 3 and started at 1.9 to 3.0, but other threads' builds pushed the load up during the runs (it was above 30 just before), so every build ran three to four times as long as in stage 9 and the build columns are noise: a series' last run often fell back to stage 9's figures (3.6 s for the folder browser, 5.9 s for `look.rs`). The clear result is the tests: the servers logic's tests went from `tern-core`'s 4.1 s to 1.5 s in `tern-connections`, and its edit no longer rebuilds `tern-core` and everything above it. A servers word rebuilds `tern-connections-view` and `tern` in place of `tern-ui` and the views under it.

Stage 11's figures are the median of three runs with the range in brackets, alternating `main` (`679a77e`) and the branch item by item, each worktree with a target folder of its own. Each run waited for a 1-minute load average under 3 and started at 2.1 to 2.9, but other threads' builds ran beside it, so every figure runs two to four times higher than stage 9's; the last `look.rs` pair started at 17 to 18 after the ten-minute wait ran out, which makes each side's slow run. The clear result is the logic's tests: an edit to `pin_order.rs` now runs `tern-sidebar`'s tests in 2.7 s where `tern-core`'s took 6.5 s, and it no longer rebuilds `tern-core` and every crate above it, about three seconds less to build. A sidebar word rebuilds `tern-sidebar-view` and `tern` in place of `tern-ui` and the views under it, a few seconds less. An edit to a card costs about four seconds more, as `tern-sidebar-view` and then `tern` rebuild where `tern` alone did.

Stage 12's figures are the median of three runs with the range in brackets, alternating `main` (`3debc65`) and the branch item by item, each worktree with a target folder of its own. Each run waited for a 1-minute load average under 3 and started at 2.2 to 3.5, but other threads' builds pushed it up to 7.8 during some runs, so the build columns are noisy and only the composer logic's row shows a change beyond it. The clear result is the tests: the composer logic's tests went from `tern-core`'s 4.7 s to 2.3 s in `tern-composer`, and its edit rebuilds `tern-composer`, `tern-composer-view` and `tern` in place of `tern-core` and everything above it. A composer word rebuilds `tern-composer-view` and `tern` in place of `tern-ui` and the views under it.

Stage 14's figures are the median of three runs with the range in brackets, all of `main` (`b45846f`) first and then all of the branch, each worktree with a target folder of its own. Each run waited for a 1-minute load average under 3, for at most ten minutes, while other threads built; every run started at 2.7 to 3.3 but the first two `tern-search` test runs (9.9 and 5.0, after the wait ran out), and the first run of a series is often an outlier. The `tern-core` tests cover `notifications.rs` as they cover `palette.rs`, so both rows share its "before" figure. A palette edit no longer rebuilds `tern-core` and every crate above it, about sixteen seconds less to build, and its tests run in `tern-search` in 2.1 s where `tern-core`'s took 3.7 s; the notifications' tests run alone in 1.3 s. A search word rebuilds `tern-search-view` and `tern` in place of `tern-ui` and the views under it, about nine seconds less. An edit inside the Search tab costs about the same, and `look.rs` about three and a half seconds more, as two more view crates rebuild under the app.

Stage 13's figures are the median of three runs with the range in brackets, alternating `main` (`0f7c8be`) and the branch item by item, each worktree with a target folder of its own. Each run waited for a 1-minute load average under 3 and started at 2.3 to 3.0; other threads' builds pushed it up to 6.5 during a few runs, which makes each series' slow run. The clear results are the conversation logic and its words. An edit to `timeline.rs` now rebuilds `tern-conversation`, `tern-conversation-view` and `tern` in place of `tern-core` and every crate above it, and its tests run in `tern-conversation` in 2.5 s where `tern-core`'s took 3.9 s. A conversation word rebuilds `tern-conversation-view` and `tern` in place of `tern-ui` and every view crate. An edit inside the image viewer costs about a second more, as `tern-conversation-view` and then `tern` rebuild where `tern` alone did, and `look.rs` costs about the same.

Stage 15's figures are the median of three runs with the range in brackets, alternating `main` (`addcc9f`) and the branch item by item, each worktree with a target folder of its own. Spotlight was indexing the external drive the whole time, so each run waited up to two minutes for a 1-minute load average under 3, and all but two started at 2.0 to 3.0 (the others at 4.0 and 6.6). Every build ran two to three times as long as stage 13's on the same edits, so read the rows against each other. An edit to the read marks, the key bindings or an app word no longer rebuilds `tern-core` or `tern-ui` and the crates above them, and costs about half as much. `look.rs` costs about three seconds less, as `tern-ui` no longer compiles the app's text table. The key bindings' tests now run in the app's test binary, more than a second slower.

### Link settings (stage 1)

`cargo build -p tern` after adding a public function to the file, and its logic tests, with each setting in its own target folder. The link alone is the linker command `rustc` prints with `--print link-args`, run three times.

| Edit in | Today | `line-tables-only` | `-no_deduplicate` | Both | Test today |
| --- | --- | --- | --- | --- | --- |
| `devices/src/device.rs` | 4.4 to 4.5 s | 4.0 to 4.1 s | 4.0 to 5.3 s | 3.9 to 4.2 s | 1.1 s (`tern-devices`) |
| `terminal/src/sessions.rs` | 4.5 s | 4.3 to 4.4 s | 4.2 to 4.6 s | 4.1 to 4.4 s | 1.6 s (`tern-terminal`) |
| `git/src/diff.rs` | 4.2 to 4.5 s | 4.0 to 4.1 s | 3.9 to 4.2 s | 3.9 s | 1.2 to 1.3 s (`tern-git`) |
| `ui/src/look.rs` | 3.7 to 3.8 s | 3.6 to 3.8 s | 3.5 to 3.6 s | 3.4 to 3.7 s | 3.0 to 3.1 s (`tern`) |
| The link alone | 1.0 s | 1.0 s | 1.1 s | | |

The settings differ by less than two runs of the same setting do: alternating today's profile and `line-tables-only` four times gave 4.35 and 4.39 s for `diff.rs` and 3.85 and 3.88 s for `look.rs`. Tests moved by 0.1 s at most. The rest of an edit's cost is compiling the `tern` crate itself, so build time has to come from moving views out of the app (stages 4 to 14), not from the linker.
