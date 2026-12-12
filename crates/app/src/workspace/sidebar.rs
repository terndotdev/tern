//! The sidebar: a search, the threads as cards under their project groups
//! and shelves, the settled threads last, and a footer with the app's pages.
//!
//! The list draws only the rows on screen. Its rows are plain data, worked
//! out again only when what they depend on changes, and a change splices in
//! only the rows that differ, so the rows around keep their place.

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use gpui_kit::component::menu::ContextMenuExt as _;
use tern_l10n::Locale;
use tern_protocol::server::{OptionDescriptor, OptionKind};
use tern_protocol::work_board::{WORK_BOARD_ISSUES, WorkBoardIssues, WorkBoardIssuesInput};
use tern_providers::model_picker;
use tern_sidebar::hover_card as hover_facts;
use tern_sidebar::{Entry, Group, Heading, SidebarSettings, View, width};
use tern_sidebar_view::card::{
    self, Card, GROUP_GAP, ROW_INSET, card_height, card_lines, heading_row,
};
use tern_sidebar_view::hover_card::{AgentModel, ThreadHover, branch_label, thread_hover_card};
use tern_ui::hover_card::{HoverCard, OnRest, hover_card_on};
use tern_work_board::issues::{Filter, Section, Started};
use tern_work_board::read::{self, Answer};
use tern_work_board::work::{self, WorkRow};
use tern_work_board_view::board::{self, Actions, Board};

use super::*;

#[cfg(test)]
mod tests;

/// The chosen effort, using the same choice labels as the composer. A
/// selection can outlive its model's catalog or include a newer value.
fn hover_effort(
    selection: &ModelSelection,
    options: &[OptionDescriptor],
    locale: Locale,
) -> Option<String> {
    let reasoning = model_picker::layout(options).reasoning;
    models::set_options(selection)
        .into_iter()
        .find_map(|(id, value)| {
            let value = value.as_str()?;
            if let Some(option) = reasoning.filter(|option| option.id == id)
                && let OptionKind::Select { options, .. } = &option.kind
            {
                return Some(
                    options
                        .iter()
                        .find(|choice| choice.id == value)
                        .map_or_else(
                            || value.to_owned(),
                            |choice| crate::l10n::choice_name_in(locale, &id, value, &choice.label),
                        ),
                );
            }
            model_picker::is_reasoning_id(&id).then(|| value.to_owned())
        })
}

/// What shows in place of the conversation, as the sidebar's footer sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Shown {
    Thread,
    Archive,
    PullRequests,
    Issues,
    Settings,
}

/// What the sidebar's bottom row holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FooterRow {
    /// Settings, Pull requests, Issues and the archive as icon buttons.
    Icons,
    /// One wide Back button to the view the page replaced, as upstream's
    /// footer on a utility page (`SidebarUtilityMenu`).
    Back,
}

/// The footer's row for what shows: the Back button on the archive and the
/// Pull Requests and Issues pages, the icons otherwise, and none while
/// Settings shows, which draws its own sidebar with its own way back.
pub(super) fn footer_row(shown: Shown) -> Option<FooterRow> {
    match shown {
        Shown::Thread => Some(FooterRow::Icons),
        Shown::Archive | Shown::PullRequests | Shown::Issues => Some(FooterRow::Back),
        Shown::Settings => None,
    }
}

/// Header actions handle their own clicks without activating the row around them.
fn header_actions() -> Stateful<Div> {
    h_flex()
        .id("header-actions")
        .flex_none()
        .on_click(|_, _, cx| cx.stop_propagation())
}

/// One row of the sidebar's list, apart from how it draws, so a list that
/// did not change keeps its rows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Row {
    /// The work board, first in the list while not searching.
    Board(WorkBoard),
    /// A server's name, while more than one is followed.
    Server(ServerKey),
    /// Why a server lists nothing yet.
    ServerNote(ServerKey),
    /// What the server's list holds. `lines` is how many lines a thread's
    /// card shows, which sets its height.
    Entry {
        server: ServerKey,
        entry: Entry,
        lines: usize,
    },
    /// The heading over the threads the server found by their messages.
    FoundHeading,
    Found {
        id: ThreadId,
        lines: usize,
    },
}

/// What the work board shows: the project's threads, its issues, and
/// whether it is open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct WorkBoard {
    rows: Vec<WorkRow>,
    issues: Option<Section>,
    open: bool,
}

/// The project whose issues the work board holds: its server and id.
pub(super) type IssuesKey = (ServerKey, ProjectId);

/// What the rows depend on beyond the servers' news, which bumps
/// [`Workspace::sidebar_epoch`].
#[derive(Debug, Clone, PartialEq)]
pub(super) struct RowsKey {
    epoch: u64,
    active: Option<ServerKey>,
    query: String,
    shelves: Shelves,
    settings: SidebarSettings,
    collapsed: BTreeSet<String>,
    found: Vec<ThreadId>,
    /// The minute, for snoozes that end.
    minute: i64,
    /// The work board, when it shows.
    board: Option<WorkBoard>,
}

/// The sidebar's list and what it shows.
pub(super) struct SidebarList {
    pub state: ListState,
    pub rows: Rc<Vec<Row>>,
    key: Option<RowsKey>,
}

impl Default for SidebarList {
    fn default() -> Self {
        Self {
            state: ListState::new(0, ListAlignment::Top, px(200.)),
            rows: Rc::default(),
            key: None,
        }
    }
}

/// Dragged to resize the sidebar.
#[derive(Clone)]
pub(super) struct SidebarResize;

impl Workspace {
    /// The width the sidebar has now, as dragged or as set.
    pub(super) fn sidebar_width(&self, window: &Window, cx: &App) -> f32 {
        let window = f32::from(window.viewport_size().width);
        let set = self
            .dragged_sidebar_width
            .unwrap_or_else(|| f32::from(prefs::get(cx).sidebar_width));
        width::clamp(set, window)
    }

    /// Follows the sidebar's edge as it is dragged.
    pub(super) fn drag_sidebar_edge(&mut self, x: Pixels, window: &Window, cx: &mut Context<Self>) {
        let window = f32::from(window.viewport_size().width);
        self.dragged_sidebar_width = Some(width::clamp(f32::from(x), window));
        cx.notify();
    }

    /// Keeps the width a drag on the sidebar's edge left.
    pub(super) fn end_sidebar_drag(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.drag_sidebar_edge(window.mouse_position().x, window, cx);
        if let Some(width) = self.dragged_sidebar_width.take() {
            prefs::set_sidebar_width(width, cx);
        }
    }

    /// A line under the search when the list below it would be empty.
    pub(super) fn sidebar_note(&self, cx: &App) -> Option<&'static str> {
        let query = self.search.read(cx).value();
        let searching = !query.trim().is_empty();
        let none_match = !self.sidebar.rows.iter().any(|row| {
            matches!(
                row,
                Row::Found { .. }
                    | Row::Entry {
                        entry: Entry::Working(_) | Entry::Thread { .. },
                        ..
                    }
            )
        });
        (searching && none_match).then_some(sidebar_text(cx).no_thread_matches)
    }

    /// Asks the server for the threads whose messages match the search, once
    /// typing pauses.
    pub(super) fn search_messages(&mut self, cx: &mut Context<Self>) {
        let Some(query) = search::server_query(&self.search.read(cx).value()) else {
            self.message_search = None;
            self._search_wait = None;
            return;
        };
        if self
            .message_search
            .as_ref()
            .is_some_and(|(searched, _)| *searched == query)
        {
            return;
        }
        self._search_wait = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(search::DEBOUNCE_MS))
                .await;
            let _ = this.update(cx, |this, _| {
                if let Some(backend) = this.backend() {
                    backend.search_threads(query);
                }
            });
        }));
    }

    /// Opens find in `thread`, just opened from the sidebar, at the message
    /// the search listed it for, as upstream's sidebar opens a message match.
    pub(super) fn find_message_match(
        &mut self,
        thread: &ThreadId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let query = self.search.read(cx).value().to_string();
        if !self
            .found_in_messages(&query)
            .iter()
            .any(|listed| &listed.id == thread)
        {
            return;
        }
        let Some(found) = self
            .message_search
            .as_ref()
            .and_then(|(_, matches)| matches.iter().find(|found| &found.thread_id == thread))
        else {
            return;
        };
        let find = tern_conversation::find::query_for_snippet(&found.snippet, &query);
        let message = found.message_id.clone();
        self.thread_view
            .update(cx, |view, cx| view.open_find_at(find, message, window, cx));
    }

    /// The threads to list for their messages under the current search.
    pub(super) fn found_in_messages(&self, query: &str) -> Vec<&ThreadShell> {
        match (&self.message_search, search::server_query(query)) {
            (Some((searched, matches)), Some(current)) if *searched == current => {
                search::message_matches(self.shell(), query, matches)
                    .into_iter()
                    .map(|(thread, _)| thread)
                    .collect()
            }
            _ => Vec::new(),
        }
    }

    /// The shelves the list opens: those the user opened, or every one while
    /// searching, since their threads stay searchable.
    pub(super) fn shelves_shown(&self, query: &str) -> Shelves {
        if query.trim().is_empty() {
            self.shelves
        } else {
            Shelves {
                snoozed: true,
                settled: true,
            }
        }
    }

    /// The active server's list as the sidebar shows it now, for the
    /// shortcuts that step through it.
    pub(super) fn listing(&self, cx: &App) -> tern_sidebar::Listing {
        let prefs = prefs::get(cx);
        let query = self.search.read(cx).value();
        self.shell().sidebar(&View {
            settings: &prefs.sidebar,
            query: &query,
            shelves: self.shelves_shown(&query),
            collapsed: &prefs.collapsed_groups,
            now: Timestamp::now(),
        })
    }

    pub(super) fn sidebar_shows_branches(cx: &App) -> bool {
        use tern_sidebar::row_layout::{Item, Line};

        prefs::get(cx).sidebar.row_layout.line_of(Item::Branch) != Line::Hidden
    }

    /// Works the rows out again when what they depend on changed, and
    /// splices into the list only those that differ.
    pub(super) fn sync_sidebar(&mut self, cx: &App) {
        let prefs = prefs::get(cx);
        let query = self.search.read(cx).value().to_string();
        let now = Timestamp::now();
        let found: Vec<ThreadId> = self
            .found_in_messages(&query)
            .into_iter()
            .map(|thread| thread.id.clone())
            .collect();
        // While searching, the list is about the matches.
        let board = query
            .trim()
            .is_empty()
            .then(|| WorkBoard {
                rows: self.work_rows(),
                issues: self.work_issues(cx),
                open: prefs.work_board_open,
            })
            .filter(|board| board::shows(&board.rows, board.issues.as_ref()));
        let key = RowsKey {
            epoch: self.sidebar_epoch,
            active: self.servers.active_key().cloned(),
            query,
            shelves: self.shelves,
            settings: prefs.sidebar.clone(),
            collapsed: prefs.collapsed_groups.clone(),
            found,
            minute: now.as_second() / 60,
            board,
        };
        if self.sidebar.key.as_ref() == Some(&key) {
            return;
        }
        if Self::sidebar_shows_branches(cx) {
            self.read_sidebar_branches(false);
        }
        let shelves = self.shelves_shown(&key.query);
        let several = self.servers.len() > 1;
        let mut rows: Vec<Row> = key.board.clone().map(Row::Board).into_iter().collect();
        for (server_key, server) in self.servers.iter() {
            if several {
                rows.push(Row::Server(server_key.clone()));
            }
            // With one server, the footer already says how its connection is.
            let waiting =
                !matches!(server.status, ConnectionStatus::Connected) || !server.shell.synchronized;
            if several && waiting {
                rows.push(Row::ServerNote(server_key.clone()));
            }
            let listing = server.shell.sidebar(&View {
                settings: &key.settings,
                query: &key.query,
                shelves,
                collapsed: &key.collapsed,
                now,
            });
            let find = |id: &ThreadId| server.shell.threads.iter().find(|thread| &thread.id == id);
            let has_branch = |thread: &ThreadShell| {
                branch_label(
                    thread,
                    self.checkout_for(thread, self.servers.is_active(server_key)),
                    cx,
                )
                .is_some()
            };
            for entry in listing.entries {
                let lines = match &entry {
                    Entry::Working(id) => find(id)
                        .map(|thread| card_lines(&key.settings, thread, has_branch(thread), false)),
                    Entry::Thread { id, grouped } => find(id).map(|thread| {
                        card_lines(&key.settings, thread, has_branch(thread), *grouped)
                    }),
                    _ => Some(0),
                };
                rows.push(Row::Entry {
                    server: server_key.clone(),
                    entry,
                    lines: lines.unwrap_or(0),
                });
            }
        }
        if !key.found.is_empty() {
            rows.push(Row::FoundHeading);
            for id in &key.found {
                let lines = self
                    .shell()
                    .threads
                    .iter()
                    .find(|thread| &thread.id == id)
                    .map_or(0, |thread| {
                        let has_branch =
                            branch_label(thread, self.checkout_for(thread, true), cx).is_some();
                        card_lines(&key.settings, thread, has_branch, false)
                    });
                rows.push(Row::Found {
                    id: id.clone(),
                    lines,
                });
            }
        }
        let old = &self.sidebar.rows;
        let prefix = old.iter().zip(&rows).take_while(|(a, b)| a == b).count();
        let rest = old.len().min(rows.len()) - prefix;
        let suffix = old
            .iter()
            .rev()
            .zip(rows.iter().rev())
            .take(rest)
            .take_while(|(a, b)| a == b)
            .count();
        if prefix != old.len() || old.len() != rows.len() {
            // The list keeps the row at its top in view, so rows put in
            // above it would scroll the list down. A list at its top stays
            // there instead, as does one that was empty.
            let top = ListOffset {
                item_ix: 0,
                offset_in_item: px(0.),
            };
            let at_top = old.is_empty() || self.sidebar.state.logical_scroll_top() == top;
            self.sidebar
                .state
                .splice(prefix..old.len() - suffix, rows.len() - prefix - suffix);
            if at_top {
                self.sidebar.state.scroll_to(top);
            }
        }
        self.sidebar.rows = Rc::new(rows);
        self.sidebar.key = Some(key);
    }

    pub(super) fn render_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        self.sync_sidebar(cx);
        let t = t(cx);
        let theme = cx.theme();
        let width = self.sidebar_width(window, cx);
        let list = list(
            self.sidebar.state.clone(),
            cx.processor(|this, index: usize, window, cx| this.render_row(index, window, cx)),
        )
        .size_full();
        let header = v_flex()
            .w_full()
            .gap_2()
            .px_2()
            .pt_2()
            .pb_1()
            .child(
                h_flex()
                    .gap_1()
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&self.search)
                                .appearance(false)
                                .prefix(
                                    Icon::new(IconName::Search)
                                        .small()
                                        .text_color(cx.theme().muted_foreground)
                                        .mr_1(),
                                )
                                .cleanable(true),
                        ),
                    )
                    .child(
                        Button::new("sidebar-add-project")
                            .ghost()
                            .small()
                            .size(px(28.))
                            .icon(Icon::empty().path("icons/folder-plus.svg"))
                            .tooltip(t.add_project)
                            .disabled(self.backend().is_none())
                            .on_click(
                                cx.listener(|this, _, window, cx| this.pick_project(window, cx)),
                            ),
                    )
                    .child(
                        Button::new("sidebar-new-thread")
                            .ghost()
                            .small()
                            .size(px(28.))
                            .icon(Icon::empty().path("icons/square-pen.svg"))
                            .tooltip(t.new_thread)
                            .disabled(self.backend().is_none())
                            .on_click(cx.listener(|this, _, _, cx| this.new_thread_here(cx))),
                    ),
            )
            .when_some(self.sidebar_note(cx), |this, note| {
                this.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(note),
                )
            });
        v_flex()
            .key_context(super::find::SIDEBAR_CONTEXT)
            .track_focus(&self.sidebar_focus)
            .w(px(width))
            .flex_none()
            .h_full()
            .bg(theme.sidebar)
            .text_color(theme.sidebar_foreground)
            .border_r_1()
            .border_color(theme.sidebar_border)
            .child(header)
            .child(div().flex_1().min_h_0().px_2().child(list))
            .child(self.render_sidebar_footer(cx))
    }

    /// The sidebar's right edge, drawn after the pane beside it so presses on
    /// its overlap stop here before reaching what lies on either side.
    pub(super) fn render_sidebar_edge(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let width = self.sidebar_width(window, cx);
        let dragging = self.dragged_sidebar_width.is_some();
        right_panel::resize_edge("sidebar-edge", dragging, cx)
            .left(px(width - 3.))
            .on_drag(SidebarResize, |_, _, _, cx| {
                cx.new(|_| right_panel::NoDragImage)
            })
            .on_click(cx.listener(|this, event: &ClickEvent, _, cx| {
                if event.click_count() == 2 {
                    this.dragged_sidebar_width = None;
                    prefs::set_sidebar_width(width::DEFAULT, cx);
                }
            }))
    }

    /// The threads of the project on screen as the work board lists them.
    pub(super) fn work_rows(&self) -> Vec<WorkRow> {
        // A debug build run with `TERN_FAKE_WORK_BOARD` set shows a thread
        // in each state, to see the board without a server that has them.
        #[cfg(debug_assertions)]
        if std::env::var_os("TERN_FAKE_WORK_BOARD").is_some() {
            let threads = tern_work_board::testing::threads(Timestamp::now());
            let project = ProjectId(tern_work_board::testing::PROJECT.into());
            return work::rows(&threads, &project, tern_git::pull_request::current);
        }
        let Some(project) = self.project_here() else {
            return Vec::new();
        };
        work::rows(
            &self.shell().threads,
            &project.id,
            tern_git::pull_request::current,
        )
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

    /// The threads started from an issue on the work board.
    fn started_threads(&self, cx: &App) -> BTreeMap<ThreadId, Started> {
        prefs::get(cx).work_board_started.iter().cloned().collect()
    }

    /// The project whose issues the work board should hold now.
    fn issues_key(&self) -> Option<IssuesKey> {
        let server = self.servers.active_key()?.clone();
        let project = self.project_here()?.id.clone();
        Some((server, project))
    }

    /// Starts a read of the issues when one is due: a new project on
    /// screen, five minutes past the last read while the board is open, or
    /// a refresh asked for.
    pub(super) fn read_issues_when_due(&mut self, cx: &mut Context<Self>) {
        let key = self.issues_key();
        // The wide board reads on the same clock as the sidebar's.
        let open = prefs::get(cx).work_board_open || self.work_board.is_some();
        let now = std::time::Instant::now();
        if !self.work_issues.due(key.as_ref(), open, now) {
            return;
        }
        let Some(key) = key else {
            return;
        };
        self.refresh_worktree_branches(Some(&key.1));
        let Some(backend) = self.backend() else {
            // No server to ask yet: ask again on the next tick.
            self.work_issues.refresh();
            return;
        };
        let answer = backend.call::<_, WorkBoardIssues>(
            WORK_BOARD_ISSUES,
            WorkBoardIssuesInput {
                project_id: key.1.clone(),
            },
        );
        self.work_issues.start(now);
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

    /// The work board at the top of the list: where the project's threads
    /// stand, then its issues.
    fn render_work_board(&self, work: &WorkBoard, cx: &mut Context<Self>) -> AnyElement {
        let workspace = cx.weak_entity();
        let open = Rc::new(move |id: &ThreadId, _: &mut Window, cx: &mut App| {
            let id = id.clone();
            let _ = workspace.update(cx, |this, cx| {
                if this.shell().threads.iter().any(|thread| thread.id == id) {
                    this.select(Some(id), cx);
                }
            });
        });
        let toggle = Rc::new(|_: &mut Window, cx: &mut App| {
            let open = prefs::get(cx).work_board_open;
            prefs::set_work_board_open(!open, cx);
        });
        let workspace = cx.weak_entity();
        let settle = Rc::new(
            move |threads: Vec<ThreadId>, _: &mut Window, cx: &mut App| {
                let _ = workspace.update(cx, |this, cx| this.settle_all(threads, cx));
            },
        );
        let open_url = Rc::new(|url: &str, _: &mut Window, cx: &mut App| cx.open_url(url));
        let workspace = cx.weak_entity();
        let start = Rc::new(move |number: u64, window: &mut Window, cx: &mut App| {
            let _ = workspace.update(cx, |this, cx| this.start_from_issue(number, window, cx));
        });
        let workspace = cx.weak_entity();
        let refresh = Rc::new(move |_: &mut Window, cx: &mut App| {
            let _ = workspace.update(cx, |this, cx| {
                this.work_issues.refresh();
                this.read_issues_when_due(cx);
            });
        });
        let filter = Rc::new(|filter: Filter, _: &mut Window, cx: &mut App| {
            prefs::set_work_board_filter(filter, cx);
        });
        let thread_card = |id: &ThreadId, cx: &App| self.board_thread_card(id, cx);
        let workspace = cx.weak_entity();
        let thread_rest = Rc::new(move |id: &ThreadId, _: &mut Window, cx: &mut App| {
            let _ = workspace.update(cx, |this, cx| {
                this.ask_folder_branch(id);
                cx.notify();
            });
        });
        board::board(
            Board {
                rows: &work.rows,
                issues: work.issues.as_ref(),
                open: work.open,
                selected: self.selected.as_ref(),
                actions: Actions {
                    open,
                    toggle,
                    settle,
                    open_url,
                    start,
                    refresh,
                    filter,
                    thread_rest: Some(thread_rest),
                },
                thread_card: &thread_card,
            },
            cx,
        )
        .unwrap_or_else(|| div().into_any_element())
    }

    /// The hover card of a thread on the work board, as its sidebar row
    /// shows it.
    fn board_thread_card(&self, id: &ThreadId, cx: &App) -> Option<HoverCard> {
        let server = self.servers.active_key()?;
        #[cfg(debug_assertions)]
        if std::env::var_os("TERN_FAKE_WORK_BOARD").is_some() {
            let threads = tern_work_board::testing::threads(Timestamp::now());
            let thread = threads.iter().find(|thread| &thread.id == id)?;
            return Some(self.thread_hover_card(server, thread, self.project_here(), cx));
        }
        let owner = self.servers.get(server)?;
        let thread = owner.shell.threads.iter().find(|thread| &thread.id == id)?;
        let project = owner
            .shell
            .projects
            .iter()
            .find(|project| project.id == thread.project_id);
        Some(self.thread_hover_card(server, thread, project, cx))
    }

    /// A thread's hover card: what `tern_sidebar::hover_card` lists of it,
    /// with what the workspace knows of its server.
    fn thread_hover_card(
        &self,
        server: &ServerKey,
        thread: &ThreadShell,
        project: Option<&tern_protocol::shell::ProjectShell>,
        cx: &App,
    ) -> HoverCard {
        let owner = self.servers.get(server);
        let providers = owner
            .and_then(|owner| owner.config.as_ref())
            .map_or(&[][..], |config| config.providers.as_slice());
        let instance = hover_facts::instance(thread);
        let provider = providers
            .iter()
            .find(|provider| Some(provider.instance_id.as_str()) == instance);
        let agent = provider.and_then(|provider| {
            let driver = provider.driver.as_deref()?;
            let slug = thread
                .model_selection
                .0
                .get("model")
                .and_then(|model| model.as_str())
                .unwrap_or_default();
            let model = provider.models.iter().find(|model| model.slug == slug);
            let name = model.map_or_else(
                || slug.to_owned(),
                |model| models::short_name(&model.name, model.short_name.as_deref(), Some(driver)),
            );
            let options = model
                .and_then(|model| model.capabilities.as_ref())
                .map_or(&[][..], |capabilities| {
                    capabilities.option_descriptors.as_slice()
                });
            let effort = hover_effort(&thread.model_selection, options, tern_ui::text::locale(cx));
            let instance = provider
                .display_name
                .as_ref()
                .filter(|_| hover_facts::names_instance(provider, providers))
                .cloned();
            Some(AgentModel {
                mark: tern_providers_view::usage::provider_icon(Some(driver), 12., cx),
                model: name,
                instance,
                effort,
            })
        });
        thread_hover_card(
            ThreadHover {
                thread,
                project,
                machine: self
                    .server_names()
                    .into_iter()
                    .find(|(key, _)| key == server)
                    .map(|(_, name)| name),
                checkout: self.checkout_for(thread, self.servers.is_active(server)),
                agent,
                handed_off_from: hover_facts::handed_off_from(thread, providers),
                terminals: owner.map_or(0, |owner| owner.terminals.running(&thread.id)),
            },
            cx,
        )
    }

    /// What shows in place of the conversation.
    fn shown(&self) -> Shown {
        if self.settings.is_some() {
            Shown::Settings
        } else if self.archive.is_some() {
            Shown::Archive
        } else if self.listing_shows(listings::ListingKind::Pulls) {
            Shown::PullRequests
        } else if self.listing_shows(listings::ListingKind::Issues) {
            Shown::Issues
        } else {
            Shown::Thread
        }
    }

    /// Goes back from the archive or a listing page to the view it replaced,
    /// as Esc does.
    fn leave_page_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.archive.is_some() {
            self.close_archive(window, cx);
        } else {
            self.close_listing(window, cx);
        }
    }

    /// The footer: news and errors, the servers, and a row of the app's
    /// pages, or the Back button while one of them shows.
    fn render_sidebar_footer(&self, cx: &mut Context<Self>) -> Div {
        let row = match footer_row(self.shown()) {
            Some(FooterRow::Back) => self.render_footer_back(cx).into_any_element(),
            Some(FooterRow::Icons) => self.render_footer_icons(cx).into_any_element(),
            None => div().into_any_element(),
        };
        let t = t(cx);
        let st = sidebar_text(cx);
        let theme = cx.theme();
        // The notes start where the list's headings' words do (10px margin
        // and 8px padding), so they read as one column.
        let notes = v_flex()
            .w_full()
            .min_w_0()
            .gap_1()
            .pl(px(18.))
            .pr_2()
            .text_xs()
            .text_color(theme.muted_foreground)
            // The connection, followed by a dot in its color, and the
            // server buttons on one line. With more servers, each server's
            // row says how it is, so the line keeps only the buttons.
            .child({
                let workspace = cx.weak_entity();
                let active = self
                    .server_names()
                    .into_iter()
                    .find(|(key, _)| self.servers.is_active(key));
                let lone = self.servers.len() < 2;
                h_flex()
                    .w_full()
                    .min_h(px(24.))
                    .gap_1p5()
                    .when(lone, |this| {
                        this.child(div().min_w_0().truncate().child(self.status_text(cx)))
                            .children(
                                self.servers
                                    .active()
                                    .map(|server| dot(status_color(server, cx)).into_any_element()),
                            )
                    })
                    .child(div().flex_1())
                    .when(!self.servers.is_empty(), |this| {
                        this.child(
                            look::icon_button("add-server", IconName::Plus, t.add_server).on_click(
                                cx.listener(|this, _, window, cx| {
                                    tern_connections_view::connect::add_server(this, window, cx)
                                }),
                            ),
                        )
                        .children(active.map(|(key, name)| {
                            look::icon_button(
                                "remove-server",
                                Icon::empty().path("icons/server-off.svg"),
                                t.remove_server,
                            )
                            .on_click(move |_, window, cx| {
                                remove_server_dialog(
                                    key.clone(),
                                    name.clone().into(),
                                    workspace.clone(),
                                    window,
                                    cx,
                                )
                            })
                        }))
                    })
            })
            .when_some(self.undos.notice(), |this, (action, count)| {
                this.child(
                    h_flex()
                        .w_full()
                        .gap_1()
                        .justify_between()
                        .child(div().min_w_0().child((st.undo_notice)(action, count)))
                        .child(
                            Button::new("undo-thread-action")
                                .ghost()
                                .xsmall()
                                .label(st.undo_with_shortcut)
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.undo_thread_action(cx)),
                                ),
                        ),
                )
            })
            .when_some(self.notice.clone(), |this, notice| {
                this.child(tern_providers_view::email::text_with(
                    &notice,
                    self.notice_email.as_deref(),
                ))
                .child(
                    Button::new("dismiss-notice")
                        .ghost()
                        .xsmall()
                        .label(t.dismiss)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.notice = None;
                            cx.notify();
                        })),
                )
            })
            .when_some(self.error.clone(), |this, error| {
                this.child(
                    div()
                        .text_color(theme.danger)
                        .child((t.could_not_do_that)(&error)),
                )
                .child(
                    Button::new("dismiss-error")
                        .ghost()
                        .xsmall()
                        .label(t.dismiss)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.error = None;
                            cx.notify();
                        })),
                )
            });
        v_flex()
            .w_full()
            .flex_none()
            .gap_1()
            .pt_1()
            .pb_1()
            .border_t_1()
            .border_color(theme.sidebar_border)
            .child(notes)
            .child(row)
    }

    /// Upstream's footer: 32px buttons, 4px apart, Settings then the
    /// workspace's pull requests and issues, then the archive. The thread's
    /// own pull request opens from the menus, the palette and the tool panel.
    fn render_footer_icons(&self, cx: &mut Context<Self>) -> Div {
        let t = t(cx);
        let st = sidebar_text(cx);
        let listings = tern_listings_view::text::t(cx);
        let connected = self.backend().is_some();
        let icon = |id: &'static str, icon: Icon, tooltip: &'static str| {
            look::icon_button(id, icon, tooltip).size(px(32.))
        };
        h_flex()
            .px_2()
            .gap_1()
            .child(
                icon(
                    "sidebar-settings",
                    IconName::Settings.into(),
                    t.settings_title,
                )
                .on_click(cx.listener(|this, _, window, cx| this.open_settings(window, cx))),
            )
            .child(
                icon(
                    "sidebar-pull-requests",
                    Icon::empty().path("icons/git-pull-request.svg"),
                    listings.pull_requests,
                )
                .disabled(!connected)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.toggle_listing(listings::ListingKind::Pulls, window, cx)
                })),
            )
            .child(
                icon(
                    "sidebar-issues",
                    Icon::empty().path("icons/circle-dot.svg"),
                    listings.issues,
                )
                .disabled(!connected)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.toggle_listing(listings::ListingKind::Issues, window, cx)
                })),
            )
            .child(
                icon(
                    "sidebar-archive",
                    IconName::Inbox.into(),
                    st.archived_threads,
                )
                .disabled(!connected)
                .on_click(cx.listener(|this, _, window, cx| this.toggle_archive(window, cx))),
            )
    }

    /// Upstream's Back button on a utility page (`SidebarMenuButton`): the
    /// row's full width, 32px high, an arrow and the word in medium muted
    /// text, filled only under the pointer. Going back needs no server, so it
    /// stays enabled while the server is away.
    fn render_footer_back(&self, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme();
        let (muted, foreground) = (theme.muted_foreground, theme.sidebar_foreground);
        div().px_2().child(
            h_flex()
                .id("sidebar-back")
                .w_full()
                .h(px(32.))
                .px_2()
                .gap_2()
                .rounded(theme.radius)
                .text_sm()
                .font_medium()
                .text_color(muted.opacity(0.8))
                .cursor_pointer()
                .hover(|this| this.bg(look::hover_fill(cx)).text_color(foreground))
                .on_click(cx.listener(|this, _, window, cx| this.leave_page_back(window, cx)))
                .child(Icon::new(IconName::ArrowLeft).size_4())
                .child(div().min_w_0().truncate().child(sidebar_text(cx).back)),
        )
    }

    /// Draws the list's row at `index`.
    fn render_row(&mut self, index: usize, _: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(row) = self.sidebar.rows.get(index).cloned() else {
            return div().into_any_element();
        };
        match row {
            Row::Board(work) => self.render_work_board(&work, cx),
            Row::Server(key) => self.render_server_row(&key, cx),
            Row::ServerNote(key) => {
                let note = self
                    .servers
                    .get(&key)
                    .map(|server| server_status(server, cx))
                    .unwrap_or_default();
                div()
                    .w_full()
                    .h(px(22.))
                    .px_2()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .truncate()
                    .child(note)
                    .into_any_element()
            }
            Row::FoundHeading => heading_row(
                "heading-found".into(),
                sidebar_text(cx).in_messages.into(),
                None,
                cx,
            )
            .into_any_element(),
            Row::Found { id, lines } => {
                let Some(key) = self.servers.active_key().cloned() else {
                    return div().into_any_element();
                };
                self.render_card(&key, &id, false, false, lines, cx)
            }
            Row::Entry {
                server,
                entry,
                lines,
            } => match entry {
                Entry::Working(id) => self.render_card(&server, &id, false, true, lines, cx),
                Entry::Thread { id, grouped } => {
                    self.render_card(&server, &id, grouped, false, lines, cx)
                }
                Entry::Group(group) => self.render_group(&server, &group, cx),
                Entry::Heading(heading) => self.render_heading(&server, heading, cx),
            },
        }
    }

    /// A server's name over its threads, with how its connection is.
    fn render_server_row(&self, key: &ServerKey, cx: &mut Context<Self>) -> AnyElement {
        let Some(server) = self.servers.get(key) else {
            return div().into_any_element();
        };
        let name = self
            .server_names()
            .into_iter()
            .find(|(named, _)| named == key)
            .map(|(_, name)| name)
            .unwrap_or_default();
        let color = status_color(server, cx);
        let (menu_key, menu_name, workspace) = (
            key.clone(),
            SharedString::from(name.clone()),
            cx.weak_entity(),
        );
        let switch = key.clone();
        h_flex()
            .id(SharedString::from(format!("server-{}", key.origin())))
            .w_full()
            .h(px(28.))
            .px_2()
            .gap_2()
            .text_xs()
            .font_medium()
            .text_color(cx.theme().sidebar_foreground.opacity(0.7))
            .child(dot(color))
            .child(div().flex_1().min_w_0().truncate().child(name))
            .child(
                header_actions().child(
                    Button::new(SharedString::from(format!("server-menu-{}", key.origin())))
                        .ghost()
                        .xsmall()
                        .icon(IconName::Ellipsis)
                        .dropdown_menu(move |menu, _, cx| {
                            let (key, name, workspace) =
                                (menu_key.clone(), menu_name.clone(), workspace.clone());
                            menu.item(PopupMenuItem::new(t(cx).remove_server).on_click(
                                move |_, window, cx| {
                                    remove_server_dialog(
                                        key.clone(),
                                        name.clone(),
                                        workspace.clone(),
                                        window,
                                        cx,
                                    )
                                },
                            ))
                        }),
                ),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                if !this.servers.is_active(&switch) {
                    this.switch_to(&switch, cx);
                }
            }))
            .into_any_element()
    }

    /// The header over a shelf, which opens or folds it.
    fn render_heading(
        &self,
        server: &ServerKey,
        heading: Heading,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = sidebar_text(cx);
        // A shelf's count, whether it is open, and where that is kept.
        type Shelf = (usize, bool, fn(&mut Shelves) -> &mut bool);
        let (label, shelf): (&str, Option<Shelf>) = match heading {
            Heading::Pinned => (t.pinned, None),
            Heading::Snoozed { count, open } => (
                t.snoozed,
                Some((count, open, |shelves| &mut shelves.snoozed)),
            ),
            Heading::Settled { count, open } => (
                t.settled,
                Some((count, open, |shelves| &mut shelves.settled)),
            ),
        };
        let searching = !self.search.read(cx).value().trim().is_empty();
        let id = SharedString::from(format!("heading-{}-{label}", server.origin()));
        let row = heading_row(id, label.into(), shelf.map(|(count, _, _)| count), cx);
        // While searching, matches always show, so there is nothing to fold.
        match shelf.filter(|_| !searching) {
            Some((_, open, kept)) => row
                .child(
                    Icon::new(if open {
                        IconName::ChevronDown
                    } else {
                        IconName::ChevronRight
                    })
                    .size_3()
                    .text_color(cx.theme().muted_foreground),
                )
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| {
                    let open = kept(&mut this.shelves);
                    *open = !*open;
                    cx.notify();
                }))
                .into_any_element(),
            None => row.into_any_element(),
        }
    }

    /// A project group's header: its badge, name and thread count, folding
    /// its threads on a click, with the project's menu.
    fn render_group(
        &self,
        server: &ServerKey,
        group: &Group,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let t = t(cx);
        let active = self.servers.is_active(server);
        let project = self.servers.get(server).and_then(|server| {
            server
                .shell
                .projects
                .iter()
                .find(|project| project.id == group.project)
        });
        let target = project.map(|project| menus::ProjectTarget {
            id: project.id.clone(),
            title: project.title.clone().into(),
            folder: project.workspace_root.clone().into(),
            local: self.on_this_mac(),
            workspace: cx.weak_entity(),
        });
        let hover = SharedString::from(format!("group-{}-{}", server.origin(), group.key));
        let key = group.key.clone();
        let new_on = ServerProject::new(server.clone(), group.project.clone());
        let new_id = SharedString::from(format!("new-thread-{}-{}", server.origin(), group.key));
        let menu_id = SharedString::from(format!("project-menu-{}-{}", server.origin(), group.key));
        let header = h_flex()
            .id(SharedString::from(format!(
                "group-header-{}-{}",
                server.origin(),
                group.key
            )))
            .group(hover.clone())
            .w_full()
            // Upstream's folder header (`SidebarProjectFolderHeader`): 32px,
            // 10px in, the 16px icon and the name 10px apart, so the name
            // starts 36px in, where the rows under it start too.
            .h_8()
            .mt_1()
            .px(px(ROW_INSET))
            .gap(px(GROUP_GAP))
            .rounded(px(look::RADIUS_MD))
            .cursor_pointer()
            .text_sm()
            .hover(|this| this.bg(theme.sidebar_accent.opacity(0.5)))
            .child(card::project_badge(&group.title, cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_medium()
                    .text_color(theme.sidebar_foreground.opacity(0.9))
                    .child(group.title.clone()),
            )
            .child(
                header_actions()
                    .invisible()
                    .group_hover(hover, |this| this.visible())
                    .when_some(target.clone().filter(|_| active), |this, target| {
                        this.child(
                            Button::new(menu_id)
                                .ghost()
                                .xsmall()
                                .icon(IconName::Ellipsis)
                                .dropdown_menu(move |menu, window, cx| {
                                    menus::project_menu(menu, &target, window, cx)
                                }),
                        )
                    })
                    .child(
                        Button::new(new_id)
                            .ghost()
                            .xsmall()
                            .icon(IconName::Plus)
                            .tooltip(t.new_thread)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.new_thread_on(new_on.clone(), cx)
                            })),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(group.count.to_string()),
            )
            .child(
                Icon::new(if group.collapsed {
                    IconName::ChevronRight
                } else {
                    IconName::ChevronDown
                })
                .size_3()
                .text_color(theme.muted_foreground),
            )
            .on_click(move |_, _, cx| prefs::toggle_group(&key, cx));
        match target.filter(|_| active) {
            Some(target) => header
                .context_menu(move |menu, window, cx| {
                    menus::project_menu(menu, &target, window, cx)
                })
                .into_any_element(),
            None => header.into_any_element(),
        }
    }

    /// A thread's card: the lines its row layout gives, as a shelf card when
    /// `working`.
    fn render_card(
        &self,
        server: &ServerKey,
        id: &ThreadId,
        grouped: bool,
        working: bool,
        lines: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(owner) = self.servers.get(server) else {
            return div().into_any_element();
        };
        let Some(thread) = owner.shell.threads.iter().find(|thread| &thread.id == id) else {
            return div().h(card_height(lines)).into_any_element();
        };
        let prefs = prefs::get(cx);
        let active_server = self.servers.is_active(server);
        let project = owner
            .shell
            .projects
            .iter()
            .find(|project| project.id == thread.project_id);
        let machine = self
            .server_names()
            .into_iter()
            .find(|(key, _)| key == server)
            .map(|(_, name)| name)
            .unwrap_or_default();
        let driver = {
            let instance = thread.provider_instance_id.as_deref().or_else(|| {
                thread
                    .model_selection
                    .0
                    .get("instanceId")
                    .and_then(|id| id.as_str())
            });
            owner.config.as_ref().and_then(|config| {
                config
                    .providers
                    .iter()
                    .find(|provider| Some(provider.instance_id.as_str()) == instance)
                    .and_then(|provider| provider.driver.clone())
            })
        };
        let selected = active_server
            && if self.picked.is_empty() {
                self.selected.as_ref() == Some(&thread.id)
            } else {
                self.picked.contains(&thread.id)
            };
        let card_id = SharedString::from(format!("card-{}-{}", server.origin(), thread.id));
        let card = card::card(
            Card {
                id: card_id.clone(),
                thread,
                branch: branch_label(thread, self.checkout_for(thread, active_server), cx),
                project,
                machine,
                agent: &|cx| tern_providers_view::usage::provider_icon(driver.as_deref(), 12., cx),
                settings: &prefs.sidebar,
                grouped,
                working,
                lines,
                selected,
            },
            cx,
        );
        // The pointer resting on a row reads the branch of the folder it
        // works in, which its card compares with its own.
        let on_rest: Option<OnRest> = active_server.then(|| {
            let workspace = cx.weak_entity();
            let id = thread.id.clone();
            Rc::new(move |_: &mut Window, cx: &mut App| {
                let _ = workspace.update(cx, |this, cx| {
                    this.ask_folder_branch(&id);
                    cx.notify();
                });
            }) as OnRest
        });
        let card = hover_card_on(
            card,
            card_id,
            on_rest,
            |cx| {
                Some(
                    self.thread_hover_card(server, thread, project, cx)
                        .into_any_element(),
                )
            },
            cx,
        );
        if !active_server {
            let target = ServerThread::new(server.clone(), thread.id.clone());
            return card
                .on_click(cx.listener(move |this, _, _, cx| this.select_on(target.clone(), cx)))
                .into_any_element();
        }
        let id = thread.id.clone();
        let menu = self.thread_menu(thread, cx);
        let workspace = cx.weak_entity();
        card.on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
            this.click_thread(id.clone(), event.modifiers(), window, cx)
        }))
        .context_menu(move |popup, window, cx| {
            if menus::is_picked(&workspace, &menu.id, cx) {
                return menus::picked_menu(popup, &workspace, cx);
            }
            thread_menu(popup, &menu, &workspace, window, cx)
        })
        .into_any_element()
    }

    /// What a thread's menu offers, read when its row is drawn.
    fn thread_menu(&self, thread: &ThreadShell, cx: &App) -> ThreadMenu {
        let now = Timestamp::now();
        let pinned = thread.pinned_at.is_some();
        // Where the thread sits in the pinned list, and how long the list is.
        let (pin_index, pin_count) = if pinned {
            let list = self.shell().pinned_threads(now);
            let index = list.iter().position(|row| row.id == thread.id);
            (index, list.len())
        } else {
            (None, 0)
        };
        let snoozed = tern_core::shell::is_snoozed(thread, now);
        ThreadMenu {
            id: thread.id.clone(),
            title: thread.title.clone().into(),
            pinned,
            can_move_up: pin_index.is_some_and(|index| index > 0),
            can_move_down: pin_index.is_some_and(|index| index + 1 < pin_count),
            settled: is_settled(thread),
            regenerating: thread.title_regeneration.is_some()
                || self.regenerating.iter().any(|(id, _)| id == &thread.id),
            snoozed,
            snoozable: !snoozed && snooze::can_snooze(thread),
            destinations: self
                .shell()
                .projects
                .iter()
                .filter(|project| project.id != thread.project_id)
                .map(|project| (project.id.clone(), project.title.clone().into()))
                .collect(),
            extras: self.thread_extras(thread, cx),
        }
    }
}

/// What a thread's menu needs, read when its row is drawn.
#[derive(Clone)]
pub(super) struct ThreadMenu {
    pub id: ThreadId,
    title: SharedString,
    pinned: bool,
    can_move_up: bool,
    can_move_down: bool,
    settled: bool,
    regenerating: bool,
    snoozed: bool,
    snoozable: bool,
    /// The projects the thread can move to.
    destinations: Vec<(ProjectId, SharedString)>,
    extras: menus::ThreadExtras,
}

/// The menu of one thread's row.
fn thread_menu(
    menu: PopupMenu,
    data: &ThreadMenu,
    workspace: &WeakEntity<Workspace>,
    window: &mut Window,
    cx: &mut App,
) -> PopupMenu {
    let t = t(cx);
    let st = sidebar_text(cx);
    let action =
        |label: &'static str,
         act: fn(ThreadId, SharedString, WeakEntity<Workspace>, &mut Window, &mut App)| {
            let (id, title, workspace) = (data.id.clone(), data.title.clone(), workspace.clone());
            PopupMenuItem::new(label).on_click(move |_, window, cx| {
                act(id.clone(), title.clone(), workspace.clone(), window, cx)
            })
        };
    let pin = if data.pinned {
        action(st.unpin, |id, _, workspace, _, cx| {
            dispatch(&workspace, sidebar_command::unpin_thread(id), cx)
        })
    } else {
        action(st.pin, |id, _, workspace, _, cx| {
            let key = workspace
                .upgrade()
                .and_then(|this| pin_order::top_key(this.read(cx).shell()));
            dispatch(&workspace, sidebar_command::pin_thread(id, key), cx)
        })
    };
    let settle = if data.settled {
        action(st.unsettle, |id, _, workspace, _, cx| {
            dispatch(&workspace, sidebar_command::unsettle_thread(id), cx)
        })
    } else {
        action(st.settle, |id, _, workspace, _, cx| {
            // The workspace outlives its menus.
            let _ = workspace.update(cx, |workspace, cx| workspace.settle(id, cx));
        })
    };
    let wake = action(st.wake, |id, _, workspace, _, cx| {
        dispatch(&workspace, sidebar_command::wake_thread(id), cx)
    });
    let move_up = action(st.move_up, |id, _, workspace, _, cx| {
        move_pin(&workspace, id, true, cx)
    });
    let move_down = action(st.move_down, |id, _, workspace, _, cx| {
        move_pin(&workspace, id, false, cx)
    });
    let (snooze_id, snooze_workspace) = (data.id.clone(), workspace.clone());
    let (move_id, move_workspace, destinations) = (
        data.id.clone(),
        workspace.clone(),
        data.destinations.clone(),
    );
    menu.when(!data.settled, |menu| menu.item(pin))
        .when(data.can_move_up, |menu| menu.item(move_up))
        .when(data.can_move_down, |menu| menu.item(move_down))
        .item(settle)
        .when(data.snoozed, |menu| menu.item(wake))
        .when(data.snoozable, |menu| {
            let presets = PopupMenu::build(window, cx, move |menu, _, cx| {
                let now = jiff::ZonedDateTime::now();
                snooze::presets(&now, text::locale(cx))
                    .into_iter()
                    .fold(menu, |menu, preset| {
                        let (id, workspace) = (snooze_id.clone(), snooze_workspace.clone());
                        let label = if preset.when.is_empty() {
                            preset.label
                        } else {
                            format!("{}  {}", preset.label, preset.when)
                        };
                        menu.item(PopupMenuItem::new(label).on_click(move |_, _, cx| {
                            let until = preset.until.clone();
                            dispatch(
                                &workspace,
                                sidebar_command::snooze_thread(id.clone(), until),
                                cx,
                            )
                        }))
                    })
            });
            menu.item(PopupMenuItem::submenu(st.snooze, presets))
        })
        .when(!destinations.is_empty(), |menu| {
            let projects = PopupMenu::build(window, cx, move |menu, _, _| {
                destinations.iter().fold(menu, |menu, (project, title)| {
                    let (id, project, workspace) =
                        (move_id.clone(), project.clone(), move_workspace.clone());
                    menu.item(PopupMenuItem::new(title.clone()).on_click(move |_, _, cx| {
                        let (id, project) = (id.clone(), project.clone());
                        // The workspace outlives its menus.
                        let _ = workspace.update(cx, |this, cx| this.move_thread(id, project, cx));
                    }))
                })
            });
            menu.item(PopupMenuItem::submenu(st.move_to_project, projects))
        })
        .map(|menu| menus::thread_extra_items(menu, &data.extras, workspace, window, cx))
        .item(action(t.rename, rename_thread_dialog))
        .item(
            action(st.regenerate_title, |id, _, workspace, _, cx| {
                // The workspace outlives its menus.
                let _ = workspace.update(cx, |workspace, cx| workspace.regenerate_title(id, cx));
            })
            .disabled(data.regenerating),
        )
        .item(action(st.archive, |id, _, workspace, _, cx| {
            dispatch(&workspace, sidebar_command::archive_thread(id), cx)
        }))
        .separator()
        .item(action(t.delete_ellipsis, delete_dialog))
}

fn move_pin(workspace: &WeakEntity<Workspace>, thread: ThreadId, up: bool, cx: &mut App) {
    // The workspace outlives its menus.
    let _ = workspace.update(cx, |workspace, cx| workspace.move_pin(&thread, up, cx));
}

/// Asks every second whether the work board's issues are due a read.
pub(super) fn watch_work_issues(cx: &mut Context<Workspace>) -> Task<()> {
    cx.spawn(async move |this, cx| {
        loop {
            if this
                .update(cx, |this, cx| {
                    this.read_issues_when_due(cx);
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
