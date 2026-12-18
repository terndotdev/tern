//! The wide work board: the project's open issues, then its open pull
//! requests, laid out as upstream's issues page lays out its list
//! (`IssuesPage.tsx`, `IssueRow.tsx`), for a right panel tab, a card
//! floating over the conversation, or a window of its own. The sidebar lists
//! the threads, so the board shows a thread only on the issue or the pull
//! request it works on. Over the lists, counts read off the last reads say
//! how the project stands at a glance: how many issues and pull requests are
//! open, how many of those are drafts or failed their checks, whose the
//! issues are, and how far each milestone is. Nothing here asks an agent.
//!
//! The board shows in one place at a time (`tern_work_board::spot`): its
//! header moves it, and the app does the move when it hears [`Event::Move`].

use gpui_kit::component::button::Button;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_protocol::ids::ThreadId;
use tern_ui::look::{self, Lucide, Spinner};
use tern_work_board::issues::{Filter, IssueRow, Section};
use tern_work_board::pulls::{self, PullRow};
use tern_work_board::read::Problem;
use tern_work_board::spot::Spot;
use tern_work_board::summary::{Assignees, Progress, Summary};

use crate::marks::{
    checks_state, chip, pull_request, pull_request_number, review, state_color, state_glyph,
};
use crate::text::{Text, t};

/// The labels an issue's or a pull request's row shows, as upstream's row
/// does; the rest count as `+N`.
const ROW_LABELS: usize = 3;
/// The assignees an issue's row shows, as upstream's row does.
const ROW_ASSIGNEES: usize = 3;
/// The room the floating card's pill takes over the header's end.
const PILL_ROOM: f32 = 112.;
/// The narrowest a count's tile gets before the tiles wrap.
const TILE_MIN: f32 = 96.;

/// What the board asks the app to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// Open the thread.
    Open(ThreadId),
    OpenUrl(String),
    /// Start a new thread from the issue with this number.
    Start(u64),
    /// Read the issues and the pull requests again now.
    Refresh,
    Filter(Filter),
    /// Show the board there instead, or nowhere with `None`.
    Move(Option<Spot>),
}

/// What the board shows, which the app works out from the issues, the pull
/// requests and the thread list.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Snapshot {
    /// The Issues section, `None` when there is none.
    pub issues: Option<Section>,
    /// The Pull Requests section, `None` when there is none.
    pub pulls: Option<pulls::Section>,
    pub summary: Summary,
    /// The thread on screen, whose issue or pull request shows selected.
    pub selected: Option<ThreadId>,
    /// `owner/name` of the repository the issues are read from.
    pub repository: Option<String>,
}

/// The wide board, where it shows now.
pub struct WorkBoardPanel {
    snapshot: Snapshot,
    spot: Spot,
    scroll: ScrollHandle,
}

impl EventEmitter<Event> for WorkBoardPanel {}

impl WorkBoardPanel {
    pub fn new(snapshot: Snapshot, spot: Spot) -> Self {
        Self {
            snapshot,
            spot,
            scroll: ScrollHandle::new(),
        }
    }

    /// Shows `snapshot`, drawing again only when it changed.
    pub fn set(&mut self, snapshot: Snapshot, cx: &mut Context<Self>) {
        if self.snapshot != snapshot {
            self.snapshot = snapshot;
            cx.notify();
        }
    }

    pub fn spot(&self) -> Spot {
        self.spot
    }

    /// Follows a move: the header offers the other places.
    pub fn set_spot(&mut self, spot: Spot, cx: &mut Context<Self>) {
        if self.spot != spot {
            self.spot = spot;
            cx.notify();
        }
    }

    /// The line along the top: the repository, Refresh, and the places the
    /// board can move to. The floating card's pill moves it instead, so
    /// there the line keeps room for the pill.
    fn header(&self, text: &'static Text, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme().clone();
        let name = self
            .snapshot
            .repository
            .clone()
            .unwrap_or_else(|| text.title.to_owned());
        // Each section's read: whether it runs, and whether it is the
        // first, which the section's skeleton shows instead.
        let reads: Vec<(bool, bool)> = self
            .snapshot
            .issues
            .iter()
            .map(|section| (section.loading, section.first_read))
            .chain(
                self.snapshot
                    .pulls
                    .iter()
                    .map(|section| (section.loading, section.first_read)),
            )
            .collect();
        let refresh = (!reads.is_empty()).then(|| {
            if reads.iter().any(|(loading, first)| *loading && !first) {
                h_flex()
                    .flex_none()
                    .size_6()
                    .justify_center()
                    .child(Spinner::new().xsmall().color(theme.muted_foreground))
                    .into_any_element()
            } else {
                look::icon_button("work-board-panel-refresh", IconName::RotateCw, text.refresh)
                    .disabled(reads.iter().any(|(loading, _)| *loading))
                    .on_click(emit(Event::Refresh, cx))
                    .into_any_element()
            }
        });
        let moves: Vec<Button> = match self.spot {
            Spot::Panel => vec![
                look::icon_button(
                    "work-board-panel-float",
                    Lucide::PictureInPicture2,
                    text.float,
                )
                .on_click(emit(Event::Move(Some(Spot::Floating)), cx)),
                look::icon_button(
                    "work-board-panel-window",
                    Lucide::AppWindow,
                    text.open_in_window,
                )
                .on_click(emit(Event::Move(Some(Spot::Window)), cx)),
            ],
            Spot::Window => vec![
                look::icon_button(
                    "work-board-panel-dock",
                    Lucide::PanelRight,
                    text.back_to_panel,
                )
                .on_click(emit(Event::Move(Some(Spot::Panel)), cx)),
            ],
            Spot::Floating => Vec::new(),
        };
        look::panel_header(cx)
            .gap_2()
            .when(self.spot == Spot::Floating, |this| this.pr(px(PILL_ROOM)))
            .child(
                Icon::new(Lucide::ListTodo)
                    .size_3p5()
                    .flex_none()
                    .text_color(theme.muted_foreground),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_sm()
                    .font_medium()
                    .child(name),
            )
            .children(refresh)
            .children(moves)
    }

    /// The counts of what the board lists, a tile each: the open issues,
    /// then the open pull requests, their drafts and those whose checks
    /// failed. A list the board has no counts for yet has no tiles.
    fn counts(&self, text: &'static Text, cx: &App) -> Option<Div> {
        let theme = cx.theme();
        let summary = &self.snapshot.summary;
        let mut tiles = Vec::new();
        if let Some(issues) = &summary.issues {
            tiles.push(tile(text.open_issues, issues.open, theme.info, cx));
        }
        if let Some(pulls) = summary.pulls {
            tiles.push(tile(text.open_pull_requests, pulls.open, theme.success, cx));
            tiles.push(tile(text.drafts, pulls.drafts, theme.muted_foreground, cx));
            tiles.push(tile(text.checks_failing, pulls.failing, theme.danger, cx));
        }
        (!tiles.is_empty()).then(|| h_flex().w_full().flex_wrap().gap_2().children(tiles))
    }

    /// Whose the open issues are, and how far each milestone is.
    fn issue_counts(&self, text: &'static Text, cx: &App) -> Vec<AnyElement> {
        let Some(issues) = &self.snapshot.summary.issues else {
            return Vec::new();
        };
        let mut sections = Vec::new();
        if issues.open > 0 {
            sections.push(
                v_flex()
                    .w_full()
                    .gap_1p5()
                    .child(heading(text.assignees, Some(issues.open), [], cx))
                    .child(div().px_3().child(assignees(&issues.assignees, text, cx)))
                    .into_any_element(),
            );
        }
        if !issues.milestones.is_empty() {
            sections.push(
                v_flex()
                    .w_full()
                    .gap_1p5()
                    .child(heading(text.milestones, None, [], cx))
                    .children(
                        issues
                            .milestones
                            .iter()
                            .map(|progress| milestone(progress, text, cx)),
                    )
                    .into_any_element(),
            );
        }
        sections
    }

    /// The Issues section: its heading with the filter, why the last read
    /// failed, then the issues by milestone.
    fn issues(&self, section: &Section, text: &'static Text, cx: &mut Context<Self>) -> AnyElement {
        let filter = self.filter(section.filter, text, cx);
        let mut body = v_flex().w_full().gap_1().child(heading(
            text.issues,
            (!section.first_read).then(|| section.shown()),
            [filter],
            cx,
        ));
        if section.first_read {
            return body
                .child(skeleton(
                    "work-board-issues-loading",
                    true,
                    text.loading_issues,
                    cx,
                ))
                .into_any_element();
        }
        if let Some(problem) = section.problem {
            let words = match problem {
                Problem::SignedOut => text.signed_out,
                Problem::NotFound => text.not_found,
                Problem::RateLimited => text.rate_limited,
                Problem::Failed => text.read_failed,
            };
            body = body.child(note(true, words, cx));
        } else if section.groups.is_empty() {
            body = body.child(note(
                false,
                match section.filter {
                    Filter::All => text.no_issues,
                    Filter::Mine => text.no_issues_mine,
                },
                cx,
            ));
        }
        for group in &section.groups {
            let rows: Vec<AnyElement> = group
                .issues
                .iter()
                .map(|issue| self.issue_row(issue, text, cx))
                .collect();
            body = body.child(
                v_flex()
                    .w_full()
                    .pt_2()
                    .gap_0p5()
                    .child(group_heading(
                        group.milestone.as_deref().unwrap_or(text.no_milestone),
                        group.issues.len(),
                        cx,
                    ))
                    .children(rows),
            );
        }
        if section.truncated {
            body = body.child(note(false, text.truncated, cx));
        }
        body.into_any_element()
    }

    /// All or Mine, as a pair of segments.
    fn filter(&self, current: Filter, text: &'static Text, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let segment = |filter: Filter, label: &'static str, cx: &mut Context<Self>| {
            let chosen = filter == current;
            div()
                .id(match filter {
                    Filter::All => "work-board-panel-all",
                    Filter::Mine => "work-board-panel-mine",
                })
                .px_2()
                .rounded_sm()
                .cursor_pointer()
                .map(|this| {
                    if chosen {
                        this.bg(theme.accent)
                            .font_medium()
                            .text_color(theme.accent_foreground)
                    } else {
                        this.text_color(theme.muted_foreground)
                            .hover(|this| this.text_color(theme.foreground))
                    }
                })
                .when(!chosen, |this| {
                    this.on_click(emit(Event::Filter(filter), cx))
                })
                .child(label)
        };
        h_flex()
            .flex_none()
            .p_0p5()
            .gap_0p5()
            .rounded(px(look::RADIUS_MD))
            .border_1()
            .border_color(theme.border)
            .text_xs()
            .font_normal()
            .child(segment(Filter::All, text.all, cx))
            .child(segment(Filter::Mine, text.mine, cx))
            .into_any_element()
    }

    /// An issue's row as upstream's (`IssueRow.tsx`): its glyph, its number
    /// and title with its assignees at the end, over the state of the
    /// thread on it, its labels and its pull request. A click opens the
    /// thread, or starts one from the issue.
    fn issue_row(
        &self,
        issue: &IssueRow,
        text: &'static Text,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let id = SharedString::from(format!("work-board-panel-issue-{}", issue.number));
        let mut buttons = Vec::new();
        if issue.thread.is_none() {
            buttons.push(
                row_button(
                    &id,
                    "start",
                    Icon::empty().path("icons/message-square-plus.svg"),
                    text.start_thread,
                )
                .on_click(emit(Event::Start(issue.number), cx)),
            );
        }
        buttons.push(
            row_button(
                &id,
                "github",
                Icon::empty().path("icons/external-link.svg"),
                text.open_on_github,
            )
            .on_click(emit(Event::OpenUrl(issue.url.clone()), cx)),
        );
        // Upstream's open issue: a dot in a circle, in the open pull
        // request's green. An issue a thread works on shows the thread's
        // state instead.
        let icon = match &issue.thread {
            Some(thread) => state_glyph(thread.state, px(16.), cx),
            None => Icon::empty()
                .path("icons/circle-dot.svg")
                .size_4()
                .text_color(theme.success)
                .into_any_element(),
        };
        let more = issue.labels.len().saturating_sub(ROW_LABELS);
        let meta = h_flex()
            .min_w_0()
            .gap_1p5()
            .children(issue.thread.as_ref().map(|thread| {
                div()
                    .flex_none()
                    .text_color(state_color(thread.state, cx))
                    .child(text.state(thread.state))
            }))
            .child(
                h_flex()
                    .min_w_0()
                    .gap_1()
                    .overflow_hidden()
                    .children(
                        issue
                            .labels
                            .iter()
                            .take(ROW_LABELS)
                            .map(|label| chip(label, cx)),
                    )
                    .when(more > 0, |this| {
                        this.child(div().flex_none().child(format!("+{more}")))
                    }),
            )
            .children(issue.pull_request.as_ref().map(|mark| {
                // GitHub's own link says nothing of the checks; the
                // thread's does.
                if issue.thread.is_some() {
                    pull_request(mark, text, cx)
                } else {
                    pull_request_number(mark, cx)
                }
            }));
        let status = (!issue.assignees.is_empty()).then(|| avatars(&issue.assignees, cx));
        let click = match &issue.thread {
            Some(thread) => Event::Open(thread.id.clone()),
            None => Event::Start(issue.number),
        };
        let selected = issue
            .thread
            .as_ref()
            .is_some_and(|thread| self.snapshot.selected.as_ref() == Some(&thread.id));
        row_frame(id.clone(), selected, cx)
            .child(glyph(icon))
            .child(lines(
                Some(format!("#{}", issue.number)),
                issue.title.clone(),
                status,
                meta,
                cx,
            ))
            .children(row_actions(id, buttons, cx))
            .on_click(emit(click, cx))
            .into_any_element()
    }

    /// The Pull Requests section: its heading, why the last read failed,
    /// then the open pull requests.
    fn pulls(
        &self,
        section: &pulls::Section,
        text: &'static Text,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut body = v_flex().w_full().gap_1().child(heading(
            text.pull_requests,
            (!section.first_read).then_some(section.rows.len()),
            [],
            cx,
        ));
        if section.first_read {
            return body
                .child(skeleton(
                    "work-board-pulls-loading",
                    false,
                    text.loading_pull_requests,
                    cx,
                ))
                .into_any_element();
        }
        if let Some(problem) = section.problem {
            let words = match problem {
                Problem::SignedOut => text.pull_requests_signed_out,
                Problem::RateLimited => text.rate_limited,
                Problem::NotFound | Problem::Failed => text.pull_requests_read_failed,
            };
            body = body.child(note(true, words, cx));
        } else if section.rows.is_empty() {
            body = body.child(note(false, text.no_pull_requests, cx));
        }
        let rows: Vec<AnyElement> = section
            .rows
            .iter()
            .map(|row| self.pull_row(row, text, cx))
            .collect();
        body = body.child(v_flex().w_full().gap_0p5().children(rows));
        if section.truncated {
            body = body.child(note(false, text.pull_requests_truncated, cx));
        }
        body.into_any_element()
    }

    /// A pull request's row in the shape of an issue's: GitHub's open or
    /// draft glyph, its number and title with who opened it at the end,
    /// over its thread's run when the agent's own (working, needs input, a
    /// usage limit, a failed turn), Draft, its checks, its review and its
    /// labels. GitHub's draft, checks and review say where the pull request
    /// waits, so the thread's states that only repeat them are left out. A
    /// click opens the thread on it, whatever its state, or the pull
    /// request on GitHub.
    fn pull_row(&self, row: &PullRow, text: &'static Text, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let id = SharedString::from(format!("work-board-panel-pull-{}", row.number));
        let buttons = vec![
            row_button(
                &id,
                "github",
                Icon::empty().path("icons/external-link.svg"),
                text.open_on_github,
            )
            .on_click(emit(Event::OpenUrl(row.url.clone()), cx)),
        ];
        // GitHub's glyphs: an open pull request in green, a draft muted.
        let (path, color) = if row.draft {
            ("icons/git-pull-request-draft.svg", theme.muted_foreground)
        } else {
            ("icons/git-pull-request.svg", theme.success)
        };
        let icon = Icon::empty()
            .path(path)
            .size_4()
            .text_color(color)
            .into_any_element();
        let more = row.labels.len().saturating_sub(ROW_LABELS);
        let meta = h_flex()
            .min_w_0()
            .gap_1p5()
            .children(
                row.thread
                    .as_ref()
                    .and_then(|thread| thread.run)
                    .map(|run| {
                        div()
                            .flex_none()
                            .text_color(state_color(run, cx))
                            .child(text.run(run))
                    }),
            )
            .when(row.draft, |this| {
                this.child(div().flex_none().child(text.draft))
            })
            .children(row.checks.map(|checks| {
                let (icon, color, words) = checks_state(checks, text, cx);
                h_flex()
                    .flex_none()
                    .gap_1()
                    .child(Icon::empty().path(icon).size_3().text_color(color))
                    .child(words)
            }))
            .children(
                row.review
                    .and_then(|decision| review(decision, text, cx))
                    .map(|(words, color)| div().flex_none().text_color(color).child(words)),
            )
            .child(
                h_flex()
                    .min_w_0()
                    .gap_1()
                    .overflow_hidden()
                    .children(
                        row.labels
                            .iter()
                            .take(ROW_LABELS)
                            .map(|label| chip(label, cx)),
                    )
                    .when(more > 0, |this| {
                        this.child(div().flex_none().child(format!("+{more}")))
                    }),
            );
        let status = row
            .author
            .as_ref()
            .map(|login| avatars(std::slice::from_ref(login), cx));
        let click = match &row.thread {
            Some(thread) => Event::Open(thread.id.clone()),
            None => Event::OpenUrl(row.url.clone()),
        };
        let selected = row
            .thread
            .as_ref()
            .is_some_and(|thread| self.snapshot.selected.as_ref() == Some(&thread.id));
        row_frame(id.clone(), selected, cx)
            .child(glyph(icon))
            .child(lines(
                Some(format!("#{}", row.number)),
                row.title.clone(),
                status,
                meta,
                cx,
            ))
            .children(row_actions(id, buttons, cx))
            .on_click(emit(click, cx))
            .into_any_element()
    }
}

/// Rows in the shape of a section's while its first read runs, under a
/// group's heading for the issues (`grouped`).
fn skeleton(id: &'static str, grouped: bool, label: &'static str, cx: &App) -> Stateful<Div> {
    use look::SkeletonShape::{Line, Pill};

    v_flex()
        .id(id)
        .role(Role::ProgressIndicator)
        .aria_label(label)
        .w_full()
        .pt_2()
        .gap_0p5()
        .when(grouped, |this| {
            this.child(
                div()
                    .px_3()
                    .py_1()
                    .child(look::skeleton(Line, cx).w_24().h_2()),
            )
        })
        .children([68., 54., 75.].map(|width| {
            h_flex()
                .px_3()
                .py(px(10.))
                .gap_2()
                .child(look::skeleton(Pill, cx).size_4().flex_none())
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_1p5()
                        .child(look::skeleton(Line, cx).w(relative(width / 100.)).h_2p5())
                        .child(look::skeleton(Pill, cx).w_16().h_2()),
                )
        }))
}

impl Render for WorkBoardPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let text = t(cx);
        let header = self.header(text, cx);
        let theme = cx.theme().clone();
        let empty = !self
            .snapshot
            .issues
            .as_ref()
            .is_some_and(Section::worth_showing)
            && !self
                .snapshot
                .pulls
                .as_ref()
                .is_some_and(pulls::Section::worth_showing);
        let content = if empty {
            look::empty_state(
                Lucide::ListTodo,
                text.title,
                Some(text.nothing_yet.into()),
                cx,
            )
            .into_any_element()
        } else {
            let counts = self.counts(text, cx);
            let issue_counts = self.issue_counts(text, cx);
            let issues = self
                .snapshot
                .issues
                .clone()
                .map(|section| self.issues(&section, text, cx));
            let pulls = self
                .snapshot
                .pulls
                .clone()
                .map(|section| self.pulls(&section, text, cx));
            div()
                .id("work-board-panel-scroll")
                .size_full()
                .overflow_y_scroll()
                .track_scroll(&self.scroll)
                .child(
                    v_flex()
                        .w_full()
                        .px_2()
                        .pt_3()
                        .pb_4()
                        .gap_5()
                        .children(counts.map(|counts| div().px_1().child(counts)))
                        .children(issue_counts)
                        .children(issues)
                        .children(pulls),
                )
                .into_any_element()
        };
        v_flex()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(header)
            .child(div().flex_1().min_h_0().child(content))
    }
}

/// A listener that asks the app for `event`, and keeps the click from
/// the row around it.
fn emit<E: 'static>(
    event: Event,
    cx: &mut Context<WorkBoardPanel>,
) -> impl Fn(&E, &mut Window, &mut App) + use<E> {
    let panel = cx.weak_entity();
    move |_: &E, _: &mut Window, cx: &mut App| {
        cx.stop_propagation();
        let _ = panel.update(cx, |_, cx| cx.emit(event.clone()));
    }
}

/// A count in a bordered tile: a dot in `color` and what it counts, over
/// the number, muted while it is naught.
fn tile(label: &'static str, count: usize, color: Hsla, cx: &App) -> Div {
    let theme = cx.theme();
    v_flex()
        .flex_1()
        .min_w(px(TILE_MIN))
        .gap_1()
        .px_3()
        .py_2p5()
        .rounded(px(look::RADIUS_LG))
        .border_1()
        .border_color(theme.border)
        .child(
            h_flex()
                .min_w_0()
                .gap_1p5()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(div().flex_none().size_1p5().rounded_full().bg(color))
                .child(div().min_w_0().truncate().child(label)),
        )
        .child(
            div()
                .text_xl()
                .font_semibold()
                .text_color(if count > 0 {
                    theme.foreground
                } else {
                    theme.muted_foreground
                })
                .child(count.to_string()),
        )
}

/// A section's heading, as upstream's list headings: muted `text_xs` at
/// medium weight, its count after it, and `trailing` at its end.
fn heading(
    label: &'static str,
    count: Option<usize>,
    trailing: impl IntoIterator<Item = AnyElement>,
    cx: &App,
) -> Div {
    let theme = cx.theme();
    h_flex()
        .w_full()
        .min_h(px(24.))
        .px_3()
        .gap_1p5()
        .text_xs()
        .font_medium()
        .text_color(theme.muted_foreground)
        .child(label)
        .children(count.map(|count| div().font_normal().opacity(0.7).child(count.to_string())))
        .child(div().flex_1())
        .children(trailing)
}

/// Whose the open issues are: a bar split by the viewer's, others' and
/// nobody's, over a key with each count.
fn assignees(counts: &Assignees, text: &'static Text, cx: &App) -> Div {
    let theme = cx.theme();
    let parts = [
        (text.assigned_to_me, counts.mine, theme.info),
        (
            text.assigned_to_others,
            Some(counts.others),
            theme.muted_foreground.opacity(0.6),
        ),
        (
            text.unassigned,
            Some(counts.unassigned),
            theme.muted_foreground.opacity(0.25),
        ),
    ];
    let total: usize = parts.iter().filter_map(|(_, count, _)| *count).sum();
    let bar = h_flex()
        .w_full()
        .h(px(6.))
        .rounded_full()
        .overflow_hidden()
        .bg(theme.muted)
        .children(parts.iter().filter_map(|(_, count, color)| {
            let count = (*count)?;
            (count > 0 && total > 0).then(|| {
                div()
                    .h_full()
                    .w(relative(count as f32 / total as f32))
                    .bg(*color)
            })
        }));
    let key = h_flex()
        .w_full()
        .flex_wrap()
        .gap_x_3()
        .gap_y_1()
        .text_xs()
        .text_color(theme.muted_foreground)
        .children(parts.iter().filter_map(|(label, count, color)| {
            let count = (*count)?;
            Some(
                h_flex()
                    .flex_none()
                    .gap_1p5()
                    .child(div().size_1p5().rounded_full().bg(*color))
                    .child(*label)
                    .child(
                        div()
                            .font_medium()
                            .text_color(theme.foreground)
                            .child(count.to_string()),
                    ),
            )
        }));
    v_flex().w_full().gap_2().child(bar).child(key)
}

/// A milestone's title with its closed share, over a bar filled as far.
/// Closed issues take the ink upstream gives completed ones, the merged
/// pull request's.
fn milestone(progress: &Progress, text: &'static Text, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let share = progress.percent();
    v_flex()
        .w_full()
        .px_3()
        .gap_1()
        .child(
            h_flex()
                .w_full()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_sm()
                        .child(progress.title.clone()),
                )
                .child(
                    div()
                        .flex_none()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child((text.closed_of)(progress.closed, progress.total)),
                )
                .child(
                    div()
                        .flex_none()
                        .w(px(36.))
                        .text_right()
                        .text_xs()
                        .font_medium()
                        .child(format!("{share}%")),
                ),
        )
        .child(
            div()
                .w_full()
                .h(px(4.))
                .rounded_full()
                .overflow_hidden()
                .bg(theme.muted)
                .child(
                    div()
                        .h_full()
                        .w(relative(f32::from(share) / 100.))
                        .rounded_full()
                        .bg(theme.magenta),
                ),
        )
        .into_any_element()
}

/// A row's frame, drawn as the thread sidebar's row (`look::picked`). It is
/// the group its buttons show for.
fn row_frame(id: SharedString, selected: bool, cx: &App) -> Stateful<Div> {
    let row = h_flex()
        .id(id.clone())
        .group(id)
        .relative()
        .w_full()
        .items_center()
        .gap_2()
        // 12px and 10px in, the border's 1px included.
        .px(px(11.))
        .py(px(9.))
        .cursor_pointer();
    look::picked(row, selected, cx)
}

/// The slot of a row's glyph, 16px wide.
fn glyph(icon: AnyElement) -> Div {
    h_flex().flex_none().w_4().justify_center().child(icon)
}

/// A row's two lines, as upstream's `PullRequestRowLines`: `number` in mono
/// and the title, with `status` at the end, over `meta` in muted 11px.
fn lines(
    number: Option<String>,
    title: String,
    status: Option<AnyElement>,
    meta: Div,
    cx: &App,
) -> Div {
    let theme = cx.theme();
    v_flex()
        .flex_1()
        .min_w_0()
        .child(
            h_flex()
                .min_w_0()
                .gap_1p5()
                .children(number.map(|number| {
                    div()
                        .flex_none()
                        .font_family(theme.mono_font_family.clone())
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(number)
                }))
                .child(div().min_w_0().truncate().text_sm().child(title))
                .children(status.map(|status| {
                    h_flex()
                        .ml_auto()
                        .flex_none()
                        .gap_1p5()
                        .text_size(px(11.))
                        .child(status)
                })),
        )
        .child(
            meta.overflow_hidden()
                .text_size(px(11.))
                .text_color(theme.muted_foreground),
        )
}

/// A button over a row's end.
fn row_button(
    row: &SharedString,
    name: &str,
    icon: impl Into<Icon>,
    tooltip: &'static str,
) -> Button {
    look::row_icon_button(SharedString::from(format!("{row}-{name}")), icon, tooltip)
}

/// The buttons over a row's end, shown while the pointer rests on it.
fn row_actions(group: SharedString, buttons: Vec<Button>, cx: &App) -> Option<AnyElement> {
    if buttons.is_empty() {
        return None;
    }
    let theme = cx.theme();
    Some(
        h_flex()
            .absolute()
            .top_0()
            .bottom_0()
            .right(px(6.))
            .items_center()
            .child(
                h_flex()
                    .gap_0p5()
                    .p_0p5()
                    .rounded(px(look::RADIUS_MD))
                    .bg(theme.popover)
                    .border_1()
                    .border_color(theme.border)
                    .shadow_sm()
                    .children(buttons),
            )
            .opacity(0.)
            .group_hover(group, |this| this.opacity(1.))
            .into_any_element(),
    )
}

/// Up to three assignees as initials in small circles, overlapping as
/// upstream's avatars do. tern has their logins, not their pictures.
fn avatars(logins: &[String], cx: &App) -> AnyElement {
    let theme = cx.theme();
    h_flex()
        .flex_none()
        .children(
            logins
                .iter()
                .take(ROW_ASSIGNEES)
                .enumerate()
                .map(|(index, login)| {
                    let initial: String = login
                        .chars()
                        .next()
                        .map(|c| c.to_uppercase().collect())
                        .unwrap_or_default();
                    div()
                        .when(index > 0, |this| this.ml(px(-4.)))
                        .size(px(16.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_full()
                        .border_1()
                        .border_color(theme.background)
                        .bg(theme.secondary)
                        .text_size(px(9.))
                        .font_medium()
                        .text_color(theme.secondary_foreground)
                        .child(initial)
                }),
        )
        .into_any_element()
}

/// A milestone's title over its issues, as upstream's group headings.
fn group_heading(name: &str, count: usize, cx: &App) -> AnyElement {
    let theme = cx.theme();
    h_flex()
        .w_full()
        .px_3()
        .pb_0p5()
        .gap_1p5()
        .text_xs()
        .font_medium()
        .text_color(theme.muted_foreground)
        .child(
            Icon::empty()
                .path("icons/calendar-clock.svg")
                .size_3p5()
                .flex_none(),
        )
        .child(div().min_w_0().truncate().child(name.to_owned()))
        .child(
            div()
                .flex_none()
                .font_normal()
                .opacity(0.7)
                .child(count.to_string()),
        )
        .into_any_element()
}

/// A line of the section's own: why a read failed, in `warning` with an
/// alert icon, or a muted note.
fn note(alert: bool, words: &'static str, cx: &App) -> AnyElement {
    let theme = cx.theme();
    h_flex()
        .w_full()
        .px_3()
        .py_1()
        .gap_2()
        .items_start()
        .text_xs()
        .text_color(if alert {
            theme.warning
        } else {
            theme.muted_foreground
        })
        .when(alert, |this| {
            this.child(
                Icon::empty()
                    .path("icons/circle-alert.svg")
                    .size_3p5()
                    .flex_none()
                    .mt_px(),
            )
        })
        .child(div().flex_1().min_w_0().child(words))
        .into_any_element()
}
