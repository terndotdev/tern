# Server

tern runs its own server in Rust, `crates/server` (`tern-server`) over the `tern-server-<area>` crates beside it (`docs/crates.md`, "The server's crates"), ported from T3 Code's server and independent of it. This page holds the direction, how tern runs the server, and what each step had to show before it counted as done. The direction is tentative: change this page when it changes.

## Direction

- The upstream server (`upstream/apps/server`) is about 350k lines without tests. There was no big-bang rewrite: `tern-server` began as a proxy in front of the upstream Node server, answered reads from its database, then gained its own database and the provider bridge (own mode), and took the place of the upstream server at the cutover (PR 16). PR 17 removed the proxy; own mode is the only mode.
- The end state: orchestration, storage, Git, terminals, the device hub, Codex (its app-server JSON-RPC) and other agents (ACP, for example through the `agent-client-protocol` crate) run in Rust. Only Claude stays behind a thin Node adapter around the official `@anthropic-ai/claude-agent-sdk`, because that SDK is the supported way to drive Claude Code. Since step 18p that is where things stand: `bridge/` is the Claude adapter alone, with no upstream code, and how tern got there is [the bridge in tern's code](bridge-to-rust.md) (step 18).

## How tern runs it

tern runs `tern-server` as this Mac's server. It reads nothing of T3 Code's: no T3 home, no runtime file, no `t3` CLI, no pairing. Servers on other machines are paired with from the connect form and dialed at their own address ([over TLS](#servers-on-other-computers)).

```sh
tern-server --listen 127.0.0.1:0 --own <dir> --exit-with-stdin --no-dev-session --app-session
```

- **Where it is.** `tern.app` carries `tern-server` beside `tern` in `Contents/MacOS` and the packed Claude adapter in `Contents/Resources/bridge` (`scripts/bundle-macos.sh`). On Linux and Windows the binaries sit side by side with the adapter in `bridge` beside them (`scripts/bundle-linux.sh`, `scripts/bundle-windows.sh`), and on Windows the server is `tern-server.exe`. In development it is beside `tern` in cargo's target folder once built (`cargo build -p tern-server`), and it runs the Claude adapter from source once `npm ci --omit=optional` has installed its packages in `bridge/`; run so, it needs Node 22.18 or later, which runs TypeScript as is.
- **Its folder.** `server` in [tern's folder](#where-tern-keeps-its-files), which holds the database (`userdata/statev2.sqlite`), the secrets, the settings and the attachments. The first start finds no database and makes one with the baseline schema; later starts open it. **Decided on 2026-12-03 by the user: tern starts fresh and copies nothing from T3 Code** ([own mode starts fresh](server-orchestration.md#decided-own-mode-starts-fresh)). A folder an earlier tern filled with a copy keeps it.
- **Its worktrees.** New worktrees go to `~/.tern/worktrees/<repository>/<folder>` on every platform while the `worktreesDirectory` setting is empty, a short path without spaces; a folder the setting names wins. Without a home they go to the base folder's `worktrees`. Earlier versions made them there (`~/Library/Application Support/tern/server/worktrees` for this Mac's server), and the threads that work in them keep them: that folder stays managed, so files are still written there and the worktrees are removed as before. A standalone server finds the home in its `HOME`, so a scratch `HOME` keeps a test's worktrees in it.
- **Its scratch folders.** New threads without a project get folders in `~/.tern/scratch/<day>-<words>-<id>` on every platform, falling back to `<base dir>/scratch` without a home. Earlier versions kept them in `<base dir>/scratch`; startup repoints an existing No project to `~/.tern/scratch` without moving or copying its earlier folders, and those earlier threads stay managed and keep working in place.
- **Which server.** tern adds this Mac's server to the servers it follows on launch, unless the user removed it; the connect form offers "Use this Mac" while it is not followed. It is kept under the origin `ws://127.0.0.1:<port>`, where the port is the one an earlier tern saved it under, else 3773, so a sidebar entry from an earlier version keeps its place. The token saved with it is a placeholder that is never sent. The backend of that entry dials `tern-server` where it listens (`Route::Own`); every other server goes directly. Pairing from the connect form with an address on this Mac is refused, since tern runs that server itself. `TERN_SERVER` and `TERN_TOKEN` still name the one server tern dials, for development.
- **How it starts.** Off the UI thread. Port 0 lets the system pick a free loopback port; the server prints `tern-server session <token>` and then `tern-server listening on http://127.0.0.1:<port>`, and tern dials that with the session. The backend waits for the route as long as it takes (`Route::Deciding`, then `Route::Down` while the server cannot run), so it never dials an address nothing serves. tern waits up to 120 s for it to listen.
- **tern's session.** `--app-session` issues tern a session in its own database each start, revoking the one the last start issued, and prints it on standard output before the listening line. tern never logs it. `--no-dev-session` leaves out the development session `tern-server --own` prints otherwise.
- **Node.** Found like other tools ([`integrations.md`](integrations.md)): Settings, Local server, "Node path", else `PATH`, Homebrew (on Windows Node's own installer), then the newest version mise, nvm (nvm-windows there) or Volta holds, then fnm's: its default version, unless that is too old, else its newest. fnm's folder is `FNM_DIR`, else the ones fnm uses itself, `fnm` in `$XDG_DATA_HOME` or `~/.local/share` (`%APPDATA%` on Windows) and the older `~/.fnm` (and `~/Library/Application Support/fnm` on macOS). fnm puts Node on a shell's `PATH` through a link in `fnm_multishells` that goes with the shell, so tern uses and saves the path that link leads to instead. It must run the Claude adapter: Node 18.14 or later, the Claude Agent SDK's `engines`. The setting shows the version it found. Changing it starts the server again. With none to use, tern holds itself to its start screen ([Without Node](#without-node)).
- **When it stops or does not start.** When the server does not listen, a notice says why and the entry waits. When there is no Node to run it with, the start screen says so ([Without Node](#without-node)). When the server exits on its own, tern starts it again after 1 s, then 2, 4, 8 and 16 s if it keeps exiting within a minute of starting; after the fifth, a notice says it keeps stopping and where the log is.
- **How it stops.** tern holds the server's standard input and closes it when it quits; when tern crashes, the system closes it. Either way the server exits. The server moves that input aside as it starts and leaves an empty one in its place (`crates/server/src/input.rs`), so no program it starts can wait on it. It also checks every 0.5 s that tern still runs (on Windows it waits for tern's process to end), in case another process keeps the pipe open, and logging to a standard error nobody reads any more never stops it. It clears the signal mask it inherits, since a GPUI background thread blocks SIGTERM and SIGINT and a child keeps that mask, so a SIGTERM stops it at once. Its output goes to `tern-server.log` in tern's folder.
- **Its memory.** On macOS tern starts the server with `MallocSpaceEfficient=1`, which has the system's allocator give pages back as they empty. Without it the allocator keeps most of the pages a burst of thread reads freed (#615). The server drops the variable first thing, so terminals, agents and commands do not inherit it. Apple does not document the variable, so measure again after a major macOS release: compare dirty and swapped sizes in `vmmap -summary`, not `phys_footprint`, which comes out lower than the live heap in this mode. `mimalloc` and `jemalloc` as the server's global allocator held more than the system's, also when set to purge at once, and `malloc_zone_pressure_relief` released nothing. A server started by hand runs without it.
- **Skills.** The skills the user writes in Settings, Skills, are the server's `customSkills` setting, by name. The server writes each one to `userdata/skills` when it starts and whenever the setting changes, as `<name>/SKILL.md` in both `.claude/skills` and `.agents/skills`, the two folders agents look for skills in, and removes the folders of skills no longer there (`tern_server_provider::custom_skills`). A driver whose `Metadata::receives_custom_skills` is set hands the folder to every session the way its agent takes one: as an additional directory while it holds a skill, where the agent reads one of the two folders, or as an extra skill root (`skills/extraRoots/set` of a Codex app-server; one that predates the method goes without). So every account, home and profile of the agent has them, and no agent's own config folder is written. Those drivers' snapshots say `receivesCustomSkills`, which the Skills section reads, and after a change the server checks their instances again, so their lists of skills show what a new thread gets.
- **Global skills.** The skills an agent keeps in its own folder for every project are its own, not tern's, and the server changes them only when the user does so in Settings, Skills (`provider.skills.list`, `read`, `create`, `update` and `delete`, `tern_protocol::global_skills`). The driver names the folders (`Instance::skill_folders`), in the order its agent reads them: `skills` of the config folder for Claude, which an account's folder links; `skills` of the shared `CODEX_HOME` and then `~/.agents/skills` for Codex; `config/skills` and `antigravity-cli/skills` of `~/.gemini` for Antigravity. A new skill goes to the first, since other agents may read the second. An instance with folders says `managesGlobalSkills` on its row; the rest answer `unsupported`. The rules hold in the server, whatever the app sends (`tern_server_provider::global_skills`):
	- A call names a folder by the path the list gave, and a skill by one plain folder name. Anything else, such as `..` or a path, is refused.
	- A skill that is a link, or whose `SKILL.md` is one, is listed but never read, written or deleted, as it may lead anywhere. The folder of skills itself may be a link, since the user or tern set it up.
	- An edit replaces the whole `SKILL.md` and carries the revision that was read, so one made elsewhere meanwhile is not lost. Deleting a skill removes its folder with every file in it.
	- Listing and reading need `providers:manage`. Creating, updating and deleting need `orchestration:operate` too, as a skill tells an agent what to run on this machine.
	After a change the server checks every instance that reads the folder again, so their rows list it.
- **Hooks.** The hooks the user writes in Settings, Hooks, are the server's `customHooks` setting, by id: an event of the subset the agents share (`beforeTool`, `afterTool`, `userPrompt`, `stop`, `sessionStart`), a tool matcher for the tool events, the command, a timeout of 1 to 600 seconds, and the agents it runs in, every agent with the event when it names none. `tern_protocol::hooks::AGENTS` says which events each agent has and its own name for each. The settings refuse a hook an agent it names cannot run, and saving one needs `providers:manage` and `orchestration:operate`, since its command runs on this machine in every session. The server writes them to `userdata/hooks` when it starts and whenever the setting changes, in each agent's format (`tern_server_provider::custom_hooks`), and each session reads its agent's as it starts, so no agent's own config folder is written:
	- Claude: `claude.json`, the `hooks` of the flag settings a query starts with, after those of a `--settings` launch argument. Claude Code runs them beside the hooks of the user's and the project's settings files.
	- Codex: `codex.json`, the `hooks` of each thread's config overrides, with `hooks.state` trusting each one by the hash Codex computes for it, since Codex skips a hook outside managed policy until its hash is trusted. They are the session's layer, so the user's own trusted hooks keep running and their trust stays in the user's `config.toml`. A `-c hooks.<event>` launch argument of the user's is replaced by tern's for the same event.
	- Antigravity: `antigravity/.agents/hooks.json`, a workspace hooks file, in a folder each session gets as an additional directory while it holds a hook, in either mode. That folder, `userdata/hooks/antigravity`, holds nothing else, since the agent may read and write in it. agy has no per-session hooks option, and its global file is in the user's `~/.gemini` in the existing mode.
	The drivers in that table stamp `receivesCustomHooks` on their rows, and each row lists the hooks its agent runs from its own files (`hooks`): Claude's from the account folder's `settings.json`, Codex's from `hooks/list` (on, trusted or managed, outside the session's layer), and Antigravity's from the profile's global `config/hooks.json`.
- **Settings.** Settings, Local server, has the Node path only. The settings that paired with, started and fronted the server tern used to connect to are gone, and the keys they left in tern's `settings.json` are dropped when it is next written.
- **The code.** `tern_connections::front` decides which server tern runs and runs the process, GPUI-free and tested; `tern_connections::local_server` names this Mac's entry and when to start the server again; `tern_connections::node` finds and checks Node; `tern_connections::node_lock` says when the lack of one holds tern to its start screen. `tern_connections_view::front` gives each followed server's backend its route and restarts the server; `tern_connections_view::local` adds this Mac's entry; `tern_connections_view::node_lock` is the start screen without Node. `tern_backend::Route` dials and moves the connection.

### Without Node

Without a Node it can use, tern cannot start the server on this computer, and nothing past the start screen works without a server. So tern holds itself to its start screen until there is one (#1550). `tern_connections::node_lock::locks` is the one place that decides it:

- **Only the lack of Node locks tern:** none found, one older than 18.14, or a chosen path that does not run. A server that waits to start again, does not listen or keeps stopping does not.
- **Only when this computer's server is the only one tern follows.** A server on another computer runs its agents there, so tern stays open, and a notice says why this computer's server is missing. It counts from when it is added, connected or not, so a network that comes and goes does not lock tern. `TERN_SERVER` counts the same way.
- **Only as the server starts.** One that already runs goes on when its Node is removed, and tern finds out at the next start.

tern starts the lock once a look for Node has come back with none, never while it looks, so nothing flashes as tern launches or the server starts again.

It looks again, and starts the server, when the Node path changes, when the user comes back to tern's window, when they press "다시 확인", and when this computer is added again. It does not look on a timer.

What the user sees is in [UI](ui.md#start-screen-without-node). The lock changes the window and nothing else. tern sends no server a command to stop what runs there, and the thread on screen, what its composer holds, its panel and the edits not saved stay in memory and show again once tern lets go.

### Preventing idle sleep

In **Settings → General → Power**, choose when the connected server should stay awake while agents work. The server saves `preventSleep` in its own `userdata/settings.json`. **Only when plugged in** (`pluggedIn`, the default) requires a known external power source. **Always** (`always`) includes battery power and can drain the battery. **Off** (`off`) releases the request even during a turn.

The server holds one request across threads, including scheduled and web turns, running commands and background tasks. Closing a client leaves that work running. A queue, a passive monitor or a wait for approval or a reply alone does not keep the server awake. When work stops or the server shuts down, it releases the request. Power checks run every five seconds during work in the default mode. Unavailable power information or a refused request generates a server log warning and a retry while work continues.

The request leaves screen blanking and locking alone. It does not change system settings or override a decision to sleep. The operating system has the final say.

- macOS uses IOKit's `PreventUserIdleSystemSleep` assertion.
- Linux uses UPower for power status. On KDE Plasma the server asks PowerDevil to prevent automatic suspend so the battery widget can identify tern. If PowerDevil is unavailable, and on other desktops, it requests suspend prevention through the [Inhibit portal](https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.Inhibit.html). A headless server may have neither service. Plasma and GNOME decide how to handle a manual suspend.
- Windows uses [PowerRequestSystemRequired](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-powersetrequest). On battery, Modern Standby can end the request five minutes after the system sleep timeout. Explicit sleep also ends it.

### Where tern keeps its files

`tern_core::dirs` gives each OS its own place. `config` holds what the user chose: `settings.json`, `server.json` and `muted-threads.json`. `data` holds the rest: `server`, `tern-server.log`, `window.json`, `crashes` ([crash reports](crash-reports.md)), the Claude accounts' folders and list, and tokens kept in a file.

| | `config` | `data` |
| --- | --- | --- |
| macOS | `~/Library/Application Support/tern` | the same |
| Linux | `$XDG_CONFIG_HOME/tern`, else `~/.config/tern` | `$XDG_DATA_HOME/tern`, else `~/.local/share/tern` |
| Windows | `%LOCALAPPDATA%\tern` | the same |

- **Linux before 1.20261226** kept both in macOS's folder. A computer that has `~/Library/Application Support/tern` keeps using it and nothing is moved: the database and the settings hold absolute paths into it, such as the Claude accounts' folders. The new folders win once they hold `settings.json`, `server.json` or `server`, so an older tern run later does not hide them. `~/.local/share/tern` alone does not count, since the browser preview kept its data there before.
- **The home folder** is `HOME`, else `USERPROFILE` on Windows, which sets no `HOME`. tern-server reads it from the standard library.

A backup file takes them to another computer without a credential ([moving tern](backup.md)).

### Credential storage on Linux

The desktop app saves connection tokens in the default collection of the desktop's Secret Service. When the keyring is unavailable, the app cannot reconnect using a saved token. A new pairing can still connect for the current run, and the app warns that it could not save the connection. The app removes a legacy token from its file only after it confirms the keyring copy. To restore saved connections, start or unlock the keyring and restart tern.

For isolated development and tests, `TERN_KEYCHAIN=off` explicitly selects `tokens.json` in tern's folder. Use it with a scratch `HOME`. The default mode has no automatic file fallback.

`tern-server` stores credentials from its settings in `<base>/userdata/secrets/`, beside the redacted `<base>/userdata/settings.json`. The desktop-launched server uses `server` in tern's folder as its base. For a standalone server, the base is the directory passed to `--own`. This file store works without Secret Service or a desktop login.

### Credential storage on Windows

The desktop app saves connection tokens in the current user's Windows Credential Manager. It removes an older token from `tokens.json` only after reading back the saved credential. When Credential Manager is unavailable, tern reports the error and keeps the old token for a later retry.

For isolated tests, use `TERN_KEYCHAIN=off` with scratch `HOME`, `USERPROFILE` and `LOCALAPPDATA` to use `tokens.json` alone.

### Hiding installed programs from a test server

`TERN_INSTALLED_PATH=off` keeps `tern-server` to the `PATH` it was started with. It then leaves out what the login shell adds, and on Windows the `PATH` in the registry and the folders installers use, through which it would find the agents' CLIs of the person who runs a test. Any other value does nothing. A server in a test is started through `common::server` (`crates/server/tests/it/common.rs`), which sets it.

## Servers on other computers

tern reaches a server over TLS, at an `https://` or `wss://` address. Plain `http://` and `ws://` go only to this computer: `localhost`, `127.0.0.0/8` and `::1`. Any other plain address is refused before anything is sent to it, on the local network too, since a session can run commands and write files.

- **Setting one up.** `tern-server` itself speaks plain HTTP. Start it with `--listen-remote 127.0.0.1:3781` ([The remote listener](#the-remote-listener)), put a reverse proxy with a certificate in front of that address, and mint the code with `tern-server auth pairing create --base-dir <dir> --base-url https://<address>`. The proxy passes WebSockets and the `Host` header on, and adds the client's address at the end of `X-Forwarded-For`. An address typed without a scheme is taken as `https://`.
- **Certificates.** One counts when an authority the computer trusts signed it, as the system's own store says (`SSL_CERT_FILE` and `SSL_CERT_DIR` replace the store). So a private authority works once the user adds it to the system. The store is read when a server first needs it and again after a certificate was refused, so an added authority counts without restarting tern. A removed one counts until tern restarts.
- **A server saved with a plain address.** An earlier tern could pair with one. It stays in the list, tern does not dial it, and a notice says to remove it and pair again with an encrypted address.
- **Redirects and proxies.** Requests to a server follow no redirect, which could lead to plain text. Requests to this computer go around the proxy that `HTTP_PROXY` and the like name.
- **The code.** `tern_core::transport` holds the rule and opens every socket and request to a server, so a new one goes through its `websocket` or `agent` as well.

### The remote listener

`--listen-remote <address:port>` opens a second listener for clients on other computers (`crates/server/src/own/remote.rs`; the rules are in `crates/server-auth/src/remote.rs`). It takes only a loopback address: whatever faces the network in front of it ends TLS on this computer. The listener for this computer (`--listen`) keeps every route, so never put a proxy in front of that one. How a phone may reach this listener without a proxy of the user's own is designed, not decided, in [Remote access](remote-access.md).

- **Its own routes.** The router names what a remote client needs: the web client, the environment descriptor, pairing, tickets, signing out, `/ws`, thread history, assets and the device hub. A route added to the other listener is not reachable here until someone adds it. `/mcp` is not here, and neither are the routes that [administer devices](#paired-devices). The descriptor, which anyone may read, leaves out this computer's name and model.
- **What a session may do.** Whatever it was granted, a session here never has `settings:write`, `providers:manage`, `environment:maintain`, `access:*` or `relay:*`, and a code traded here grants none of them. The session of tern's own app is refused, as are the calls that only the app on the server's computer makes (`macApp.share` and the like).
- **What a device gets.** `auth pairing create` grants the least by default, and `--access` picks more:

  | `--access` | Adds | Scopes |
  | --- | --- | --- |
  | `read` (default) | Reads projects and threads | `orchestration:read` |
  | `reply` | Starts threads, sends messages, answers approvals. Agents it starts run in the mode it picks, so it can run code on this computer | `orchestration:operate` |
  | `full` | Terminals, files, Git, the browser tab, usage | `terminal:*`, `filesystem:*`, `source-control:write`, `preview:operate`, `diagnostics:read` |

  `--scope` grants exactly the scopes it names instead, for a client on this computer.
- **Other sites.** A request whose `Origin` is not the server's own `https://` address is refused with 403. Apps send no `Origin`. Assets are left out of this: the signed address is their credential, and an agent's page runs with an origin of its own.
- **Limits** (`crates/server-auth/src/remote/limits.rs`). They count by the client's address, an IPv6 one by its /64. Devices of a tailnet share one /64, so there (`fd7a:115c:a1e0::/48`) each address counts by itself.
  - Pairing: 10 attempts at once and 10 more a minute. After 5 wrong codes in a row the address waits 30 seconds, and twice as long after each further one, up to an hour. While it waits its codes are not looked at. All addresses together may try 120 codes at once and 120 more a minute.
  - Credentials: a device with a good one is never kept out by what others at its address tried. After 20 refused in a row, the address is told to wait.
  - Tickets: 120 at once and 120 more a minute.
  - A limited request gets 429 with `Retry-After`. At most 256 connections without an open socket are served at once, and one that stays silent for 30 seconds is closed.
  - Behind a proxy that adds no address, all clients count as one, so one of them can use up pairing for the others.
  - They are kept as long as the server runs. Turning the listener off and on forgives nobody.
- **Revoking** a session closes its sockets and device streams at once, and the addresses of files it got stop working with it ([Paired devices](#paired-devices)).
- **Behind the tailnet helper.** tern's helper ([Remote access](remote-access.md#the-helper)) gets a listener of its own on a free loopback port, and with it a secret, both new for each of its starts (`Remote::listen_to_helper`). Nothing starts the helper yet.
  - A connection there begins with a header that names the visitor and holds the secret (`crates/server-auth/src/remote/proxy_header.rs`). One without it within 5 seconds is closed without an answer, since any program on this computer can connect.
  - The visitor is who the header says. `X-Forwarded-For` is the visitor's own there and is dropped. `Host` and `Origin` arrive as sent, and are checked as above.
  - Routes, sessions and limits are the same, and whoever has to wait at one listener waits at the other. Each starts and stops without the other.

### Turning the remote listener on and off

The listener starts and stops while the server runs, so remote access needs no restart that would cut the turns agents are in (`crates/server/src/own/remote/listening.rs`, `control.rs`). `--listen-remote` starts it with the server, as before. The server does not remember the choice: without the flag it starts with the listener off. No screen calls these routes yet.

| Route | Scope | Takes | Answers |
| --- | --- | --- | --- |
| `GET /api/remote-listener` | `access:read` | | `listening`, and `address` or null |
| `POST /api/remote-listener/start` | `access:write` | `address`, such as `127.0.0.1:3781`, or port 0 for any that is free | The same, once it listens |
| `POST /api/remote-listener/stop` | `access:write` | | The same, once it is off |

- **Who may.** A session on the listener for this computer. The remote listener has none of these routes, and a session there never holds the scopes. They are the scopes that letting a device in takes, not `settings:write`, since both decide who may reach the server from outside.
- **Stopping** closes the listener and every connection that came in through it: requests, answers and files on their way, sockets and device streams, and one that is just being accepted or upgraded. The connection itself is cut, below HTTP (`cut.rs`), so nothing it turned into can outlive the listener. Then the port is free again. Clients on this computer, turns, terminals and workflows go on, also those a remote client started. Paired devices stay paired and connect again once it is on.
- **Starting** takes a loopback address only. Starting what already listens there changes nothing. While it listens on another address, the call is refused (409, `already_listening`): stop it first.
- **A start that fails**, on a port something else has (409, `address_in_use`) or an address that is none (400), leaves things as they were. The answer says why in `detail`.
- **Calls at once** are done one after the other. A client that hangs up in between does not leave one half done.

### Paired devices

A person on this computer lists the devices that may connect, revokes one and lets another in, on the running server (`crates/server-auth/src/access/admin.rs`, `access/devices.rs`). These are HTTP routes with a session's bearer token, on the listener for this computer alone. The remote listener answers them 404, and a session there never holds the scopes they need. No screen calls them yet.

| Route | Scope | Takes | Answers |
| --- | --- | --- | --- |
| `GET /api/auth/clients` | `access:read` | | `clients`: for each `sessionId`, `label`, `access` (`read`, `reply`, `full`, or null for other scopes), `scopes`, `issuedAt`, `expiresAt`, `lastConnectedAt`, `connected`, and `current` for the one that asks |
| `POST /api/auth/clients/revoke` | `access:write` | `sessionId` | `revoked`: false when the session had ended before or is unknown |
| `POST /api/auth/pairing-token` | `access:write` | `label`, `access` (`read` unless given), `ttlMs` (5 minutes unless given, a day at most), all optional | `credential`, the code, with `id`, `label`, `access`, `scopes` and `expiresAt` |

- **What counts as a device:** a session that a pairing code was traded for, until it is revoked or expires. The session of tern's own app is none, since revoking it would cut off the app that asks. Neither are the sessions the server prints for development (`tern-server --own` without `--no-dev-session`). They are not listed, and revoking one is refused with 403 (`not_a_paired_device`).
- **One's own session** is not revoked here (403, `current_session_revoke_not_allowed`), since the answer would never arrive. Signing out ends it.
- **A code grants no more** than the session that asks for it holds.
- **Labels** come from other computers. The list gives each as one line of at most 100 characters, without control characters or ones that turn the direction of text. It is still text someone else wrote: show it as plain text.
- **Nothing here holds a secret** but the answer with the new code, which is not logged.
- **Signing out:** `POST /api/auth/session/revoke`, on both listeners, ends the session whose token the request carries and answers 204. It takes no body, so it can end no other session. Any other token gets the 401 every route gives, and counts towards the limit on credentials. The app's own session cannot sign out this way.
- **What ends with a session:** its sockets and device streams at once, its tickets, and the addresses of files and uploads it was given, which name the session in their signature. A file that is already being sent is sent to its end, and agents it started go on. The app's own addresses name no session and last until they expire: an hour, or up to an hour and a half for an HTML attachment.
- **Only the running server closes connections.** A revocation another process writes to the database is seen at the session's next request, and does not close an open socket.

## Pages of a thread on another computer

An agent's HTML file opens in the browser tab of the user's computer (`docs/ui.md`, "An agent's file"), and so does one a link in the conversation names (`docs/ui.md`, "Files and links"). When the thread's server runs on another computer, the tab cannot read the file, so the app asks that server for a URL with `assets.createUrl` and a `workspace-file` resource (`threadId`, `path`), and opens it as a web page. The kind is upstream's (`assets/AssetAccess.ts`); the code is `crates/server-assets/src/workspace.rs`.

**Decided in #1280: the signature covers the thread's folder, and each request is checked against it.** The URL is `/api/assets/<claims>.<signature>/<the page's path in the thread's folder>`. A relative URL in the page, `css/app.css` or `../shared/logo.svg`, keeps the signed part, so the browser asks for the file with the same signature and no session. Upstream signs the page's own folder, which breaks a page that loads from beside it. A page that opens on this computer reads the whole thread's folder (#1277), and an agent should not have to know which computer its thread runs on.

- **Who gets one.** A session with `filesystem:read` (`crates/server-auth/src/scopes.rs`), which may read every file of the account anyway. The URL lasts an hour and is opened without a credential, so whoever has it can load what it covers until then, or until the session it was made for ends ([Paired devices](#paired-devices)). After that a reload shows that the address has expired, and opening the file again makes a new one.
- **Which page.** An HTML or PDF file or an image inside the folder the thread works in: its worktree, else its project's folder. `..` and links are followed first, as #1277 does on this computer. A file outside the folder, a folder, a missing file and another type are refused with upstream's error for each and a `message` that says what to pass instead. On Windows a path on a share is refused before it is looked at, unless the thread's folder is on that share, since looking makes Windows sign in to the share's host.
- **What the page loads.** The server looks the file up again for every request, follows its links, and serves it only from inside the thread's folder, so a link changed after the URL was made leads nowhere. It serves the types upstream lets a page load: HTML, CSS, JavaScript, images, fonts, audio, video and PDF. Hidden files and folders are left out, except below the page's own folder when that one is hidden. So a page cannot load `.env`, `.git` or a JSON file, although the signature covers the whole folder. The URL of a PDF or an image serves that file alone.
- **What the page may do.** It is served with the sandbox policy of every HTML asset, as upstream does: scripts run, and the page has an origin of its own, so it reads no cookies or storage and cannot call the server as the user. `Cache-Control: private, no-cache` has a reload ask for the file again, since the URL stays the same while the file changes.
- **A server without the kind**, such as a `tern-server` from before #1280, refuses the resource or cannot read the request, and so does a session without `filesystem:read`. The agent is then told that the file is on another computer and to use `html_preview` and `html_render` (`FILE_ELSEWHERE` in `crates/preview/src/automation.rs`). A file the server refuses is told to the agent in the server's own words. A link shows the file's source in the file panel instead. A link to a file outside the thread's folder, which this kind refuses, asks for a `media-file`, which serves the page alone.

Not ported, since tern's tab does not use them: the revision that tells an unchanged page from an edited one, the script that keeps the scroll position, the image's size, and office files, archives and fonts as pages.

## Moving a project's folder

A project keeps its folder by its path. After the user moves or renames it, `projects.mutate` with a `project.update` that has a `workspaceRoot` points the project at the new place (`crates/server-projects/src/relocate.rs`). T3 Code's contract takes the field as well, but none of its clients sends it, so what comes along is tern's own. The project keeps its id, its threads and its settings. The server moves no file of the project.

- **What comes along, with the change itself:** the folders of threads that work inside the project's (such as a worktree in it), the folders of all its checkpoints, so what a thread changed before still shows, the folders the project tracks, the task folders of worktree launches, and the folders that its scheduled tasks and the worktrees of its workflow runs name. A path is rewritten only when it is in the new place and no longer in the old one, so picking a copy leaves the old one's records alone. A thread keeps the time of its last work.
- **Worktrees** name their repository by its full path, so Git finds none of them after a move. `git worktree repair` runs in the repository for those that lost it. The answer names each that Git still cannot use, with what Git said.
- **Agents.** A session an agent keeps open between turns is closed, since its process works in the old folder. The next turn opens one in the new folder and has the agent resume its own session there. Codex is given the session's id with the new folder, and an ACP agent `session/load` with it. Claude Code takes the id too, and a session begun in the old folder went on in the new one with 2.1.352. An agent that cannot resume it goes on as after any lost session ([Letting go of sessions](server-orchestration.md#letting-go-of-sessions)): the thread says so and hands its conversation over.
- **Claude's memory** (`relocate/memory.rs`). Claude Code keeps it in `projects/<name>/memory` of its config folder, named after the repository's own checkout, which all its worktrees share, or the project's folder outside Git. It is copied to the new name in the config folder of each Claude account on the server, once where several share one `projects`. The old one stays. An empty folder counts as no memory. One with files in it is never written over: both stay, and the answer says where. A copy that fails leaves nothing behind and does not undo the change. Nothing is copied while another project is still in the old repository, or when the project was a worktree made beside a checkout, whose memory is the checkout's. Claude Code does not document the name, so one function keeps the rule, and a folder it does not find means that there is nothing to copy.
- **Refused**, with nothing changed and the reason as `folderRefusal` in the error (`tern_protocol::project::FolderRefusal`): the folder is not there or is no folder, it only holds a repository's worktrees, another project has it under any name, an agent or a background command of one of the project's threads is running, a step of a workflow about the project is running, or a terminal of a thread is open in the old folder. What runs is looked at again in the transaction that changes the folder.
- **Another repository** is refused the same way until the user says it is right (`allowOtherRepository`). The old folder is usually gone, so the server knows the repository by the checkpoints of the project's threads, the worktrees it lists, the hosted repository it last saw, and, when the old folder is still there, by a shared history. A project that nothing says was in Git is not asked about. A folder of another repository is no move: only the project's own folder changes.
- **An older server** does not say `projectFolderChange` among its capabilities, and tern asks to update it instead of sending the change. The answer to a change carries `folderChange`, and one without it does not count as done.

A turn whose project folder is not there fails with the code `project_folder_missing`, which the app offers the change on.

## Thread resource samples

`tern.threadResources.subscribe` takes one thread ID and requires `orchestration:read`. One sampler reads local process trees every two seconds while any client follows them. It sums CPU and memory for the thread's provider and PTY roots, with a separate reading and thread count for each shared Codex app-server. The Claude bridge already supplies its CLI PID through `query.spawned`, which the server keeps with that query. The wire reports totals without process IDs, paths or command lines. Older servers refuse the method as unknown, so the client leaves the resource section out.

**Memory is what the system's own monitor counts** (`tern-process-memory`), not resident memory, which holds the clean pages of every file a process maps. The app reads itself the same way, and `residentBytes` on the wire carries it under its first name.

| OS | Reading | Monitor it matches |
| --- | --- | --- |
| macOS | `ri_phys_footprint` of `proc_pid_rusage` | Activity Monitor, Memory; `top`, MEM |
| Windows | `PrivateWorkingSetSize` of `GetProcessMemoryInfo` | Task Manager, Memory |
| Linux | `RssAnon` and `RssShmem` in `/proc/<pid>/status` | GNOME System Monitor, Memory, which leaves the shared memory out too |

A process the system does not say this about keeps its resident memory: another user's process on macOS or Windows, any process on Windows before its September 2023 update, or on a Linux kernel without those fields. Only the server and the processes under it are asked about.

`tern.performance.subscribe` requires `orchestration:read`. Its `usage` stream reuses the process sampler for the server process, provider and terminal trees, and machine totals. Shared roots are counted once in provider totals and divided among their owning threads for the pressure ranking. The separate `pressure` stream sends changed levels and, during severe pressure, up to three of the heaviest agents. Linux reads memory and CPU PSI. macOS reads the kernel's memory pressure level. Both use load average with CPU utilization when CPU PSI is unavailable. Windows checks the low and high memory notifications (low means severe, neither means elevated) and combines the processor queue per CPU with CPU utilization. These are instantaneous readings, so a rise needs two consecutive samples. On all three systems a missing reading keeps the previous level for that resource until six consecutive misses clear the stale warning. Other platforms report pressure monitoring as unavailable.


## Former names

What tern writes, sends and shows is named tern. Until #910 much of it kept the names of T3 Code, which tern is ported from, and a name that is stored or that an older client sends is still read:

| Where | Today | Read too |
| :-- | :-- | :-- |
| MCP servers and tools in stored threads | `tern`, `tern-direct`, `tern_thread_read` | `t3-code`, `t3-code-direct`, `t3_thread_read` |
| Links in messages | `tern-thread://`, `tern-context://` | `t3-thread://`, `t3-context://`, and `t3-citation://`, which tern never writes |
| An MCP app in a tool's output | `ternMcpApp` | `t3McpApp` |
| An ACP agent's saved options | `_tern/session-mode`, `_tern/empty` | `_t3/session-mode`, `_t3/empty` |
| Checkpoints' Git refs | `refs/tern/orchestration-v2/checkpoints/` | `refs/t3/orchestration-v2/checkpoints/` |
| When `HEAD` last moved, in a checkpoint's message | `Tern-Head-Moved-At` | `T3-Head-Moved-At` |
| A branch's base, in the Git config | `branch.<name>.tern-merge-base`, `tern-merge-base-ref` | `t3-merge-base`, `t3-merge-base-ref` |
| Temporary worktree branches | `tern/<8 hex>`, `tern-<8 hex>` | `t3/`, `t3-` and `t3code/` |
| A fork's pull request, checked out | `tern/pr-<number>/<branch>` | `t3code/pr-<number>/<branch>`, when it is already there |
| A project's settings file | `tern.json` | `t3.json`, when there is no `tern.json` |
| The file that picks a folder's VCS | `.tern/vcs.json` | `.t3code/vcs.json` |
| A setup script's variables | `TERN_PROJECT_ROOT`, `TERN_WORKTREE_PATH` | `T3CODE_PROJECT_ROOT`, `T3CODE_WORKTREE_PATH`, set as well |
| The permission modes Antigravity last offered | `tern-runtime-modes.json` | `t3-runtime-modes.json` |
| HTTP headers | `x-tern-orchestration-protocol`, `tern-mode-limit` | `x-t3-orchestration-protocol`, `t3-mode-limit` |
| The environment's route | `/.well-known/tern/environment` | `/.well-known/t3/environment` |
| A pairing code's token type | `urn:tern:params:oauth:token-type:environment-bootstrap` | the same under `urn:t3:` |

- A former name is never trusted: only a server under today's name counts as tern's own when a call asks for approval.
- Names that live only in a running process, such as the agents' environment variables, have no former form.
- What names upstream itself keeps its name: the model manifest and its `t3CodeRange`, the license, the recording scripts and the notes on where code was ported from.

## Order of the move

The steps as they were taken; steps 1 to 7 are done. Each step moves a group of methods whose state Rust can own without sharing it with upstream. Two servers never write the same state.

1. **The proxy and `server.probe`.** `server.probe` takes nothing, reads nothing and answers the server time, so it is the smallest RPC Rust can answer exactly. It is the one clients use to check that a socket still works, so the Rust answer waits for upstream to answer a `Ping` first: a stalled upstream still fails the probe and the client still replaces the socket.
2. **Stateless reads.** Host resources, filesystem browsing, and project file reads and search. They only read the disk, and file search is one of the hottest paths, so it gains the most from Rust. Each takes its folder as `cwd`, so no upstream state is read. File search runs the same fff core upstream does (`fff-search`, the version upstream's `@ff-labs/fff-node` ships), so ranking matches; Rust keeps its own indexes and rescans one after a `projects.writeFile` upstream completes, as upstream does after its writes. `workspace.listFolders` and `workspace.scanFolders` stay upstream: they read its project and task folder stores.
3. **Git ref listing.** `vcs.listRefs` reads a folder's branches with `git` and shares nothing with upstream, so it moves on its own. The rest of Git moves in step 6. Upstream keeps a snapshot of a repository's refs for up to two minutes and drops it after its own fetches and checkouts; Rust keeps none and reads the refs on every call, so a branch made outside T3 Code shows at once. That costs time: on macOS a call takes about 30 ms against about 8 ms from upstream's snapshot, mostly two rounds of starting `git` through the `/usr/bin/git` shim. Rust answers a folder given as an absolute path with no `.tern/vcs.json` above it, and leaves every Git failure to upstream, which words it.
4. **Auth.** It splits in two (audit in [Storage and orchestration](server-orchestration.md#auth-step-4)). First, Rust verifies the bearer tokens, WebSocket tickets and DPoP proofs upstream issued, reading the signing key and session rows read-only, so the session lookup above is only a fallback and Rust methods also answer on ticket and DPoP sockets (done). Issuing, pairing, revocation and access management move with orchestration: MCP OAuth, T3 Connect, startup pairing and the `t3` CLI all issue sessions, and only the process holding the connections can revoke them. Own mode issues and checks sessions itself, with pairing codes from `tern-server auth pairing create` ([Auth in own mode](server-orchestration.md#auth-in-own-mode)).
5. **Storage and orchestration.** The event store, projections, commands and subscriptions. Rust owns the database from here. The design, the PR order and the baseline are in [Storage and orchestration](server-orchestration.md): shadow reads of upstream's database first, then an own mode on scratch folders (`tern-server --own <dir>`) with the provider bridge (`bridge/`), then one cutover. The shadow reads serve `getTurnItem`, `getArchivedShellSnapshot`, `subscribeShell` and `searchThreads` so far, and own mode serves them from its own database.
6. **Terminals, the rest of Git, and the device hub.** They move with orchestration, in the same cutover, together with the MCP tool server upstream gives agents, because upstream's own services drive the same state these methods serve (see below).
7. **Providers.** Codex through its app-server JSON-RPC and ACP agents in Rust. Claude through its Node adapter, which is all that is left of Node. Done with step 18o of [the bridge plan](bridge-to-rust.md) (2026-12-10): the provider registry, sign-in, installation, the model manifest and usage limits run in `tern-server-providers`, and Claude, Codex and Antigravity sessions run on Rust adapters, Claude's with its SDK in a Node process. Upstream's code left the bridge in 18p (2026-12-11).
   Usage limits move with them, and the Rust server keeps them current itself: it reads a provider's limits again when one of its windows resets and when the provider's sign-in changes on disk (Claude Code's `oauthAccount` in `.claude.json`), and it never answers a sign-in check from a cache older than that change. Upstream keeps Claude's capabilities probe, sign-in included, for 5 minutes (`CAPABILITIES_PROBE_TTL` in `ClaudeDriver.ts`) unless a refresh asks for `refreshModels`, and it refreshes nothing at a reset, so tern does both from the client until then.

The order can change when tern needs a feature sooner. The rule that two servers never own the same state does not.

### What waits for orchestration

Moving only a method's RPCs would give its state two owners whenever an upstream service drives the same state. These are the ties found in upstream (paths under `upstream/apps/server/src`):

- **Terminals.** A terminal is a process with its own output stream and history, and every `terminal.*` method moves at once, since one server must own the processes. But:
  - Worktree setup and settle scripts run in upstream's terminals (`project/ProjectSetupScriptRunner.ts`, `orchestration-v2/ThreadLaunchService.ts`), and clients attach to them like any other.
  - Storage cleanup keeps a worktree that a running terminal is in (`hasTerminal` in `storageCleanup.ts`), so it would delete one under a terminal it does not know.
  - Auto-settle waits while a terminal runs a program and closes a thread's terminals when it settles (`orchestration-v2/ThreadSettlementService.ts`); deleting a thread closes them and deletes their history (`orchestration-v2/ResourceCleanupService.ts`).
  - Port discovery for previews watches terminal processes (`registerTerminalProcesses` in `preview/PortScanner.ts`).
  - Opening one reads orchestration state: the thread's worktree, which it restores when missing (`makePrepareTerminalLaunch` in `workspace/restoreMissingWorktree.ts`), and a provider instance's environment from the server settings.
- **Git status.** `subscribeVcsStatus`, `subscribeVcsBranch`, `vcs.refreshStatus` and `vcs.refreshBranch` serve one `VcsStatusBroadcaster` (`vcs/VcsStatusBroadcaster.ts`). Upstream refreshes it itself: after a turn (`orchestration-v2/RunFinalizationService.ts`), when it syncs a worktree's branch (`orchestration-v2/WorktreeBranchSync.ts`), from the agents' worktree tools (`mcp/WorktreeMcpService.ts`), after its own Git actions, and through background fetches and its auto-pull policy. Subscribers in Rust would miss every such refresh.
- **Review.** `review.getBranchCommits`, `review.getDiffPreview` and `review.getDiffFileContents` admit a folder only inside upstream's working folder or a known workspace (`review/ReviewService.ts`, `workspace/KnownWorkspaces.ts`), which it reads from its database: project roots and tracked folders, and the threads' worktrees.
- **Git actions.** Some start threads, and the worktree ones run setup scripts in terminals.
- **The device hub.** The agents' device tools (`mcp/toolkits/device/handlers.ts`) open, list, capture and close devices through the same `DeviceService` (`device/DeviceService.ts`) that `device.*` and `subscribeDeviceState` serve, so clients see sessions agents opened; deleting a thread closes its device sessions (`orchestration-v2/ResourceCleanupService.ts`). The service also reads the server settings and upstream's secrets.
- **Auth issuance.** Sessions live in the same database, several upstream services issue them, and revocation reaches only the connections of the process that writes it (see [Auth](server-orchestration.md#auth-step-4)).

## What done means for a step

- The methods it moves answer from Rust, with the same payloads, errors and stream shapes upstream sends. Frames recorded from a real upstream server are the reference (`crates/protocol/tests/fixtures`, recorded, never written by hand).
- Each method checks the same scope upstream does.
- tern behaves against `tern-server` as against upstream: threads, sending a message (Replay provider only), terminal, file search and settings. Until 2026-12-12 the `own_*` differential harnesses compared own mode with a scratch upstream on the same commands; they were removed once matching upstream stopped being a goal ([CI](ci.md#tests-that-need-node)).
- Tests cover what Rust decides: the route table, the logic of the moved methods, and their answers. Not decoding shapes or upstream's behavior.
- Upstream no longer serves the moved methods' state.
