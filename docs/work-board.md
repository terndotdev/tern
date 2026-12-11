# Work board

The work board sits at the top of the sidebar's list, under the search, and scrolls with the list. It hides while the sidebar searches. It shows at a glance where the threads of the project on screen stand, then the queue of work to come. Upstream has no such board; it is tern's own, for running development as one coordinating thread that starts feature threads.

The project on screen is the open thread's, else the project a new thread would start in, else the first project. The board folds to its heading with a click, and stays folded or open across launches (`workBoardOpen` in `settings.json`). With no thread to list and no queue it does not show.

## Threads

Each thread of the project that is not settled, archived or kept out of the sidebar (a subagent's, a side chat), and that ran at least once, shows its title, its state, and the number of its pull request with its checks' state. A click opens it. The state comes from the thread list the server sends (`tern_work_board::work::WorkState`), checked in this order:

| State | When |
| --- | --- |
| Needs input | An approval or a question waits on the user. |
| Working | A run is under way or about to start. |
| Usage limit hit | The run failed on a usage limit (`lastErrorClass` is `usage_limit`). |
| Failed | The run failed for another reason, or the checks of its open pull request failed. |
| Waiting on CI | No run goes, and the checks of its open pull request are pending, or the server has not read the pull request yet. |
| Waiting to merge | No run goes, and its open pull request passed its checks with auto-merge enabled. |
| Waiting for review | No run goes, and its open pull request passed its checks without auto-merge enabled, or it has no checks. |
| Done | The thread ran, and nothing is open: no run, and its pull request merged or closed, or it has none. |

The pull request is the one the Pull Request tab shows (`tern_git::pull_request::current`). The board lists the threads that need the user first (needs input, failed, usage limit, waiting for review), then those at work (working, waiting on CI, waiting to merge), then those done. Within each state, the most recently changed thread comes first.

Resting the pointer on a row opens the thread's hover card, the one its sidebar row shows, with the whole title, and under it a section with its state and its pull request's number and checks.

A debug build run with `TERN_FAKE_WORK_BOARD` set lists made-up threads in every state in place of the server's.

## The queue file

The coordinator writes the queue to `~/Library/Application Support/tern/queue.json`, beside tern's settings. tern only reads it: it looks at the file's time and size every second and reads it again when either changes. Write it whole and in one go (write a temporary file and rename it over the old one), so tern never reads half a file.

```json
{
	"version": 1,
	"items": [
		{ "title": "MCP servers and skills settings", "kind": "ui", "note": "After the work board merges", "slot": "Next" },
		{ "title": "Port orchestration's read path", "kind": "server", "slot": "Next" },
		{ "title": "Scheduled tasks run on time after sleep", "kind": "bug", "slot": "Later" },
		{ "title": "Web client spike" }
	]
}
```

- **`version`** (required): `1`. A file of a newer version shows a line asking to update tern.
- **`items`**: the work in order, first to be done first. Leaving it out is an empty queue.
  - **`title`** (required): one line. An item with a blank title is left out.
  - **`kind`**: what sort of work it is. `server`, `ui`, `bug` and `docs` show in the window's language; any other word shows as written.
  - **`note`**: one line more, shown muted under the title.
  - **`slot`**: a group to list the item under, such as the next threads to start. Slots show in the order their first item comes, each with its items in the file's order. Items with no slot form a group the same way, headed "Other" while other items have a slot.

Resting the pointer on an item opens its card: the whole title, the kind, the slot, and the whole note.

Fields tern does not know are ignored, so a later version 1 writer can add some. Blank `kind`, `note` and `slot` count as absent.

A missing file is an empty queue and shows nothing. A file that is not JSON, has no `version` or an older one, or whose `items` or fields have the wrong type shows "Can't read queue.json." in place of the queue, so the coordinator sees the mistake.
