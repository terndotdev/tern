//! The work board: a right panel tab that pops out into a card over the
//! conversation or a window of its own, and docks back, as the device does.
//! It shows in one place at a time (`tern_work_board::spot`), and it lives
//! while it shows anywhere.
//!
//! It lists the project's open issues and pull requests, read while it
//! shows, each with the thread working on it from the thread list, and the
//! counts over them (`tern_work_board::summary`).

use std::collections::BTreeMap;

use tern_core::panel::{PanelTab, ToolTab};
use tern_devices::mini_player::Source;
use tern_protocol::pull_request_list::{
    PULL_REQUESTS_LIST, PullRequestListInput, PullRequestListResult, PullRequestListState,
};
use tern_protocol::work_board::{WORK_BOARD_ISSUES, WorkBoardIssues, WorkBoardIssuesInput};
use tern_work_board::issues::{Section, Started};
use tern_work_board::pulls;
use tern_work_board::read::{self, Answer};
use tern_work_board::spot::{self, Spot};
use tern_work_board::summary::Summary;
use tern_work_board_view::panel::{Event, Snapshot, WorkBoardPanel};

use super::*;

/// The project whose issues and pull requests the work board holds: its
/// server and id.
pub(super) type IssuesKey = (ServerKey, ProjectId);

/// The open pull requests one read of the work board asks for, the ones
/// updated last; the board says so under the list when there are more.
const PULLS_LIMIT: u32 = 100;

impl Workspace {
    /// Where the wide board shows now, if anywhere.
    pub(super) fn work_board_spot(&self) -> Option<Spot> {
        self.work_board.as_ref()?;
        Spot::of(
            self.panel
                .tabs
                .contains(&PanelTab::Tool(ToolTab::WorkBoard)),
            self.floating.board.get(&()).is_some(),
            self.in_window(&Source::WorkBoard),
        )
    }

    /// Shows the wide board in the panel, making it when it is not open
    /// anywhere, or brings its tab forward.
    pub(super) fn open_work_board(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.make_work_board(window, cx);
        match self.work_board_spot() {
            // Open elsewhere: the panel brings it back, as its menu would.
            Some(Spot::Floating | Spot::Window) => self.move_work_board(Some(Spot::Panel), cx),
            _ => {
                self.panel.tabs.open(
                    PanelTab::Tool(ToolTab::WorkBoard),
                    &prefs::get(cx).panel_tools,
                );
                self.sync_work_board(cx);
            }
        }
        // A board just opened reads the issues and pull requests at once
        // when they are due.
        self.read_work_board_when_due(cx);
        cx.notify();
    }

    fn make_work_board(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.work_board.is_some() {
            return;
        }
        let snapshot = self.work_snapshot(cx);
        let panel = cx.new(|_| WorkBoardPanel::new(snapshot, Spot::Panel));
        let events = cx.subscribe_in(&panel, window, |this, _, event, window, cx| {
            this.work_board_event(event, window, cx)
        });
        self.work_board = Some((panel, events));
    }

    /// Makes the wide board again for a thread whose panel has its tab, as
    /// it goes while a thread without one shows.
    pub(super) fn make_shown_work_board(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let tab = PanelTab::Tool(ToolTab::WorkBoard);
        if self.work_board.is_none() && self.panel.tabs.contains(&tab) {
            self.make_work_board(window, cx);
            self.read_work_board_when_due(cx);
        }
    }

    /// Moves the wide board `to` a place, or closes it with `None`. It
    /// leaves every other place first, so it shows in one at a time.
    pub(super) fn move_work_board(&mut self, to: Option<Spot>, cx: &mut Context<Self>) {
        if self.work_board.is_none() {
            return;
        }
        for spot in spot::closes(to) {
            match spot {
                Spot::Panel => {
                    let tab = PanelTab::Tool(ToolTab::WorkBoard);
                    self.panel.tabs.close(&tab);
                    self.close_tab_put_away(&tab);
                }
                Spot::Floating => {
                    self.floating.board.close(&());
                }
                Spot::Window => {
                    if self.in_window(&Source::WorkBoard) {
                        self.close_window(cx);
                    }
                }
            }
        }
        match to {
            Some(Spot::Panel) => {
                self.panel.tabs.open(
                    PanelTab::Tool(ToolTab::WorkBoard),
                    &prefs::get(cx).panel_tools,
                );
            }
            Some(Spot::Floating) => self.floating.board.open((), Source::WorkBoard),
            Some(Spot::Window) if !self.in_window(&Source::WorkBoard) => {
                self.open_window(Source::WorkBoard, cx);
            }
            Some(Spot::Window) => {}
            None => {}
        }
        self.sync_work_board(cx);
        cx.notify();
    }

    /// Gives the wide board what it shows now and where, and lets go of it
    /// once it shows nowhere: its tab closed, the user hid the tool, or
    /// another screen took its window.
    pub(super) fn sync_work_board(&mut self, cx: &mut Context<Self>) {
        let Some((panel, _)) = &self.work_board else {
            return;
        };
        let Some(spot) = self.work_board_spot() else {
            self.work_board = None;
            return;
        };
        let snapshot = self.work_snapshot(cx);
        panel.update(cx, |panel, cx| {
            panel.set_spot(spot, cx);
            panel.set(snapshot, cx);
        });
    }

    /// What the wide board shows: the project's issues and pull requests,
    /// with the counts.
    fn work_snapshot(&self, cx: &App) -> Snapshot {
        let issues = self.work_issues(cx);
        let pulls = self.work_pulls();
        // A debug build run with `TERN_FAKE_WORK_BOARD` counts the made-up
        // issues the board lists then.
        #[cfg(debug_assertions)]
        let fake = std::env::var_os("TERN_FAKE_WORK_BOARD")
            .is_some()
            .then(tern_work_board::testing::issues);
        #[cfg(not(debug_assertions))]
        let fake: Option<tern_protocol::work_board::WorkBoardIssues> = None;
        // The counts are of the issues the board lists: none without its
        // Issues section.
        let listing = fake
            .as_ref()
            .or(self.work_issues.listing.as_ref())
            .filter(|_| issues.is_some());
        Snapshot {
            summary: Summary::of(
                listing,
                pulls.as_ref().map(|section| section.rows.as_slice()),
            ),
            repository: listing.map(|listing| listing.repository.clone()),
            selected: self.selected.clone(),
            issues,
            pulls,
        }
    }

    /// Does what the wide board asks, in the main window, wherever the
    /// board shows.
    fn work_board_event(&mut self, event: &Event, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            Event::Open(id) => {
                if self.shell().threads.iter().any(|thread| &thread.id == id) {
                    self.select(Some(id.clone()), cx);
                    // From a card or a window, the thread shows in the main
                    // window, which comes forward.
                    window.activate_window();
                }
            }
            Event::OpenUrl(url) => cx.open_url(url),
            Event::Start(number) => {
                self.start_from_issue(*number, window, cx);
                window.activate_window();
            }
            Event::Refresh => {
                self.work_issues.refresh();
                self.work_pulls.refresh();
                self.read_work_board_when_due(cx);
            }
            Event::Filter(filter) => prefs::set_work_board_filter(*filter, cx),
            Event::Move(to) => self.move_work_board(*to, cx),
        }
        self.sync_work_board(cx);
        cx.notify();
    }

    /// The issues of the project on screen as the work board lists them,
    /// or `None` when it has no Issues section.
    pub(super) fn work_issues(&self, cx: &App) -> Option<Section> {
        let filter = prefs::get(cx).work_board_filter;
        let started = self.started_threads(cx);
        #[cfg(debug_assertions)]
        if std::env::var_os("TERN_FAKE_WORK_BOARD").is_some() {
            let threads = tern_work_board::testing::threads(Timestamp::now());
            let project = ProjectId(tern_work_board::testing::PROJECT.into());
            let mut reads = read::Reads::<()>::default();
            reads.listing = Some(tern_work_board::testing::issues());
            return Section::of(
                &reads,
                filter,
                &threads,
                &project,
                &started,
                tern_git::pull_request::current,
            );
        }
        let project = self.project_here()?;
        Section::of(
            &self.work_issues,
            filter,
            &self.threads_with_current_branches(),
            &project.id,
            &started,
            tern_git::pull_request::current,
        )
    }

    /// The open pull requests of the project on screen as the work board
    /// lists them, or `None` when it has no Pull Requests section.
    pub(super) fn work_pulls(&self) -> Option<pulls::Section> {
        #[cfg(debug_assertions)]
        if std::env::var_os("TERN_FAKE_WORK_BOARD").is_some() {
            let threads = tern_work_board::testing::threads(Timestamp::now());
            let project = ProjectId(tern_work_board::testing::PROJECT.into());
            let mut reads = read::Reads::<(), PullRequestListResult>::default();
            reads.listing = Some(tern_work_board::testing::pull_requests());
            return pulls::Section::of(&reads, &threads, &project, tern_git::pull_request::current);
        }
        let project = self.project_here()?;
        pulls::Section::of(
            &self.work_pulls,
            &self.threads_with_current_branches(),
            &project.id,
            tern_git::pull_request::current,
        )
    }

    /// The threads started from an issue on the work board.
    fn started_threads(&self, cx: &App) -> BTreeMap<ThreadId, Started> {
        prefs::get(cx).work_board_started.iter().cloned().collect()
    }

    /// The project whose issues and pull requests the work board should
    /// hold now.
    fn issues_key(&self) -> Option<IssuesKey> {
        let server = self.servers.active_key()?.clone();
        let project = self.project_here()?.id.clone();
        Some((server, project))
    }

    /// Starts a read of the issues and one of the pull requests when they
    /// are due: a new project on screen or the board just opened, five
    /// minutes past the last read while the board is open, or a refresh
    /// asked for. Both go on the same clock, so they read together.
    pub(super) fn read_work_board_when_due(&mut self, cx: &mut Context<Self>) {
        let key = self.issues_key();
        // Only the board lists them, so they are read while it shows in the
        // panel, a card or a window.
        let open = self.work_board.is_some();
        let now = std::time::Instant::now();
        let issues_due = self.work_issues.due(key.as_ref(), open, now);
        let pulls_due = self.work_pulls.due(key.as_ref(), open, now);
        if !issues_due && !pulls_due {
            return;
        }
        let Some(key) = key else {
            return;
        };
        self.refresh_worktree_branches(Some(&key.1), Reread::Stale);
        let Some(backend) = self.backend() else {
            // No server to ask yet: ask again on the next tick.
            if issues_due {
                self.work_issues.refresh();
            }
            if pulls_due {
                self.work_pulls.refresh();
            }
            return;
        };
        // Both calls go out before either read is noted, as the backend
        // is borrowed from the workspace.
        let issues = issues_due.then(|| {
            backend.call::<_, WorkBoardIssues>(
                WORK_BOARD_ISSUES,
                WorkBoardIssuesInput {
                    project_id: key.1.clone(),
                },
            )
        });
        let pulls = pulls_due.then(|| {
            backend.call::<_, PullRequestListResult>(
                PULL_REQUESTS_LIST,
                PullRequestListInput {
                    state: PullRequestListState::Open,
                    project_id: Some(key.1.clone()),
                    limit: Some(PULLS_LIMIT),
                    ..PullRequestListInput::default()
                },
            )
        });
        if let Some(answer) = issues {
            self.work_issues.start(now);
            let key = key.clone();
            self._work_issues_read = Some(cx.spawn(async move |this, cx| {
                let answer = match answer.await {
                    Ok(result) => Answer::of(result),
                    // The backend went away with the call.
                    Err(_) => Answer::Problem(read::Problem::Failed),
                };
                let _ = this.update(cx, |this, cx| {
                    if this.work_issues.finish(&key, answer) {
                        cx.notify();
                    }
                });
            }));
        }
        if let Some(answer) = pulls {
            self.work_pulls.start(now);
            self._work_pulls_read = Some(cx.spawn(async move |this, cx| {
                let answer = match answer.await {
                    Ok(result) => Answer::of_pulls(result),
                    // The backend went away with the call.
                    Err(_) => Answer::Problem(read::Problem::Failed),
                };
                let _ = this.update(cx, |this, cx| {
                    if this.work_pulls.finish(&key, answer) {
                        cx.notify();
                    }
                });
            }));
        }
        cx.notify();
    }

    /// Starts a new thread in the project on screen from issue `number`,
    /// with its composer holding a request to resolve it.
    pub(super) fn start_from_issue(
        &mut self,
        number: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(listing), Some(project)) = (
            self.work_issues.listing.as_ref(),
            self.project_here().map(|project| project.id.clone()),
        ) else {
            return;
        };
        let Some(issue) = listing.issues.iter().find(|issue| issue.number == number) else {
            return;
        };
        let prompt = (tern_work_board_view::text::t(cx).resolve_prompt)(
            issue.number,
            &issue.title,
            &issue.url,
        );
        let started = Started {
            repository: listing.repository.clone(),
            number,
        };
        self.new_thread(project.clone(), cx);
        // A project that left the shell opens no draft; the thread on screen
        // keeps its composer.
        if self.draft.as_ref() != Some(&project) {
            return;
        }
        self.issue_draft = Some(started);
        self.thread_view
            .update(cx, |view, cx| view.fill_draft(prompt, window, cx));
    }
}

/// Asks every second whether the work board's issues and pull requests are
/// due a read.
pub(super) fn watch_work_issues(cx: &mut Context<Workspace>) -> Task<()> {
    cx.spawn(async move |this, cx| {
        loop {
            if this
                .update(cx, |this, cx| {
                    this.read_work_board_when_due(cx);
                    // A card or a window of the wide board keeps up while
                    // the main window, hidden behind others, draws nothing.
                    this.sync_work_board(cx);
                })
                .is_err()
            {
                break;
            }
            cx.background_executor().timer(read::TICK).await;
        }
    })
}
