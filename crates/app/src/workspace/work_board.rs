//! The wide work board beside the sidebar's: a right panel tab that pops
//! out into a card over the conversation or a window of its own, and docks
//! back, as the device does. It shows in one place at a time
//! (`tern_work_board::spot`), and it lives while it shows anywhere.
//!
//! It shows what the sidebar's board does, worked out from the same thread
//! list and issues, with the counts over them (`tern_work_board::summary`).

use tern_core::panel::{PanelTab, ToolTab};
use tern_devices::mini_player::Source;
use tern_work_board::spot::{self, Spot};
use tern_work_board::summary::Summary;
use tern_work_board_view::panel::{Event, Snapshot, WorkBoardPanel};

use super::*;

impl Workspace {
    /// Where the wide board shows now, if anywhere.
    pub(super) fn work_board_spot(&self) -> Option<Spot> {
        self.work_board.as_ref()?;
        Spot::of(
            self.panel_tabs
                .contains(&PanelTab::Tool(ToolTab::WorkBoard)),
            self.floating.board.get(&()).is_some(),
            self.in_window(&Source::WorkBoard),
        )
    }

    /// Shows the wide board in the panel, making it when it is not open
    /// anywhere, or brings its tab forward.
    pub(super) fn open_work_board(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.work_board.is_none() {
            let snapshot = self.work_snapshot(cx);
            let panel = cx.new(|_| WorkBoardPanel::new(snapshot, Spot::Panel));
            let events = cx.subscribe_in(&panel, window, |this, _, event, window, cx| {
                this.work_board_event(event, window, cx)
            });
            self.work_board = Some((panel, events));
        }
        match self.work_board_spot() {
            // Open elsewhere: the panel brings it back, as its menu would.
            Some(Spot::Floating | Spot::Window) => self.move_work_board(Some(Spot::Panel), cx),
            _ => {
                self.panel_tabs.open(
                    PanelTab::Tool(ToolTab::WorkBoard),
                    &prefs::get(cx).panel_tools,
                );
                self.sync_work_board(cx);
            }
        }
        // A board just opened reads the issues at once when they are due.
        self.read_issues_when_due(cx);
        cx.notify();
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
                    self.panel_tabs.close(&PanelTab::Tool(ToolTab::WorkBoard));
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
                self.panel_tabs.open(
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

    /// What the wide board shows: the sidebar's board, with the counts.
    fn work_snapshot(&self, cx: &App) -> Snapshot {
        let rows = self.work_rows();
        let issues = self.work_issues(cx);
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
            summary: Summary::of(&rows, listing),
            repository: listing.map(|listing| listing.repository.clone()),
            selected: self.selected.clone(),
            rows,
            issues,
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
            Event::Settle(threads) => self.settle_all(threads.clone(), cx),
            Event::OpenUrl(url) => cx.open_url(url),
            Event::Start(number) => {
                self.start_from_issue(*number, window, cx);
                window.activate_window();
            }
            Event::Refresh => {
                self.work_issues.refresh();
                self.read_issues_when_due(cx);
            }
            Event::Filter(filter) => prefs::set_work_board_filter(*filter, cx),
            Event::Move(to) => self.move_work_board(*to, cx),
        }
        self.sync_work_board(cx);
        cx.notify();
    }
}
