# Work board

The work board is a tab of the right panel, which also floats over the conversation or opens in a window of its own. It shows the open GitHub issues of the project's repository, then its open pull requests, each with the thread working on it and where that thread stands. Upstream has no such board; it is tern's own, for running development as one coordinating thread that starts feature threads, with GitHub's issues and pull requests as the plan instead of a file kept by hand.

The project on screen is the open thread's, else the project a new thread would start in, else the first project. How it opens and moves is in [The wide board](#the-wide-board).

The board once also sat at the top of the sidebar's list, folding to its heading. It left the sidebar, as upstream's sidebar has no such block and the tab lists the same; the Issues page lists every issue with its milestone. The fold it kept (`workBoardOpen` in `settings.json`) is dropped from the file the next time tern saves its settings.

## Where a thread stands

The board shows a thread on the issue or the pull request it works on, with where it stands. The state comes from the thread list the server sends (`tern_work_board::work::WorkState`), checked in this order:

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

The pull request a thread's state reads is the one the Pull Request tab shows (`tern_git::pull_request::current`). The states order the issues threads work on: those that need the user first (needs input, failed, usage limit, waiting for review), then those at work (working, waiting on CI, waiting to merge), then those done.

Only a thread of the project that is not settled, archived or kept out of the sidebar (a subagent's, a side chat), and that ran at least once, can work on an issue or a pull request.

The board once also listed the threads themselves, with Settle on a done one and Settle done over them. It left them to the sidebar, which lists the same threads and settles them, and lists the open pull requests in their place.

A thread stopped on a usage limit or a failure opens with a click on its issue or pull request, where the thread's own notice offers to resume it at the reset or try again. The board does not resume a run by itself: what to do next is the user's call, made with the notice's whole context.

## Issues

First, the board lists the open issues of the project's GitHub repository. The server reads them with `workBoard.issues`, tern's own method (upstream's `issues.list` has neither milestones nor the pull requests that close an issue): the repository is the one the Pull Request tab reads (the remote `gh` marked, else `upstream`, `github` or `origin`), read with the GitHub credential the server already uses for pull requests. It reads at most 500 open issues, oldest first, and says so under the list when there are more.

Each issue's row takes the shape of upstream's issue row (`IssueRow.tsx`): a state glyph, then its number and title, over a line of meta. The glyph is upstream's open issue, a dot in a circle in the open pull request's green, or the state icon of the thread working on it. The meta line holds that thread's state, the first three labels as GitHub's own label pills, not upstream's label badges (`docs/ui.md`, Labels under Surfaces) with `+N` for the rest, and the pull request: the thread's with its checks, or else the open one GitHub says closes the issue, as a number alone. Up to three assignees show at the row's end as initials; upstream's assignee pictures, comment count and update time are not in what the server reads, so they are left out.

### Matching a thread to an issue

A thread of the project that can work on an item ([Where a thread stands](#where-a-thread-stands)) works on an issue when, checked in this order, the strongest kind winning:

1. one of its pull requests is one GitHub says closes the issue (`Closes #543` in its body, or linked by hand on GitHub);
2. it was started from the issue's row on the board (tern keeps which, `workBoardStarted` in `settings.json`, the 200 latest);
3. its title names the issue as `#543`, not as part of a longer number;
4. a part of its branch, split at `/`, `-`, `_` and `.`, is the issue's number (`feat/543-board`).

Among threads of the same kind, the one whose state comes first in the order above wins, then the one changed last.

### Order

Issues are grouped by milestone, in a fixed order that does not depend on the order GitHub sends them in:

1. milestones with a due date, the earliest first;
2. milestones without one, by title;
3. issues with no milestone, headed "No milestone".

Within a group, issues a thread works on come first, by their threads' states in the order above, then the others by number, lowest first. The heading's **Mine** filter keeps the issues assigned to the GitHub account the server reads as; **All** shows every one. The choice stays across launches (`workBoardIssues` in `settings.json`).

### Controls

- A click on an issue opens the thread working on it, or, with none, starts a new thread in the project with its composer holding a request to resolve the issue, its title and its link. An unsent draft the new thread already held stays, with the request added under it (`tern_work_board::issues::with_prompt`). Nothing is sent until the user sends it.
- Resting the pointer on an issue shows **Start thread** (when no thread works on it) and **Open on GitHub** at its end.
- **Refresh** in the board's header reads the issues and the pull requests again at once.

### When it reads

The board reads the issues and the pull requests while it shows, in the panel, a card or a window, the two on the same clock: at once when it opens or another project comes on screen, every five minutes after that (so opening it five minutes or more after the last read reads at once), and on Refresh (`tern_work_board::read::Reads`). With no board showing, nothing lists them, so none are read; the last project's are forgotten when another comes on screen. A read for a project that left the screen is dropped when it lands. A read in flight shows a spinner in the header; the issues and pull requests from the last read stay until the next one lands. Thread states need no read: they follow the thread list the server sends.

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

## Pull requests

Under the issues, the board lists the open pull requests of the project's GitHub repository. The server reads them with `pullRequests.list`, as the Pull Requests page does, for the project alone (`projectId`), open ones only, at most the 100 updated last; when there are more, a line under the list says so. They come in GitHub's order, the one updated last first (`tern_work_board::pulls`).

Each row takes the shape of an issue's: GitHub's glyph, the open pull request in green or a draft muted, then its number and title with the initial of who opened it at the end, over a line of meta: where the run of the thread working on it stands, when the agent's own, "Draft" for a draft, its checks (an icon and words: running, passed, failed), its review (approved, changes requested, review required), and its first three labels as GitHub's label pills with `+N` for the rest.

The row names the thread's run only when GitHub's draft, checks and review cannot say it (`WorkState::of_run`): Working, Needs input, Usage limit hit, and a failed turn, which reads "Agent failed" so it is not taken for the checks failing beside it. Waiting on CI, Waiting for review, Waiting to merge, Done, and Failed for failing checks only repeat what the pull request's own marks say, so the row leaves them out. The thread stays linked whatever its state: a click opens it, and its row shows picked while it is on screen.

A thread works on a pull request when the pull request is among the thread's own (`pullRequests` in the thread list): the same number in the same repository. Among several, the one whose state comes first in the order above wins, then the one changed last.

### Controls

- A click on a pull request opens the thread working on it, whatever its state, or, with none, opens the pull request on GitHub.
- Resting the pointer on a pull request shows **Open on GitHub** at its end.

### When it cannot

| Answer | What the board shows |
| --- | --- |
| The project has no GitHub remote (no host in the answer) | No Pull Requests section. |
| The server does not know `pullRequests.list` | No Pull Requests section. |
| No GitHub credential works (the host is not configured) | "Sign in to GitHub to see pull requests: run gh auth login." |
| GitHub could not be read (an error for the project) or anything else | "Couldn't read pull requests." and Refresh. |

A failed read leaves the pull requests of the last good read in place under the line.

A debug build run with `TERN_FAKE_WORK_BOARD` set lists made-up issues in three groups and made-up open pull requests, some with made-up threads in different states on them, in place of the server's.

## The wide board

"작업 현황" (W) in the right panel's launcher and "+" menu opens the board as a tab, wherever a project shows. It lists the issues and pull requests above, in that order and with those clicks and buttons, laid out as upstream's issues page lays out its list. How it looks is in `docs/ui.md` ("Work board" under the panel's tabs).

### Counts

Over the lists, counts say how the project stands at a glance, worked out from the last reads of the issues and the pull requests, so they count what the board lists, no agent is asked and no turn is spent (`tern_work_board::summary`):

| Count | What it counts |
| --- | --- |
| Open issues | The open issues read, before the Mine filter. |
| Open PRs | The open pull requests listed. |
| Drafts | Those of them that are drafts. |
| Checks failed | Those of them whose checks failed. |
| Assignees | The open issues read: those assigned to the account the server reads GitHub as (also when others share them), those assigned only to others, and those assigned to nobody. A server that does not say which account it reads as counts none as the viewer's and leaves that part out. |
| Milestones (issues) | Each milestone of the open issues, in the order the issues are grouped, with its closed issues of all its issues, as GitHub counts them (`openIssues` and `closedIssues` on the milestone `workBoard.issues` sends). The share rounds down, so 100% means every issue is closed. A server that sends no counts leaves the milestones out. |

The milestones count issues alone, where GitHub's milestone page counts pull requests too, so their heading says so. The issue counts come with each read of the issues and the pull request counts with each read of the pull requests; each is left out while the board has no section for them.

### Floating and its own window

The tab's header floats the board over the conversation or opens it in a window of its own, as the device tab does (`docs/ui.md`, "Floating windows"), and the card's pill or the window's header docks it back to the panel. It shows in one place at a time (`tern_work_board::spot`): floating closes its tab, its own window closes its card, and docking closes either. Its card is the project's, so it stays as the user moves between threads. Closing its tab, card or window closes it.

A click on an issue or a pull request in the card or the window opens its thread in the main window, which comes forward. While the board shows anywhere, it reads the issues and pull requests on the five-minute clock, and a card or a window keeps up with the threads every second while the main window is hidden behind others.

## The queue file, removed

The board once listed a queue the coordinating thread wrote by hand to `~/Library/Application Support/tern/queue.json`. It drifted from GitHub as soon as a pull request merged, so the issues took its place. tern no longer reads the file, and it is safe to delete; a coordinator files GitHub issues with a milestone instead.
