# Moving tern to another computer

tern writes what the user chose to one file, `<name>.tern-backup`, and takes such a file in on another computer. `tern-server` does both (`tern-server-backup`), for the tern app that runs it, over `tern.backup.*` (`tern_protocol::backup`). Any other client is refused with `notAllowed`, whatever its scopes: the calls read and write whole folders of the computer. The app shows them under Settings > Backup and migration ([UI](ui.md#settings)).

**Decided by the user (#1435):** a backup file never holds a credential, so every account needs signing in again. The AI CLIs' own configuration goes along only when the user chooses it.

## What goes along

| Part | Path in the file | What |
| --- | --- | --- |
| `app` | `app/` | The app's settings with the themes and the shortcuts, the servers it follows without their tokens, the muted threads, and the Claude accounts in their order, each one signed out |
| `server` | `server/` | The server's settings with the skills, hooks and MCP servers written in tern, and the workflow definitions |
| `chats` | `chats/` | A copy of the database, and the attachments |
| An AI CLI, each chosen on its own | `agents/<name>/` | Instructions, settings, skills, agents, commands, rules and hooks of `~/.claude`, `~/.codex` or `~/.gemini` |

`places.rs` lists every path a file may have, and both writing and reading go by it. A CLI's sign-in, sessions and caches have no place there, and neither has whatever a CLI adds later.

## What stays

Each of these is named to the user after an export, by its path or its setting and never by its value (`leftOut`):

- **Credentials.** `userdata/secrets`, the keyring, `tokens.json`, the accounts' folders and the CLIs' sign-ins are not read. A setting that holds one is blanked or dropped, by its name and by the shape of its value (`secrets.rs`), in JSON and TOML alike: `secrets/toml.rs` reads TOML as the JSON it would be. Settings tern cannot read stay. Any other file with one in it stays whole, such as a hook with `Authorization: Bearer …` or a workflow that runs `--token …`: `secrets/text.rs` lists what a credential is written next to. It has the common forms, so a script that writes one in a way of its own may still go along. However short it is, it counts, but for a whole placeholder or variable (`$KEY`, `%KEY%`, `<key>`), a value that is computed and a word that explains one. So a page with a made-up password in an example may stay, too. In the database, what the user set up counts as a setting does: the projects' scripts, the prompts of automations, and the workflows' schedules, runs, the titles people gave those and questions. An approved workflow definition with one goes as a whole (`chats.rs`). A reference to a password manager's item goes along, since it is no secret.
- **What lets a client in**: pairing links, sessions, linked devices and servers, webhook tokens and deliveries, workflow hooks and approved commands are deleted from the database's copy, which is then written anew (`VACUUM`), so nothing deleted is left in its pages.
- **Links** that lead out of the home folder. One within it is followed, since dotfiles are often kept elsewhere and linked in place.
- **Files over 10 MB** in a CLI's folder, and names that not every OS can hold. Linux keeps names in one folder that differ only in case, such as `README.md` and `readme.md`. Only the first of them goes along, since macOS and Windows cannot keep both.

What was said in a thread, or by an agent in a workflow, goes along as it is, a key someone pasted into a message too, so the file is worth as much care as tern's own folder.

Usage caches, logs, worktrees and the folders of threads without a project stay without a word. So does [what workflows may do without a person](workflow-definitions.md#what-runs-without-a-person), which is kept beside the secrets: another computer starts with the strict defaults.

## The file

A gzipped tar. Its first entry, `manifest.json`, has the format's version, tern's version, the last migration of the database, the folders of the computer it was made on, and each file with its size and SHA-256. The file appears whole or not at all, and only the user can read it, also in a folder others reach. A drive that keeps no owners, such as a USB stick in exFAT, takes it all the same, and there whoever has the drive can read it. It goes nowhere in tern's own folders, also not through a link to one, where it could take the place of the settings or the database.

The database is copied with SQLite's online backup, so the server goes on meanwhile. An export of the chats waits for agents to finish (`running`): a turn cut in the middle could not go on elsewhere.

## Opening a file

`tern.backup.inspect` reads the file into a folder of its own, `imports/<id>` in the server's folder, and changes nothing else. It trusts none of it:

- Each entry must be a plain file, the next one the manifest lists, with a path `places.rs` has, and with its size and hash. A path that leads out, a link, an entry twice or one the manifest does not name is `unsafe`; anything cut short or changed is `damaged`.
- The database must pass SQLite's check and have the ledger, the tables and the columns of this tern's. One of another version is `otherVersion`, since tern does not migrate databases: both computers need the same version. Its triggers and views are dropped and tern's own put back, so a crafted one runs nothing.

What it returns is the preview: what the file holds and what is here, each project's folder here and whether it exists, the files of the CLIs that would be replaced, the commands its settings have agents run, how many schedules and workflows arrive turned off, and the credentials to enter again.

## Taking it in

`tern.backup.import` makes what the user chose ready and writes a plan, which is carried out at the next start, before anything is opened. So nothing changes under a running server, and the app restarts both. The server before it may still be ending, so the start waits up to ten seconds until no one has the database open; if a program still has it then, everything stays as it was.

The plan replaces files the app reads as it starts, too, such as its settings and its list of servers. So the app first runs `tern-server take-in-import <folder>` (`tern_connections::take_in`), which waits for the server of the last run to let go of the folder, carries the plan out and prints how that went. Only then does the app read its files, and its window says that the import is finished, or why not. A server that starts on its own with a plan there carries it out itself.

- **Paths.** The home folder of the other computer becomes this one's wherever text names it, in settings, messages and tool output alike, and so do tern's folders. A project the user pointed elsewhere goes there. A folder counts only as a whole, the longest one wins, and separators follow this OS (`remap.rs`). Approved workflow definitions keep their text, since the approval is for exactly that.
- **Programs** that are not where the settings say are forgotten, so tern looks for them (`missing.rs`): those of the agents, and Xcode, Docker, Git and Node. It makes no difference which OS wrote the path or whether it starts with `~`. A name to look for in `PATH` stays.
- **Home folders of the agents** (`homePath`, `shadowHomePath`) that are not here are forgotten too, so the agent uses its own. When the user has more than one instance of an agent, a home folder that this OS could have stays, since without it two accounts would become one. A path that only another OS could have, such as `D:\work` on a Mac, never stays. The folder for worktrees goes by the same rule.
- **Scripts** that could run where they came from can run here. Windows does not keep which files may, so an export there takes those that start with `#!` or end in `.sh` for scripts.
- **Nothing starts by itself.** Schedules arrive off, workflow runs paused, pull request watches ended, and work that was queued is dropped.
- **Threads go on in a new session.** The agent's own session is on the other computer, so its thread is marked broken (`status: "error"`). No agent's adapter resumes a broken thread, not even when a transcript of the old session came along, so the next message starts a fresh session and hands the conversation over, as after any lost session.
- **A thread without a project** gets an empty folder in `~/.tern/scratch` (or `<base dir>/scratch` without a home), since the one it worked in stayed behind and no agent starts without one. Back on the computer the file came from, a thread of an earlier version keeps its folder in `<base dir>/scratch`, where its files still are. A project made from such a thread is a project like any other, also while its folder is in `scratch`: the user says where it goes, and it gets no empty folder. A thread in a worktree keeps its path. While no folder is there, a message fails with that path and the branch to add a worktree for (`turns/folder.rs`), as after its worktree was removed on the same computer, and the thread goes on once one is there.
- **This computer's clients stay paired**, and Claude accounts signed in here stay signed in.
- **Files of a CLI** that would be replaced must each be agreed to (`replaces`). The rest of its folder stays.

What is here moves to `backups/<time>-<id>` in the server's folder first, laid out as in a backup file. When a move fails, the database does not open or tern stops in the middle, everything moves back, and `tern.backup.lastImport` says why. A file or folder that goes to another disk, such as a drive tern's folder is linked to, is copied beside its place first and is at every moment whole in one of the two (`relocate.rs`). tern never deletes a backup folder; the user may.
