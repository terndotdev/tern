# Claude accounts

tern keeps several Claude accounts, each signed in with Claude Code's own `claude auth login` in a Claude Code config folder of its own, and switches Claude between them by the folder it runs with. When one hits its usage limit, the user can switch to another and carry on in the same sessions. tern never reads, keeps or writes a Claude credential: Claude Code keeps each folder's sign-in where it always does.

| What | Where |
| --- | --- |
| The accounts, their homes, and what may be switched to or removed | `crates/providers/src/claude_accounts.rs` |
| What a folder shares, and the folders' names | `crates/providers/src/claude_folders.rs` |
| Adding an account from the app | `crates/providers/src/claude_add.rs` |
| Which account to switch to and when | `crates/providers/src/claude_switch.rs` |
| The switch tern owes, the runs that wait for it, and what the log says of it | `crates/providers/src/claude_auto_switch.rs` |
| Which Claude instances a switch moves, the home Claude runs with, and the files the sign-in watch reads | `crates/providers/src/claude_homes.rs` |
| Which account Claude runs with, the step under way, the account that is added, the checks, and when a switch is made and a stopped run goes on | `crates/state/src/accounts.rs` and its folder |
| Doing on the disk and asking the servers what that says, and telling the user | `crates/app/src/workspace/accounts.rs` |
| Checking the limits of the accounts not in use | `crates/providers/src/claude_usage.rs`, `crates/server-providers/src/drivers/claude/accounts.rs` |
| What runs in each Claude home on the server | `crates/server-claude/src/homes.rs` |
| The list on disk, and removing tern's old sign-ins | `crates/app/src/claude_accounts.rs` |
| The folders on disk, what links them to the default home, and signing one out | `crates/providers/src/claude_profiles.rs` |
| A running session moving to another folder | `crates/server-claude/src/adapter/session.rs` |

## Where Claude Code keeps its sign-in

On macOS, read from Claude Code 2.1.332.

- **The config folder** is `~/.claude`, or `CLAUDE_CONFIG_DIR`. It holds the user's settings, skills and the like, and the sessions under `projects/`.
- **The credential** is in the login Keychain, under a service named for the config folder: `Claude Code-credentials`, with a hash of the folder after it when `CLAUDE_CONFIG_DIR` is set. So two folders hold two sign-ins that never touch each other. tern leaves these items alone.
- **The identity** is `oauthAccount` in `.claude.json`: `~/.claude.json`, or `$CLAUDE_CONFIG_DIR/.claude.json`. It names the account (`accountUuid`, `emailAddress`) and its organization (`organizationUuid`, `organizationName`), and is no credential. tern only reads it, to know which account a folder is signed in to. It goes on naming the account after the sign-in expired, so only the server's check says whether the sign-in works.

On the other systems, the credential is `.credentials.json` in the config folder. On Windows, Claude Code can keep it in Credential Manager instead, under the same kind of name as on macOS (read from the Windows build of 2.1.296, not in its documentation). Both are apart for each folder.

**What is not apart by `CLAUDE_CONFIG_DIR`**, and what tern does so that `claude auth logout` in a folder it made signs out that folder alone (`claude_profiles::logout`):

| What | When it would reach the user's own sign-in | What tern does |
| --- | --- | --- |
| A login shell on macOS and Linux | The user's profile exports `CLAUDE_CONFIG_DIR`, which takes the place of the one the shell was started with. | The command sets the folder itself, after the profile was read. |
| A Claude Console sign-in without an API key | Claude Code keeps it in `ANTHROPIC_CONFIG_DIR`, by default `~/.config/anthropic` or `%APPDATA%\Anthropic`, and signing in or out in any folder removes it. | `ANTHROPIC_CONFIG_DIR` names the folder too, for the sign-in and the sign-out. |
| `CLAUDE_SECURESTORAGE_CONFIG_DIR` | It names one place for the sign-ins of every folder. | The sign-out runs without it. Adding an account is not apart then, since the server's Claude Code has it too: leave it unset. |

`claude auth logout` also asks Anthropic to revoke the refresh token of its folder. Whether that ends another sign-in to the same account is not known.

## How Orca does it

Orca keeps one config folder per account too. Adding one runs `claude auth login` with `CLAUDE_CONFIG_DIR` set to a new managed folder, and selecting an account launches new agents with that folder. There, sessions live in each folder, so a session started under one account is not in another's. tern links the sessions between the folders instead, because the user wants the same sessions to go on after a switch.

## How upstream reads Claude's sign-in and limits

- `ClaudeProvider.ts` probes the CLI through the Agent SDK: `initializationResult()` gives the account and subscription, and the `get_usage` control request gives the limits (`claudeUsageLimits.ts` turns `five_hour` and `seven_day` into session and weekly windows, and model-scoped ones into windows for some models).
- `ClaudeDriver.ts` keeps the probe for 5 minutes (`CAPABILITIES_PROBE_TTL`) unless a refresh asks for `refreshModels`. tern's own server does the same (`CAPABILITIES_TTL` in `crates/server-providers/src/drivers/claude.rs`, or the time between the checks the user set when that is shorter; `refreshModels` forgets the kept answers through `invalidate_caches`). tern asks for that after a switch, the path #134 added for a sign-in the CLI changed, and when the user presses refresh on Claude Code's card (below). The automatic refreshes keep the cache.
- The limits tern shows come from the server for the account in use. tern remembers the last limits read for each account and keeps showing them, with their time, while Claude runs on another. The same refresh reads the others again ("Checking the other accounts").

## What a switch does to a running session

A Claude Code process keeps the config folder it started with. So `tern-server`'s adapter takes a changed `homePath` only at the start of a turn:

- **A turn running through a switch finishes in its folder**, on the account it began with. Its limits are that account's, so the adapter drops the limits it reports after the switch, and tern does not take its stop at a limit as the new account's.
- **The next turn runs in the new folder.** The adapter stops the old process and starts Claude Code there with `resume` and the same session id. It finds the session because `projects/` is shared (below).
- tern resumes a turn the limit stopped 5 seconds after switching (`RESUME_AFTER`), so the server has taken the new folder from its settings by then.

## What tern does

- **Accounts.** The list, with names, homes and last known limits, is `claude-accounts.json` in tern's folder. Each account has a home (`claude_accounts::Home`):
  - **The default account** is whatever the Claude instance's own home is signed in to: `~/.claude`, or the home the user set for it. tern reads which account that is from its `.claude.json` and never moves or signs out that home, and changes nothing in it itself. Signing in to another account there with the CLI makes that one the default, and the one before reads as needing sign-in.
  - **Every other account** has a folder tern made, `claude-profiles/<folder>` in tern's folder, readable only by the user.
  - **An account no folder is signed in to** ("로그인 필요") keeps its name, its place and its last limits. Signing in to it gives it a folder again. tern never switches to it.
- **What a folder shares** (`claude_folders::SHARED`). Each entry is a link to the default home's own, so there is one copy and a change made under either account is everywhere:

  | Kind | Entries |
  | --- | --- |
  | The user's own content, when the default home has it | `CLAUDE.md`, `settings.json`, `keybindings.json`, `skills`, `agents`, `commands`, `plugins`, `output-styles` |
  | What `--resume` reads, made in the default home when missing | `projects`, `session-env`, `file-history`, `shell-snapshots`, `todos`, `plans`, `tasks`, `paste-cache` |

  On Windows a symlink needs Developer Mode, so a folder is a junction, and a file without that right gets a second name (a hard link), listed in the folder's `.tern-links.json`. Claude Code replaces `settings.json` when it changes it, which leaves the other name with the old text. tern joins the two again before each switch, for the folder it leaves and the one it goes to, and the text written last stays (`crates/providers/src/claude_profiles/links`).

  The skills the user writes in tern are not in `skills`: Claude gets them as an additional directory in every folder, so tern never writes them into the default home ([server](server.md#how-tern-runs-it), "Skills"). Likewise the hooks the user writes in tern are not in `settings.json`: every query gets them in its flag settings, beside the hooks of the linked `settings.json` ([server](server.md#how-tern-runs-it), "Hooks").

  Everything else, `.claude.json` first, is the folder's own. So **MCP servers added with `claude mcp add` at user or local scope are not shared**: Claude Code keeps them in `.claude.json`, beside the identity. Those of a project's `.mcp.json` and of plugins are. tern links what is missing again before each switch, so content added to the default home later is shared too, and it never replaces an entry the folder has of its own.
- **Adding an account from the app.** "계정 추가" in Claude Code's card (`tern_providers::claude_add`):
  1. Make a new folder and link what it shares.
  2. Open a terminal on the server with Claude Code's environment (`terminal.attach` with `providerInstanceId`, under upstream's onboarding thread `onboarding-agent-setup`) and type `claude auth login` with `CLAUDE_CONFIG_DIR` set to the folder, with the binary the user set, else the one the server says it runs (`binaryPath`), which is a full path when Anthropic's installer left it off `PATH`. The CLI opens the browser, and the user picks the account there.
  3. When the folder's `.claude.json` names an account, the terminal closes and the account is kept. One the list kept as needing sign-in keeps its name and place. One already signed in elsewhere is not added twice: tern signs the new folder out, removes it, and says which account it was and how to reach another one, as the browser may go straight to the account it knows.
  4. tern asks whether to switch to it or stay. Nothing about the account in use changed until then.
  - Cancelling, or the shell ending first, removes the folder. One that had signed in by then is kept as added.
  - When tern quits on the way, the next start settles the folder it left (`claude_accounts::settle_leftovers` in the app): an account signed in to it is kept, and a folder with none goes.
- **Signing in again where Claude runs.** "로그인" on Claude Code's card, which shows while the server finds Claude signed out, makes no folder. It runs `claude auth login` in the home of that card's instance (`claude_add::sign_in_here_command`), so the account keeps its name, place, limits and sessions:
  - The folder can name the account all along, so the sign-in is over when its shell ends, which the command has it do once the CLI succeeded. Stopping it changes nothing of the folder. Either way the servers check the sign-in again past their cache.
  - In Claude Code's own home, the command sets no `CLAUDE_CONFIG_DIR`: with `~/.claude` named there, Claude Code looks for another credential and another `.claude.json`.
  - Another account than before becomes the default one in the default home, as with the CLI. In a folder tern made, that account is signed out again and tern says so. The folder stays, since Claude runs in it.
- **Signed out while in use.** The server can find Claude signed out (`unauthenticated`) while `.claude.json` still names the account. Its row then says "로그인 필요" instead of "사용 중" and leads to the card's "로그인" (`Homes::finds_signed_out`). Right after a switch the row waits until the server's settings show the new home, so the account before is not taken for it.
- **Switching.** tern links what is missing, sets the Claude instance's `homePath` in the settings of each connected server on this Mac to the account's folder, or back to the user's own home for the default account, and asks the server to check its Claude providers again past its cache (`refreshModels`). It writes no credential and no `.claude.json`. The account in use is the one the folder Claude runs with names, so a `homePath` the user sets themselves counts too.
- **Removing.** tern runs `claude auth logout` with the account's folder, so Claude Code removes the sign-in it keeps, and deletes the folder once its `.claude.json` names no account. The links go, never what they point to. When the sign-out fails, the account stays and the row says why. The account in use, one a turn from before a switch still runs on, and the default account cannot be removed.
- **Accounts kept before they had folders** ("Moving from the old sign-ins" below) need signing in again once.
- **Order.** The accounts are kept in the user's order, which starts as the order they were added. Dragging an account by its handle drops it between two others, or at either end (`claude_switch::move_account`). The list shows them in that order without numbers, since the handle already says they can be reordered. Changing the order never switches by itself; it applies from the next switch.
- **Which account** (`claude_switch::pick`): the first other account in the user's order that has room, one whose limits are unknown counting as having room and a window that has reset counting as empty. There is no other way to pick one: the "스마트" (Smart) mode, which weighed each account's room and plan and moved on before the CLI's limit warning, was removed because it did not do as well as hoped (2026-12-29, #1727). `claudeSwitchMode`, `claudeSwitchWhen` and `claudeSwitchStrategy` in an older settings file are not read, and go at the next save.
- **The plan** an account is on is the one the server reports for the account in use (`pro`, `max`, `team`, `enterprise`, `ultra`), noted while Claude runs on it. The server does not tell Max 5x from Max 20x. A plan tern noted from a sign-in before accounts had folders does (`default_claude_max_20x`), so the server's plain `max` does not replace it (`Accounts::note_plan`). The Usage page weighs accounts by its size in Pro plans (`plan_size`): 1 for Pro, 5 for Max 5x (and Max without a tier), 20 for Max 20x and 10 for Ultra; any other plan counts as Pro. It plays no part in switching.
- **Automatic switching** is off by default. When a Claude window for every model reaches 100%, or a Claude turn fails with `usage_limit`, tern owes a switch (`claude_switch::Pending`). It switches at once, then resumes each stopped turn with upstream's Resume (`manualContinuationOfRunId`, which sends "Continue where you left off."), the way the user would by sending a message after switching. It waits a minute before switching again on its own (`COOLDOWN`). A turn that was running at the switch finishes on the old account, and one that stops there on the limit is resumed with the others, 5 seconds after the switch at the earliest (`claude_switch::late_stop_resume`), and not taken as the new account's limit. The turn of a workflow's step is not resumed (`LimitedRuns::resumed_after_switch`): the limit paused its workflow, which a person resumes.
- **When every account is at its limit** (`claude_switch::Pending`, `Next::AllLimited`), the one in use included, tern keeps the stopped turns, and those that stop while it waits join them. The sidebar notice and the accounts list say when it carries on ("모든 Claude 계정이 한도에 도달했어요. 오전 4:49에 이어서 해요."): the soonest reset of any account, plus 30 seconds (`AFTER_RESET`), so the reset has happened on Anthropic's side too.
  - At that time, if the account with room is another one, tern switches to it as usual: it resumes the turns 5 seconds later. If the account in use resets first, it stays on it and resumes them at once, since the folder did not change.
  - When several accounts have room at once, the first in the order is taken, the one in use included.
  - The account in use counts as reset only once tern sees it: it was full with a known reset when the wait began, or limits read since say it has room. Limits read before its limit, which may still show room, do not count, so a turn is not resumed into the same limit over and over.
  - When no account says when it resets, tern looks again when limits arrive (#134 reads them again at a window's reset and on its own refreshes), and acts once one has room.
  - Turns running do not hold it back, since they run on the account at its limit.
  - tern stays out of App Nap while it waits, so the wait holds with tern in the background. The sign-in watch also looks every couple of seconds, so a Mac that slept through the time carries on when it wakes. **If tern quits, nothing can run**: the turns stay stopped until tern runs again.
  - **A restart while waiting** takes the wait back: when every account was saved at its limit (`claude_switch::waiting_when_saved`), the Claude runs a usage limit stopped (the same `usage_limit` signal as above) wait again for the first account to reset, or go on at once if one reset while tern was closed. When an account was saved with room, tern would have switched to it, so nothing is taken back.
- **Going back up the order** ("더 높은 순위 계정의 한도가 풀리면 돌아가기"), off by default and only with automatic switching on: once an account above the one in use has room again, tern switches to the highest such account (`claude_switch::ReturnToHigher`). With the fourth in use, the second and third resetting take it to the second, and the first resetting later takes it on to the first. It goes back only to an account it saw at its limit, from its saved limits at launch or while it was signed in, so leaving an account by hand while it has room is not undone. Once tern is on an account with room, those below it that have room are no longer ones to go back to, so an account below the one in use never pulls tern down, even after the user switches down by hand. Changing the order keeps only the accounts still full as ones to go back to, so moving an account that has already reset above the one in use does not switch to it, and one moved up while still full is gone back to once it resets. The setting keeps its stored key (`claudeReturnToFirst`), so it carries over.
- **Limits first, going back waits for turns, but not for long.** A switch away from a limit happens at once, turns running or not: they run on the account at its limit and fail anyway. Going back up the order is not urgent, so it waits until no Claude turn is under way (queued, starting, running or waiting on the user) on a server on this Mac (`claude_switch::turn_running`). A server on this Mac that is still connecting, or whose threads have not all arrived, counts as running one. It waits at most 10 minutes (`claude_switch::WAIT_FOR_TURNS`), then switches anyway, since agents that always have a turn running would otherwise hold it back for good, and a running turn survives the switch (above). Ten minutes lets most turns end, and an account that just reset comes back well before its next window. While it waits, the sidebar notice and the accounts list say which account it goes back to and the latest time it does ("A 계정의 한도가 풀렸어요. 실행 중인 Claude가 끝나면 이 계정으로 돌아가요. 늦어도 오후 3:12에는 바꿔요."). A switch the user makes owes nothing more.
- **The switch log.** Each automatic decision goes to `claude-switch.log` in tern's folder (`crates/providers/src/claude_switch_log.rs`), so a switch that did not happen can be traced: a switch and why, a switch made, a wait to go back and what holds it (the server connecting, or the threads running a Claude turn), giving up that wait, every account at its limit, and what kept tern from switching (the setting off, the minute after a switch, or an account above that tern did not see at its limit). A state that lasts is written once, until it changes. The sign-in changing outside tern and a failed account step are written as well. Past 256 KiB the log moves to `claude-switch.log.1`, replacing the one before.
- **Manual switching.** The Claude card in the thread panel's usage limits and the "Usage limit reached" row of a Claude run still stopped offer "계정 전환", a menu of the other signed-in accounts with the first that has room on top and the rest in the user's order, or "계정 추가…" when there are none, which opens the settings' providers tab at Claude Code's accounts. They show whether or not the setting is on, so the user can pick an account themselves. The user's switch happens at once. When a Claude turn is under way, the sidebar notice and the accounts list say that it finishes on the account it began with and the thread's next turn uses the new one. A switch tern makes on its own says so in the sidebar notice, and so does a limit no account has room for.
- **The prompt cache.** Prompt caches are not shared between Claude accounts, so the first request after a switch cannot read what the old account cached. It sends the whole conversation uncached and writes a new cache, which costs the new account more of its limits than the cached requests after it. The longer the session, the more that first request costs, so switches are best kept rare.
- **Codex accounts** are selected manually in the model picker. Claude’s order, limits and automatic switching rules do not apply.
- **Only for a server on this Mac.** The folders and their sign-ins are on the computer the server runs on. For a remote server, tern says so instead of offering a switch.

### Codex accounts

**ChatGPT Sign-In** adds a managed account. The existing Direct option continues to use the server operator’s Codex setup. To keep another CLI sign-in separate, choose **Add ChatGPT account** and **Separate Codex home**. This choice requires provider management permission and a server that can verify its pinned Codex installation (0.166.0). Checking support does not install Codex or create a home.

1. Name the account and continue. The server assigns the ID. If the reply is lost, retry in the same dialog on the same connection. After reconnecting, check the account list before creating another one.
2. Copy the ID. In a terminal on the computer running the server, run `tern-server codex-shadow-login --base-dir <absolute-dir> <instance-id>` with the server’s absolute base directory and that ID. On a remote server, ask its operator to do this there. Follow the device login prompts in the terminal. Keep the code private.
3. Choose **Check sign-in** or refresh the account card. Use the same ChatGPT account and workspace when signing in again. If the server cannot verify them, the instance stays unavailable. Removing the instance retires its ID and leaves the home on the server.

**Switching homes.** Switching between Codex instances when either uses a separate home starts a new session on the next message. The thread keeps its history. The new session receives neither the earlier messages nor a summary. Returning to the original home before sending continues the original conversation. Returning after sending starts another session.

### Google accounts (Antigravity)

The default Antigravity instance on the server the desktop app starts uses the user's own `agy` profile (`existing` mode, normally `~/.gemini`). A remote server defaults to `managed` mode. Both respect a previously saved mode.

**My agy CLI on Linux.** To check the sign-in, tern looks for one unlocked agy entry in the desktop's Secret Service. If the keyring is locked, unlock it yourself and refresh the account. The check never asks to unlock it. If the lookup fails or takes more than five seconds, tern checks the CLI and ACP token files under `GEMINI_HOME`. With `TERN_KEYCHAIN=off` or `AGY_CLI_FORCE_FILE_TOKEN_STORAGE=true`, the check goes straight to the files. A Unified or ACP file with a recognizable sign-in can identify the account, but tern does not copy it for a usage check.

**Add Antigravity account** creates a managed instance on the selected server. Sign in with `agy` from its card. Each managed instance has its own `GEMINI_HOME` under `<state>/providers/antigravity/<key>` on that server.

**Signing in to your own CLI.** The card of an `existing` instance signs in too. tern runs `agy acp --login` with the user's own `agy` and environment, shows the Google link and passes the pasted code on. The sign-in goes where agy itself keeps it, so a terminal has it as well, and a sign-in made in a terminal shows in tern. Instances that use the user's CLI share that one sign-in, so only one of them can change it at a time.

- tern never starts this by itself. It has no sign-out for the user's CLI, and `/logout` in a thread is an ordinary message there. Sign out in agy.
- Cancelling it, or letting it expire after five minutes, ends agy before it has a code, so the previous sign-in stays. A wrong code fails the sign-in, and the card offers to start again.
- On macOS and Linux, tern puts private `open` and `xdg-open` helpers first on agy's search path during sign-in. They leave opening the page to the client. On Windows, where the system opens the link directly, tern sets an SSH connection hint for the login process to request the same handoff. It leaves the CLI's storage flags unchanged. Older versions can choose file storage when given this hint.
- On Windows the status check reads the Unified or legacy agy entry in Credential Manager. Both file and system-store changes are checked while a client is watching provider status. When the CLI switches accounts or signs out, the card drops the previous account's models and limits.
- For a local Codex or Antigravity CLI, **Sign In in Terminal** opens the configured program with `login` or `acp --login`. Finish or cancel in that terminal. If no terminal is available, run the command shown on the card and refresh. A remote connection never starts a local sign-in command.

**Managed sign-ins.** Use Antigravity CLI 1.5.30 or newer. tern rejects older, unrecognized and known incompatible versions. It asks agy to store the sign-in under the profile’s `antigravity-acp` directory. Usage checks use a temporary CLI home and skip ambiguous or unrecognized credentials.

The version check assumes agy honors the file storage option. If a CLI reports a supported version but ignores the option, it could use or sign out the system account. If you suspect that happened, stop using that instance and check the CLI installation before signing in or out. For a missing sign-in, update agy and sign in again from the same instance’s card. Keep the profile and thread history. tern does not import credentials from the system keyring.

**Signing out.** For a managed personal Google account, tern checks that agy removed all known local sign-in files before reporting success. If any remain, even an empty file, or tern cannot check them, sign-out reports a failure. This check does not confirm remote revocation.

**Verification scope.** On Linux x86-64, two isolated sign-ins to the same Google account and one to another account with agy 1.6.2 produced matching and different email addresses as expected. The CLI supplied a tier name for only one of the accounts. Duplicate handling, logout and removal were tested with a stand-in for agy. These checks do not establish Unified credential compatibility or behavior on macOS or Windows.

**Switching.** Choose the instance in the model picker. Claude's automatic switching rules do not apply. The picker asks before switching away from the Antigravity instance that ran the conversation. On a long thread, where tern holds only the recent turns, the newest message tells which instance that is. If tern cannot verify the switch, it leaves the selection alone.

- The next message starts a new session. The thread keeps its history, but the new session receives neither earlier messages nor a summary.
- If you pick Work and return to Personal before sending anything, you keep the Personal session. If you send a message with Work first, switching back starts a new Personal session on the next send.
- A scheduled task that starts a fresh session runs separately. The next manual message continues from the conversation the task left behind.

**Account names.** For a managed personal account, the card and model picker show the email from the profile’s `id_token_email` field and the plan when agy reports `_meta.antigravity.tier.name` for that session. A missing plan does not mean the account is free. The profile must stay unchanged during the check. The email is a comparison hint, not a permanent Google account ID. ACP does not independently confirm which email a session uses.

**Duplicate sign-ins.** tern compares emails without regard to case against other managed profiles and the last known signed-in email of the existing CLI. If another instance already holds that account, tern names it and asks agy to sign out only the new, separate sign-in. If the email is missing or ambiguous, the profile changed or sign-out could not be verified, tern reports the problem and keeps the profile for inspection. It never copies a sign-in between instances.

**Removing.** Removing an added managed personal account asks agy to sign out if a sign-in is present. tern verifies the local files are gone before deleting the profile. A failed sign-out keeps the instance for retry. Removing the default instance resets its settings. Removing an existing-mode instance leaves the user’s CLI home and keyring alone. Thread history stays in place. A newly added account gets a fresh instance ID, and the server rejects an ID whose Google profile still exists.

## Checking the other accounts

tern knows an account's limits from while Claude runs on it. The refresh button on Claude Code's card (`refresh-<instance>`) reads them all again, once per press and never on a timer:

- **The account in use**, as before: the server checks the sign-in again past the probe it keeps for 5 minutes (`refreshModels`, `provider_settings::card_refresh`).
- **Every other account signed in to a folder** (`claude_usage::targets`), with `server.checkClaudeAccount {instanceId, homePath}`, tern's own method. The server runs the same probe as its own check (`claude.probe` with `usage`) with `CLAUDE_CONFIG_DIR` set to the account's folder, or without it for the default account in Claude Code's own home. So Claude Code asks with its own sign-in and renews it, and tern reads no credential. The answer is the limits, mapped as the account in use's are, or why they were not read.

The button turns until both end, and a press meanwhile asks nothing. It checks the others only on a server on this Mac, since the folders are there.

**What the server makes sure of** (`crates/server-providers/src/drivers/claude/accounts.rs`, `crates/server-claude/src/homes.rs`):

- **Only the accounts' folders.** A client names the folder Claude Code starts in, so the server takes only a folder directly under `claude-profiles` beside its own folder, the home the instance is set to, or the home the user set for the default account (`defaultHome` in `claude-accounts.json`). It follows links first, and refuses any other path without starting anything.
- **The folder's own sign-in.** `ANTHROPIC_API_KEY`, `ANTHROPIC_AUTH_TOKEN` and `CLAUDE_CODE_OAUTH_TOKEN` are taken out of the probe's environment, since with one every folder would read the same account.
- **The probe is never stopped on its way.** Claude Code may be renewing the sign-in, and the new refresh token works once, so a probe killed between the renewal and the save would sign the account out. This probe ends as a finished query does (`finish` in `claude.probe`): its input closes and Claude Code exits by itself. Only one that has not exited 15 seconds after it answered is told to stop, and 10 seconds later killed. One that has not answered after 5 minutes hangs rather than renews, and ends the same way. The client going or the 60 seconds it waits for an answer (`ANSWER_WAIT`) leave the probe running. When the server stops, it gives the adapter 10 seconds, which the adapter spends waiting for the probe. A probe still running then is not killed: its input closes with the adapter, and Claude Code exits by itself.
- **One at a time in a folder, and none beside a turn.** A second check of a folder waits for the first. While a turn runs in the folder, or a subagent it left in the background works on, the check is refused at once. A turn that starts during a check waits for it, up to 30 seconds, and the server's own check of the folder waits for it up to its own time limit. The server goes by what it runs itself and reads no credential to tell; a `claude` the user runs in the folder in a terminal is not seen, and Claude Code handles that as it does two of its own.

**What tern makes of it** (`State::check_accounts` in `tern-state`):

- The folder's `.claude.json` must name the account before and after the check, and the email Claude Code reports must be the account's, so limits of a sign-in changed meanwhile never go to the wrong account.
- A reading goes through `Accounts::record`, so the thread panel, automatic switching and the comparison below see it. Automatic switching looks again once the last check ended. A reading older than the one kept never replaces it, and an account step or a save that ran while a reading came in keeps the newer one (`Account::merge_limits`).
- **A window the answer leaves out is not a new reading.** Claude Code can answer with some windows empty, or all. An answer with none changes nothing and counts as a failed check. A window missing from one that has others keeps its last use and the time that was read (`KnownWindow::checked_at`) while it still holds: until it resets, or without a reset time for as long as the window lasts. The monthly spend goes, since it is missing when the user turned it off. The time a row shows is its oldest window's.
- While it is checked, a row says "확인 중…". A check that fails leaves the last reading with its time in the warning color, and says why until a newer reading comes:

| Failure (`CheckFailure`) | When |
| --- | --- |
| `SignedOut` | Claude Code is signed out in the folder, or signed in to another account. |
| `Offline` | Claude Code could not reach Anthropic. |
| `RateLimited` | Anthropic asked to slow down. |
| `TurnRunning` | A turn runs on the account, as one from before a switch. |
| `Unavailable` | Claude Code answered without limits, did not answer in time, or did not start. Claude Code often says no more than this, also when it is offline. |

The server tells these apart from Claude Code's answer and sends only which one it was, never Claude Code's words, which may hold private text.

## Comparing limits

The Usage page's "한도" tab shows the comparison (`docs/ui.md`, "Usage page"), under the pools built from the same accounts; Settings' **Usage limits** section used to. It shows saved Claude accounts alongside the current server's agent instances. It uses the limits already reported to the app. Opening it asks the server for its agents' limits again, as the page's refresh does, but does not check a Claude sign-in. The refresh on Claude Code's card does, for every account (above), and its readings show here through the same saved accounts. A card dates a reading by its oldest window.

A saved Claude account can show the last successful reading matched to its sign-in, including any model-specific windows. Older saved readings may only have shared windows. The view labels cached readings and dates each known reset. It keeps the recorded percentage visible after a reset and marks that window as elapsed while it waits for a new reading.

The comparison colors a window as the thread panel does, by its pace where it has one and by the share used otherwise (`docs/ui.md`, "Usage limits"). The Claude switching rules above still govern automatic switching.

## Moving from the old sign-ins

Before accounts had folders, tern kept a copy of each account's sign-in: Keychain items of service `tern-claude-accounts`, or `claude-credentials.json` in its folder with `TERN_KEYCHAIN=off`. On the first run after that, `claude_accounts::drop_old_sign_ins` in the app:

1. Deletes every copy tern kept. None is written into a folder or used again, and Claude Code's own sign-in is not touched.
2. Keeps the accounts' names, order and last limits. The one the default home is signed in to goes on as the default account; every other one reads "로그인 필요", and signing in to it puts it back to use in its place.
3. Says once, in the sidebar, why the others need signing in again. Someone with the default account only is told nothing.

A copy that cannot be deleted, as when the Keychain refuses, leaves the rest of the move as it is, and tern tries again the next time it starts. Once every copy is gone, the list says so (`oldSignInsRemoved`), so this runs once.

## Testing

Never touch the real `~/.claude` or `~/.claude.json`, and sign in to no real account. Point `HOME` at a scratch folder and run tern with `TERN_KEYCHAIN=off`.

Put a stand-in `claude` first on the scratch `HOME`'s `PATH` (in its `.zshrc`, since the terminal's login shell runs `path_helper`), one whose `auth login` writes an `oauthAccount` into `$CLAUDE_CONFIG_DIR/.claude.json` and whose `auth logout` removes it. `crates/app/src/workspace/accounts/tests.rs` has one, and runs adding, switching and removing against it. For the limits, `bridge/test/fixtures/fake-claude.mjs` answers with what `fake-usage.json` in its config folder says; `crates/server/tests/it/own_claude_accounts.rs` checks several folders with it through the server and the adapter. A debug build with `TERN_NO_BROWSER` set prints the pages it would open, such as Codex's ChatGPT sign-in, instead of opening them.

What a stand-in cannot show is that the real CLI's `--resume` finds a session from another folder. Check that by hand when Claude Code changes where it keeps sessions: with a scratch `HOME` and two test accounts, start a thread on one, switch, and send another message.
