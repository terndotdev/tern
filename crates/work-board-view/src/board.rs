//! The work board: a section at the top of the sidebar's list, under the
//! search, that folds to its heading. It lists where each thread of the
//! project on screen stands, then the open GitHub issues of its repository
//! by milestone, each with the thread working on it. With nothing in either
//! it does not show. It is as tall as its rows, and scrolls away with the
//! list. Resting the pointer on a row shows its buttons and opens its card
//! beside the sidebar, with the whole title the row cuts: a thread's card is
//! the sidebar's, with where it stands on the board added.

use std::rc::Rc;

use gpui_kit::component::button::Button;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_protocol::ids::ThreadId;
use tern_protocol::pull_request::{ChecksState, PullRequestState};
use tern_protocol::work_board::IssueLabel;
use tern_ui::hover_card::{HoverCard, hover_card_on, line};
use tern_ui::look::{self, Spinner};
use tern_work_board::issues::{Filter, IssueRow, Section};
use tern_work_board::read::Problem;
use tern_work_board::work::{PullRequestMark, WorkRow, WorkState};

use crate::text::{Text, t};

/// Where a row's content starts, as the sidebar's rows (`ROW_INSET`).
const INSET: f32 = 10.;
/// The slot of a row's icon, and the room after it, so the second line
/// starts under the title.
const ICON_SLOT: f32 = 14.;
const ICON_GAP: f32 = 8.;
/// The labels an issue's row shows; its card shows them all.
const ROW_LABELS: usize = 2;

/// Opens a thread.
pub type OnOpen = Rc<dyn Fn(&ThreadId, &mut Window, &mut App)>;
/// Opens or folds the board, or reads the issues again.
pub type OnToggle = Rc<dyn Fn(&mut Window, &mut App)>;
/// A thread's hover card as the sidebar shows it, or `None` for a thread it
/// does not know.
pub type ThreadCard<'a> = &'a dyn Fn(&ThreadId, &App) -> Option<HoverCard>;

/// Settles threads.
pub type OnSettle = Rc<dyn Fn(Vec<ThreadId>, &mut Window, &mut App)>;
/// Opens a page in the browser.
pub type OnUrl = Rc<dyn Fn(&str, &mut Window, &mut App)>;
/// Starts a new thread from the issue with this number.
pub type OnStart = Rc<dyn Fn(u64, &mut Window, &mut App)>;
/// Picks which issues the board lists.
pub type OnFilter = Rc<dyn Fn(Filter, &mut Window, &mut App)>;

/// What the board's rows and buttons do.
#[derive(Clone)]
pub struct Actions {
    pub open: OnOpen,
    pub toggle: OnToggle,
    pub settle: OnSettle,
    pub open_url: OnUrl,
    pub start: OnStart,
    pub refresh: OnToggle,
    pub filter: OnFilter,
}

/// What the board shows, read when the sidebar draws.
pub struct Board<'a> {
    pub rows: &'a [WorkRow],
    /// The Issues section, `None` when there is none.
    pub issues: Option<&'a Section>,
    /// Whether it shows its rows, or only its heading.
    pub open: bool,
    /// The thread on screen, whose row shows selected.
    pub selected: Option<&'a ThreadId>,
    pub actions: Actions,
    pub thread_card: ThreadCard<'a>,
}

/// Whether the board has anything to show.
pub fn shows(rows: &[WorkRow], issues: Option<&Section>) -> bool {
    !rows.is_empty() || issues.is_some_and(Section::worth_showing)
}

/// The board, or `None` with nothing to show.
pub fn board(board: Board<'_>, cx: &App) -> Option<AnyElement> {
    if !shows(board.rows, board.issues) {
        return None;
    }
    let theme = cx.theme();
    let text = t(cx);
    let toggle = board.actions.toggle.clone();
    let header = h_flex()
        .id("work-board-header")
        .w_full()
        .flex_none()
        .h(px(28.))
        .px(px(INSET))
        .gap_2()
        .rounded(px(look::RADIUS_MD))
        .cursor_pointer()
        .text_xs()
        .font_medium()
        .text_color(theme.sidebar_foreground.opacity(0.7))
        .hover(|this| this.bg(theme.sidebar_accent.opacity(0.5)))
        .child(
            Icon::empty()
                .path("icons/list-todo.svg")
                .size_3p5()
                .text_color(theme.muted_foreground),
        )
        .child(div().flex_1().min_w_0().truncate().child(text.title))
        .when(!board.open, |this| this.children(summary(board.rows, cx)))
        .child(
            Icon::new(if board.open {
                IconName::ChevronDown
            } else {
                IconName::ChevronRight
            })
            .size_3()
            .text_color(theme.muted_foreground),
        )
        .on_click(move |_, window, cx| toggle(window, cx));
    let body = board.open.then(|| {
        let mut body = v_flex().w_full().pb_1();
        if !board.rows.is_empty() {
            let done: Vec<ThreadId> = board
                .rows
                .iter()
                .filter(|row| row.state == WorkState::Done)
                .map(|row| row.id.clone())
                .collect();
            let settle_done = (!done.is_empty()).then(|| {
                let settle = board.actions.settle.clone();
                heading_button("work-board-settle-done", text.settle_done, cx)
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        settle(done.clone(), window, cx);
                    })
                    .into_any_element()
            });
            body = body
                .child(heading(
                    text.threads,
                    Some(board.rows.len()),
                    settle_done,
                    cx,
                ))
                .children(board.rows.iter().map(|row| {
                    thread_row(
                        row,
                        board.selected == Some(&row.id),
                        &board.actions,
                        board.thread_card,
                        text,
                        cx,
                    )
                }));
        }
        if let Some(section) = board.issues {
            body = body.children(issues(section, &board.actions, board.selected, text, cx));
        }
        body
    });
    Some(
        v_flex()
            .w_full()
            .pb_1()
            .mb_1()
            .border_b_1()
            .border_color(theme.sidebar_border)
            .child(header)
            .children(body)
            .into_any_element(),
    )
}

/// The folded heading's tally: how many threads need the user, and how many
/// are at work.
fn summary(rows: &[WorkRow], cx: &App) -> Vec<AnyElement> {
    let theme = cx.theme();
    let count = |states: &[WorkState]| {
        rows.iter()
            .filter(|row| states.contains(&row.state))
            .count()
    };
    let attention = count(&[
        WorkState::NeedsInput,
        WorkState::Failed,
        WorkState::UsageLimit,
        WorkState::WaitingForReview,
    ]);
    let working = count(&[
        WorkState::Working,
        WorkState::WaitingOnCi,
        WorkState::WaitingToMerge,
    ]);
    let tally = |n: usize, color: Hsla| {
        (n > 0).then(|| {
            h_flex()
                .flex_none()
                .gap_1()
                .text_color(color)
                .child(div().size_1p5().rounded_full().bg(color))
                .child(n.to_string())
                .into_any_element()
        })
    };
    [tally(attention, theme.warning), tally(working, theme.info)]
        .into_iter()
        .flatten()
        .collect()
}

/// A heading inside the board, as the sidebar's shelf headings, with
/// `trailing` at its end.
fn heading(
    label: &str,
    count: Option<usize>,
    trailing: impl IntoIterator<Item = AnyElement>,
    cx: &App,
) -> Div {
    let theme = cx.theme();
    h_flex()
        .w_full()
        .h(px(22.))
        .mt_1()
        .px(px(INSET))
        .gap_2()
        .text_size(px(11.))
        .font_medium()
        .text_color(theme.muted_foreground)
        .child(label.to_owned())
        .children(count.map(|count| div().opacity(0.7).child(count.to_string())))
        .child(div().flex_1())
        .children(trailing)
}

/// A word that acts, at a heading's end.
fn heading_button(id: &'static str, label: &'static str, cx: &App) -> Stateful<Div> {
    let theme = cx.theme();
    div()
        .id(id)
        .flex_none()
        .px_1()
        .rounded(px(4.))
        .cursor_pointer()
        .text_color(theme.muted_foreground)
        .hover(|this| {
            this.bg(theme.sidebar_accent)
                .text_color(theme.sidebar_foreground)
        })
        .child(label)
}

/// A button at a row's end, shown while the pointer rests on the row.
fn row_action(
    id: impl Into<ElementId>,
    icon: impl Into<Icon>,
    tooltip: &'static str,
    action: impl Fn(&mut Window, &mut App) + 'static,
) -> Button {
    look::row_icon_button(id, icon, tooltip).on_click(move |_, window, cx| {
        cx.stop_propagation();
        action(window, cx);
    })
}

/// The buttons over a row's end, which show while the pointer rests on the
/// row `group`.
fn row_actions(group: SharedString, buttons: Vec<Button>, cx: &App) -> Option<AnyElement> {
    if buttons.is_empty() {
        return None;
    }
    let theme = cx.theme();
    Some(
        h_flex()
            .absolute()
            .top(px(3.))
            .right(px(4.))
            .gap_0p5()
            .p_0p5()
            .rounded(px(look::RADIUS_MD))
            .bg(theme.sidebar)
            .border_1()
            .border_color(theme.sidebar_border)
            .opacity(0.)
            .group_hover(group, |this| this.opacity(1.))
            .children(buttons)
            .into_any_element(),
    )
}

/// The icon a state shows, in its color, 12px as the sidebar's rows draw it.
pub(crate) fn state_icon(state: WorkState, cx: &App) -> AnyElement {
    state_glyph(state, px(12.), cx)
}

/// The icon a state shows, in its color, `size` square.
pub(crate) fn state_glyph(state: WorkState, size: Pixels, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let icon = |path: &'static str, color: Hsla| {
        Icon::empty()
            .path(path)
            .size(size)
            .text_color(color)
            .into_any_element()
    };
    match state {
        WorkState::NeedsInput => icon("icons/message-circle-question-mark.svg", theme.warning),
        WorkState::Failed => icon("icons/circle-alert.svg", theme.danger),
        WorkState::UsageLimit => icon("icons/gauge.svg", theme.warning),
        WorkState::WaitingForReview => icon("icons/eye.svg", theme.info),
        WorkState::Working => Spinner::new()
            .with_size(size)
            .color(theme.info)
            .into_any_element(),
        WorkState::WaitingOnCi => icon("icons/circle-dashed.svg", theme.muted_foreground),
        WorkState::WaitingToMerge => icon("icons/git-merge.svg", theme.info),
        WorkState::Done => Icon::new(IconName::Check)
            .size(size)
            .text_color(theme.success)
            .into_any_element(),
    }
}

pub(crate) fn state_color(state: WorkState, cx: &App) -> Hsla {
    let theme = cx.theme();
    match state {
        WorkState::NeedsInput | WorkState::UsageLimit => theme.warning,
        WorkState::Failed => theme.danger,
        WorkState::WaitingForReview | WorkState::Working | WorkState::WaitingToMerge => theme.info,
        WorkState::WaitingOnCi => theme.muted_foreground,
        WorkState::Done => theme.success,
    }
}

/// A thread's row: its state's icon and title, then under the title its
/// state and its pull request with the checks' state. A click opens it, and
/// resting on it opens its card and shows its buttons.
fn thread_row(
    row: &WorkRow,
    selected: bool,
    actions: &Actions,
    thread_card: ThreadCard<'_>,
    text: &'static Text,
    cx: &App,
) -> AnyElement {
    let id = row.id.clone();
    let row_id = SharedString::from(format!("work-board-thread-{}", row.id));
    let mut buttons = Vec::new();
    if let Some(mark) = &row.pull_request {
        let (open_url, url) = (actions.open_url.clone(), mark.url.clone());
        buttons.push(row_action(
            SharedString::from(format!("{row_id}-pr")),
            Icon::empty().path("icons/git-pull-request.svg"),
            text.open_pull_request,
            move |window, cx| open_url(&url, window, cx),
        ));
    }
    if row.state == WorkState::Done {
        let (settle, thread) = (actions.settle.clone(), row.id.clone());
        buttons.push(row_action(
            SharedString::from(format!("{row_id}-settle")),
            IconName::Check,
            text.settle,
            move |window, cx| settle(vec![thread.clone()], window, cx),
        ));
    }
    let open = actions.open.clone();
    let element = row_frame(row_id.clone(), selected, cx)
        .child(
            first_line(state_icon(row.state, cx)).child(title(row.title.clone(), cx).font_medium()),
        )
        .child(
            second_line()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(state_color(row.state, cx))
                        .child(text.state(row.state)),
                )
                .children(
                    row.pull_request
                        .as_ref()
                        .map(|mark| pull_request(mark, text, cx)),
                ),
        )
        .children(row_actions(row_id.clone(), buttons, cx))
        .on_click(move |_, window, cx| open(&id, window, cx));
    hover_card_on(
        element,
        row_id,
        None,
        |cx| {
            let card = thread_card(&row.id, cx)
                .unwrap_or_else(|| HoverCard::new(row.title.clone()))
                .section(standing(row, text, cx));
            Some(card.into_any_element())
        },
        cx,
    )
    .into_any_element()
}

/// A row's frame, as the sidebar's thread rows: selected, or lit under the
/// pointer. It is the group its buttons show for.
fn row_frame(id: SharedString, selected: bool, cx: &App) -> Stateful<Div> {
    let theme = cx.theme();
    v_flex()
        .id(id.clone())
        .group(id)
        .relative()
        .w_full()
        .py(px(4.))
        .px(px(INSET - 1.))
        .gap_0p5()
        .rounded(px(look::RADIUS_MD))
        .border_1()
        .border_color(transparent_black())
        .cursor_pointer()
        .when(selected, |this| {
            this.bg(theme.sidebar_accent)
                .text_color(theme.sidebar_accent_foreground)
                .when(!theme.is_dark(), |this| {
                    this.border_color(theme.sidebar_border.opacity(0.7))
                })
        })
        .when(!selected, |this| {
            this.hover(|this| this.bg(theme.sidebar_accent.opacity(0.5)))
        })
}

/// A row's first line, with `icon` in the icon slot.
fn first_line(icon: AnyElement) -> Div {
    h_flex().w_full().h(px(20.)).gap(px(ICON_GAP)).child(
        h_flex()
            .flex_none()
            .w(px(ICON_SLOT))
            .justify_center()
            .child(icon),
    )
}

/// A row's title, cut to one line.
fn title(title: String, _cx: &App) -> Div {
    div().flex_1().min_w_0().truncate().text_sm().child(title)
}

/// A row's second line, under its title.
fn second_line() -> Div {
    h_flex()
        .w_full()
        .h(px(16.))
        .pl(px(ICON_SLOT + ICON_GAP))
        .gap_2()
        .text_xs()
}

/// The Issues section: its heading with the filter and Refresh, then why
/// the last read failed, then the issues by milestone.
fn issues(
    section: &Section,
    actions: &Actions,
    selected: Option<&ThreadId>,
    text: &'static Text,
    cx: &App,
) -> Vec<AnyElement> {
    let theme = cx.theme();
    let mut trailing = Vec::new();
    for (filter, label, id) in [
        (Filter::All, text.all, "work-board-filter-all"),
        (Filter::Mine, text.mine, "work-board-filter-mine"),
    ] {
        let pick = actions.filter.clone();
        let on = section.filter == filter;
        trailing.push(
            heading_button(id, label, cx)
                .when(on, |this| {
                    this.bg(theme.sidebar_accent)
                        .text_color(theme.sidebar_foreground)
                })
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    pick(filter, window, cx);
                })
                .into_any_element(),
        );
    }
    trailing.push(if section.loading {
        h_flex()
            .flex_none()
            .size(px(20.))
            .justify_center()
            .child(Spinner::new().xsmall().color(theme.muted_foreground))
            .into_any_element()
    } else {
        let refresh = actions.refresh.clone();
        look::row_icon_button("work-board-refresh", IconName::RotateCw, text.refresh)
            .on_click(move |_, window, cx| refresh(window, cx))
            .into_any_element()
    });
    let mut elements =
        vec![heading(text.issues, Some(section.shown()), trailing, cx).into_any_element()];
    if let Some(problem) = section.problem {
        let words = match problem {
            Problem::SignedOut => text.signed_out,
            Problem::NotFound => text.not_found,
            Problem::RateLimited => text.rate_limited,
            Problem::Failed => text.read_failed,
        };
        elements.push(note(Some(theme.warning), words, cx));
    } else if section.groups.is_empty() {
        let words = match section.filter {
            Filter::All => text.no_issues,
            Filter::Mine => text.no_issues_mine,
        };
        elements.push(note(None, words, cx));
    }
    for group in &section.groups {
        elements.push(group_heading(
            group.milestone.as_deref().unwrap_or(text.no_milestone),
            group.issues.len(),
            cx,
        ));
        for issue in &group.issues {
            let on_screen = issue
                .thread
                .as_ref()
                .is_some_and(|thread| Some(&thread.id) == selected);
            elements.push(issue_row(
                issue,
                group.milestone.as_deref(),
                on_screen,
                actions,
                text,
                cx,
            ));
        }
    }
    if section.truncated {
        elements.push(note(None, text.truncated, cx));
    }
    elements
}

/// A line of the section's own, lined up with the titles: with an alert
/// icon in `alert`'s color, or muted.
fn note(alert: Option<Hsla>, words: &'static str, cx: &App) -> AnyElement {
    let theme = cx.theme();
    h_flex()
        .w_full()
        .px(px(INSET))
        .py_1()
        .gap(px(ICON_GAP))
        .items_start()
        .text_xs()
        .text_color(theme.muted_foreground)
        .child(
            h_flex()
                .flex_none()
                .w(px(ICON_SLOT))
                .h(px(16.))
                .justify_center()
                .children(alert.map(|color| {
                    Icon::empty()
                        .path("icons/circle-alert.svg")
                        .size_3()
                        .text_color(color)
                })),
        )
        .child(div().flex_1().min_w_0().child(words))
        .into_any_element()
}

/// A milestone's title over its issues, lined up with their titles.
fn group_heading(name: &str, count: usize, cx: &App) -> AnyElement {
    let theme = cx.theme();
    h_flex()
        .w_full()
        .pt_1()
        .pl(px(INSET + ICON_SLOT + ICON_GAP))
        .pr(px(INSET))
        .gap_2()
        .text_size(px(11.))
        .text_color(theme.muted_foreground.opacity(0.8))
        .child(div().min_w_0().truncate().child(name.to_owned()))
        .child(div().flex_none().opacity(0.7).child(count.to_string()))
        .into_any_element()
}

/// An issue's row, in the shape of upstream's issue row (`IssueRow.tsx`):
/// a state glyph, then its number and title, over a line of meta: the
/// state of the thread working on it, its labels, and the pull request on
/// it. Upstream's avatars, comment count and update time are left out: the
/// sidebar has no room for them, and the card shows the assignees. A click
/// opens the thread, or starts one from the issue.
fn issue_row(
    issue: &IssueRow,
    milestone: Option<&str>,
    selected: bool,
    actions: &Actions,
    text: &'static Text,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let row_id = SharedString::from(format!("work-board-issue-{}", issue.number));
    let mut buttons = Vec::new();
    if issue.thread.is_none() {
        let (start, number) = (actions.start.clone(), issue.number);
        buttons.push(row_action(
            SharedString::from(format!("{row_id}-start")),
            Icon::empty().path("icons/message-square-plus.svg"),
            text.start_thread,
            move |window, cx| start(number, window, cx),
        ));
    }
    let (open_url, url) = (actions.open_url.clone(), issue.url.clone());
    buttons.push(row_action(
        SharedString::from(format!("{row_id}-github")),
        Icon::empty().path("icons/external-link.svg"),
        text.open_on_github,
        move |window, cx| open_url(&url, window, cx),
    ));
    // Upstream's open issue: a dot in a circle, in the open pull request's
    // green. An issue a thread works on shows the thread's state instead.
    let icon = match &issue.thread {
        Some(thread) => state_icon(thread.state, cx),
        None => Icon::empty()
            .path("icons/circle-dot.svg")
            .size_3p5()
            .text_color(theme.success)
            .into_any_element(),
    };
    let more = issue.labels.len().saturating_sub(ROW_LABELS);
    let labels = h_flex()
        .flex_1()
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
        });
    let click = {
        let (open, start) = (actions.open.clone(), actions.start.clone());
        let (thread, number) = (
            issue.thread.as_ref().map(|thread| thread.id.clone()),
            issue.number,
        );
        move |_: &ClickEvent, window: &mut Window, cx: &mut App| match &thread {
            Some(thread) => open(thread, window, cx),
            None => start(number, window, cx),
        }
    };
    let element = row_frame(row_id.clone(), selected, cx)
        .child(
            first_line(icon)
                .gap(px(6.))
                .child(
                    div()
                        .flex_none()
                        .ml(px(ICON_GAP - 6.))
                        .font_family(theme.mono_font_family.clone())
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format!("#{}", issue.number)),
                )
                .child(title(issue.title.clone(), cx)),
        )
        .child(
            second_line()
                .gap_1p5()
                .text_size(px(11.))
                .text_color(theme.muted_foreground)
                .children(issue.thread.as_ref().map(|thread| {
                    div()
                        .flex_none()
                        .text_color(state_color(thread.state, cx))
                        .child(text.state(thread.state))
                }))
                .child(labels)
                .children(issue.pull_request.as_ref().map(|mark| {
                    // GitHub's own link says nothing of the checks; the
                    // thread's does.
                    if issue.thread.is_some() {
                        pull_request(mark, text, cx)
                    } else {
                        pull_request_number(mark, cx)
                    }
                })),
        )
        .children(row_actions(row_id.clone(), buttons, cx))
        .on_click(click);
    hover_card_on(
        element,
        row_id,
        None,
        |cx| Some(issue_card(issue, milestone, text, cx).into_any_element()),
        cx,
    )
    .into_any_element()
}

/// A label as upstream's label badge draws it: its GitHub color faint
/// behind the name, and mixed into the text, 8% and 30% in light, 12% and
/// 45% in dark. A label without a color reads as a plain badge.
pub(crate) fn chip(label: &IssueLabel, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let color = label
        .color
        .as_deref()
        .map(str::trim)
        .filter(|hex| hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
        .and_then(|hex| Rgba::try_from(format!("#{hex}").as_str()).ok())
        .map(Hsla::from);
    let (back, ink) = match color {
        Some(color) => {
            let (back, mix) = if theme.is_dark() {
                (0.12, 0.45)
            } else {
                (0.08, 0.3)
            };
            (
                color.opacity(back),
                theme.foreground.blend(color.opacity(mix)),
            )
        }
        None => (theme.secondary, theme.secondary_foreground),
    };
    div()
        .flex_none()
        .max_w(px(120.))
        .h(px(16.))
        .px(px(3.))
        .rounded(px(4.))
        .bg(back)
        .text_size(px(10.))
        .line_height(px(16.))
        .text_color(ink)
        .truncate()
        .child(label.name.clone())
        .into_any_element()
}

/// An issue's card: its whole title, its labels, assignees and milestone,
/// and under a divider the thread working on it and its pull request.
fn issue_card(
    issue: &IssueRow,
    milestone: Option<&str>,
    text: &'static Text,
    cx: &App,
) -> HoverCard {
    let theme = cx.theme();
    let icon = |path: &'static str| Icon::empty().path(path).text_color(theme.muted_foreground);
    let mut card = HoverCard::new(format!("#{} {}", issue.number, issue.title));
    if !issue.labels.is_empty() {
        let names: Vec<&str> = issue
            .labels
            .iter()
            .map(|label| label.name.as_str())
            .collect();
        card = card.line(line(icon("icons/tag.svg"), names.join(", "), cx));
    }
    if !issue.assignees.is_empty() {
        card = card.line(line(
            icon("icons/users-round.svg"),
            format!("{}: {}", text.assignees, issue.assignees.join(", ")),
            cx,
        ));
    }
    if let Some(milestone) = milestone {
        card = card.line(line(
            icon("icons/calendar-clock.svg"),
            milestone.to_owned(),
            cx,
        ));
    }
    if let Some(thread) = &issue.thread {
        let row = WorkRow {
            id: thread.id.clone(),
            title: thread.title.clone(),
            state: thread.state,
            pull_request: issue.pull_request.clone(),
        };
        card = card.section(
            v_flex()
                .min_w_0()
                .gap(px(6.))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_color(theme.foreground.opacity(0.75))
                        .child(thread.title.clone()),
                )
                .child(standing(&row, text, cx)),
        );
    } else if let Some(mark) = &issue.pull_request {
        card = card.line(line(
            icon("icons/git-pull-request.svg"),
            format!("#{}", mark.number),
            cx,
        ));
    }
    card
}

/// Where a thread stands on the board, under its card: its state, and its
/// pull request with the checks' state.
fn standing(row: &WorkRow, text: &'static Text, cx: &App) -> Div {
    v_flex()
        .min_w_0()
        .gap(px(6.))
        .child(
            h_flex()
                .min_w_0()
                .gap_2()
                .text_color(state_color(row.state, cx))
                .child(
                    h_flex()
                        .flex_none()
                        .size_3()
                        .justify_center()
                        .child(state_icon(row.state, cx)),
                )
                .child(div().min_w_0().truncate().child(text.state(row.state))),
        )
        .children(
            row.pull_request
                .as_ref()
                .map(|mark| pull_request_line(mark, text, cx)),
        )
}

/// A pull request's number, then its checks' icon and words, for a card.
fn pull_request_line(mark: &PullRequestMark, text: &'static Text, cx: &App) -> Div {
    let theme = cx.theme();
    let (icon, color, words) = checks(mark, text, cx);
    h_flex()
        .min_w_0()
        .gap_2()
        .child(
            Icon::empty()
                .path("icons/git-pull-request.svg")
                .size_3()
                .flex_none()
                .text_color(theme.muted_foreground),
        )
        .child(
            div()
                .flex_none()
                .font_family(theme.mono_font_family.clone())
                .child(format!("#{}", mark.number)),
        )
        .child(
            Icon::empty()
                .path(icon)
                .size_3()
                .flex_none()
                .text_color(color),
        )
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_color(theme.foreground.opacity(0.75))
                .child(words),
        )
}

/// A pull request's number and its checks' state.
pub(crate) fn pull_request(mark: &PullRequestMark, text: &'static Text, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let (icon, color, _) = checks(mark, text, cx);
    h_flex()
        .flex_none()
        .gap_1()
        .text_color(theme.muted_foreground)
        .child(Icon::empty().path("icons/git-pull-request.svg").size_3())
        .child(format!("#{}", mark.number))
        .child(Icon::empty().path(icon).size_3().text_color(color))
        .into_any_element()
}

/// A pull request's number alone.
pub(crate) fn pull_request_number(mark: &PullRequestMark, cx: &App) -> AnyElement {
    h_flex()
        .flex_none()
        .gap_1()
        .text_color(cx.theme().muted_foreground)
        .child(Icon::empty().path("icons/git-pull-request.svg").size_3())
        .child(format!("#{}", mark.number))
        .into_any_element()
}

/// The icon, color and words of a pull request's checks, or of its state
/// once it is merged or closed.
pub(crate) fn checks(
    mark: &PullRequestMark,
    text: &'static Text,
    cx: &App,
) -> (&'static str, Hsla, &'static str) {
    let theme = cx.theme();
    match mark.state {
        PullRequestState::Merged => ("icons/git-merge.svg", theme.muted_foreground, text.merged),
        PullRequestState::Closed => (
            "icons/git-pull-request-closed.svg",
            theme.muted_foreground,
            text.closed,
        ),
        PullRequestState::Open | PullRequestState::Unknown => match mark.checks {
            Some(ChecksState::Pending) | None => (
                "icons/circle-dashed.svg",
                theme.warning,
                text.checks_pending,
            ),
            Some(ChecksState::Passing) => ("icons/check.svg", theme.success, text.checks_passing),
            Some(ChecksState::Failing) => ("icons/x.svg", theme.danger, text.checks_failing),
            Some(ChecksState::Unknown) => (
                "icons/circle-dashed.svg",
                theme.muted_foreground,
                text.no_checks,
            ),
        },
    }
}
