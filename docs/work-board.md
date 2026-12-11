# Work board

The work board sits at the top of the sidebar's list, under the search, and scrolls with the list. It hides while the sidebar searches. It shows at a glance where the threads of the project on screen stand, then the open GitHub issues of the project's repository, each with the thread working on it. Upstream has no such board; it is tern's own, for running development as one coordinating thread that starts feature threads, with GitHub's issues and pull requests as the plan instead of a file kept by hand.

The project on screen is the open thread's, else the project a new thread would start in, else the first project. The board folds to its heading with a click, and stays folded or open across launches (`workBoardOpen` in `settings.json`). With no thread to list and no issue to show it does not show.

The same board also opens wide, beside the conversation: see [The wide board](#the-wide-board).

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

### Controls

Resting the pointer on a row also shows its buttons at the row's end:

- **Settle** on a done thread, as the sidebar's Settle does: it leaves the board and the sidebar's active list.
- **Open pull request** on a thread with one, which opens it in the browser.

The Threads heading has **Settle done** while at least one thread is done, which settles all of them at once.

A thread stopped on a usage limit or a failure opens with a click, where the thread's own notice offers to resume it at the reset or try again. The board does not resume a run by itself: what to do next is the user's call, made with the notice's whole context.

## Issues

Under the threads, the board lists the open issues of the project's GitHub repository. The server reads them with `workBoard.issues`, tern's own method (upstream's `issues.list` has neither milestones nor the pull requests that close an issue): the repository is the one the Pull Request tab reads (the remote `gh` marked, else `upstream`, `github` or `origin`), read with the GitHub credential the server already uses for pull requests. It reads at most 500 open issues, oldest first, and says so under the list when there are more.

Each issue's row takes the shape of upstream's issue row (`IssueRow.tsx`): a state glyph, then its number and title, over a line of meta. The glyph is upstream's open issue, a dot in a circle in the open pull request's green, or the state icon of the thread working on it. The meta line holds that thread's state, the first two labels as upstream's label badges (the label's GitHub color faint behind its name and mixed into the text) with `+N` for the rest, and the pull request: the thread's with its checks, or else the open one GitHub says closes the issue, as a number alone. Upstream's assignee avatars, comment count and update time are left out, as the sidebar has no room for them; the card lists the assignees.

### Matching a thread to an issue

A thread of the project that the Threads list would show works on an issue when, checked in this order, the strongest kind winning:

1. one of its pull requests is one GitHub says closes the issue (`Closes #543` in its body, or linked by hand on GitHub);
2. it was started from the issue's row on the board (tern keeps which, `workBoardStarted` in `settings.json`, the 200 latest);
3. its title names the issue as `#543`, not as part of a longer number;
4. a part of its branch, split at `/`, `-`, `_` and `.`, is the issue's number (`feat/543-board`).

Among threads of the same kind, the one whose state comes first in the Threads order wins, then the one changed last.

### Order

Issues are grouped by milestone, in a fixed order that does not depend on the order GitHub sends them in:

1. milestones with a due date, the earliest first;
2. milestones without one, by title;
3. issues with no milestone, headed "No milestone".

Within a group, issues a thread works on come first, in the order the Threads list uses for their threads' states, then the others by number, lowest first. The heading's **Mine** filter keeps the issues assigned to the GitHub account the server reads as; **All** shows every one. The choice stays across launches (`workBoardIssues` in `settings.json`).

### Controls

- A click on an issue opens the thread working on it, or, with none, starts a new thread in the project with its composer holding a request to resolve the issue, its title and its link. An unsent draft the new thread already held stays, with the request added under it (`tern_work_board::issues::with_prompt`). Nothing is sent until the user sends it.
- Resting the pointer on an issue shows **Start thread** (when no thread works on it) and **Open on GitHub** at its end.
- Resting the pointer opens its card: the whole title, its labels, assignees and milestone, and the thread or pull request on it.
- **Refresh** at the Issues heading reads the issues again at once.

### When it reads

The board reads the issues when a project comes on screen, folded or not, every five minutes while the board is open (so opening it five minutes or more after the last read reads at once), and on Refresh (`tern_work_board::read::Reads`). A read for a project that left the screen is dropped when it lands. A read in flight shows a spinner at the heading; the issues from the last read stay until the next one lands. Thread states need no read: they follow the thread list the server sends.

### When it cannot

| Answer | What the board shows |
| --- | --- |
| The project has no GitHub remote | No Issues section. |
| The server does not know `workBoard.issues` (an upstream server, an older tern) | No Issues section. |
| No GitHub credential works | "Sign in to GitHub to see issues: run gh auth login." |
| GitHub cannot find the repository | "GitHub can't find this repository, or this account can't see it." |
| The rate limit is spent | "GitHub's rate limit is spent. The board tries again in five minutes." |
| Anything else | "Couldn't read issues." and Refresh. |

A failed read leaves the issues of the last good read in place under the line.

A debug build run with `TERN_FAKE_WORK_BOARD` set lists made-up threads in every state, and made-up issues in three groups, in place of the server's.

## The wide board

"작업 현황" (W) in the right panel's launcher and "+" menu opens the board as a tab, wherever a project shows. It lists the same threads and issues as the sidebar's, in the same order and with the same clicks and buttons, laid out as upstream's issues page lays out its list, and keeps in view without scrolling away with the threads. How it looks is in `docs/ui.md` ("Work board" under the panel's tabs).

### Counts

Over the lists, counts say how the project stands at a glance, worked out from the thread list the server sends and the last read of the issues, so no agent is asked and no turn is spent (`tern_work_board::summary`):

| Count | What it counts |
| --- | --- |
| Running | Threads in Working. |
| Needs you | Threads in Needs input, Failed or Usage limit hit. |
| Open PRs | Threads whose open pull request waits: Waiting on CI, Waiting for review, Waiting to merge. |
| Done | Threads in Done. |
| Assignees | The open issues read: those assigned to the account the server reads GitHub as (also when others share them), those assigned only to others, and those assigned to nobody. A server that does not say which account it reads as counts none as the viewer's and leaves that part out. |
| Milestones | Each milestone of the open issues, in the order the issues are grouped, with its closed issues of all its issues, as GitHub counts them (`openIssues` and `closedIssues` on the milestone `workBoard.issues` sends). The share rounds down, so 100% means every issue is closed. A server that sends no counts leaves the milestones out. |

Thread counts follow the thread list as it changes. The issue counts come with each read, and are left out while the board has no Issues section.

### Floating and its own window

The tab's header floats the board over the conversation or opens it in a window of its own, as the device tab does (`docs/ui.md`, "Floating windows"), and the card's pill or the window's header docks it back to the panel. It shows in one place at a time (`tern_work_board::spot`): floating closes its tab, its own window closes its card, and docking closes either. Its card is the project's, so it stays as the user moves between threads. Closing its tab, card or window closes it.

A click on a thread or an issue in the card or the window opens it in the main window, which comes forward. While the board shows anywhere, it reads the issues on the five-minute clock as the open sidebar board does, and a card or a window keeps up with the threads every second while the main window is hidden behind others.

## The queue file, removed

The board once listed a queue the coordinating thread wrote by hand to `~/Library/Application Support/tern/queue.json`. It drifted from GitHub as soon as a pull request merged, so the issues took its place. tern no longer reads the file, and it is safe to delete; a coordinator files GitHub issues with a milestone instead.
