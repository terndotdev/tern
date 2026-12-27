//! A thread's card in the sidebar: the lines its row layout gives, with the
//! project's badge, the branch, the pull requests, the agent, and the time
//! or the thread's status. The app adds what a click and a right-click do.

use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jiff::Timestamp;
use tern_core::timestamps::{Ago, Elapsed};
use tern_l10n::Locale;
use tern_protocol::shell::{ProjectShell, ThreadShell};
use tern_sidebar::SidebarSettings;
use tern_sidebar::badge;
use tern_sidebar::row_layout::Item;
use tern_sidebar::status::{self, Status};
use tern_ui::look::{self, Lucide, Spinner};
use tern_ui::text;

/// The badge colors upstream picks from, in its order, as Tailwind's 600
/// shade for light and 400 for dark.
const BADGE_COLORS: [(u32, u32); badge::COLORS] = [
    (0x4b5563, 0x9ca3af),
    (0xdc2626, 0xf87171),
    (0xea580c, 0xfb923c),
    (0xd97706, 0xfbbf24),
    (0xca8a04, 0xfacc15),
    (0x65a30d, 0xa3e635),
    (0x16a34a, 0x4ade80),
    (0x059669, 0x34d399),
    (0x0d9488, 0x2dd4bf),
    (0x0891b2, 0x22d3ee),
    (0x0284c7, 0x38bdf8),
    (0x2563eb, 0x60a5fa),
    (0x4f46e5, 0x818cf8),
    (0x7c3aed, 0xa78bfa),
    (0x9333ea, 0xc084fc),
    (0xc026d3, 0xe879f9),
    (0xdb2777, 0xf472b6),
    (0xe11d48, 0xfb7185),
];

/// A line of a card, the room between lines, and the space around them, as
/// upstream's thread rows: 8px above and below, lines 2px apart.
const LINE_HEIGHT: f32 = 20.;
const LINE_GAP: f32 = 2.;
const CARD_PADDING: f32 = 8.;

/// The dot of a thread with an unseen notification, which fits in the margin a
/// row's content leaves ([`ROW_INSET`]).
const UNSEEN_DOT: f32 = 6.;

/// What marks a project beside its name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Badge<'a> {
    /// The monogram of the project of this name, on its color.
    Project(&'a str),
    /// The icon of the No project (`tern_sidebar::no_project`), which has no
    /// name to take a monogram from.
    NoProject,
}

impl<'a> Badge<'a> {
    pub fn of(project: &'a ProjectShell, no_project: bool) -> Self {
        if no_project {
            Self::NoProject
        } else {
            Self::Project(&project.title)
        }
    }
}

/// A project's badge.
pub fn project_badge(badge: Badge<'_>, cx: &App) -> Div {
    project_badge_sized(badge, 16., cx)
}

/// A project's badge `size` pixels square.
pub fn project_badge_sized(badge: Badge<'_>, size: f32, cx: &App) -> Div {
    let name = match badge {
        Badge::Project(name) => name,
        Badge::NoProject => {
            return div().flex_none().size(px(size)).child(
                // Fills the badge, which the title bar draws smaller.
                Icon::new(Lucide::MessageSquareDashed)
                    .size_full()
                    .text_color(cx.theme().muted_foreground),
            );
        }
    };
    let (light, dark) = BADGE_COLORS[badge::color(name)];
    let color: Hsla = rgb(if cx.theme().mode.is_dark() {
        dark
    } else {
        light
    })
    .into();
    div()
        .flex_none()
        .size(px(size))
        .rounded(px(size / 4.))
        .bg(color.opacity(0.14))
        .text_color(color)
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(size * 8.25 / 16.))
        .font_weight(FontWeight::BOLD)
        .font_family(cx.theme().mono_font_family.clone())
        .child(badge::monogram(name))
}

/// The pull requests a row counts: those the user did not dismiss.
fn shown_pull_requests(thread: &ThreadShell) -> usize {
    thread
        .pull_requests
        .iter()
        .filter(|link| link.source != "stack-dismissed")
        .count()
}

/// Whether `thread` has something to show for `item`.
fn shows(thread: &ThreadShell, has_branch: bool, item: Item) -> bool {
    match item {
        Item::Branch => has_branch,
        Item::PullRequest => shown_pull_requests(thread) > 0,
        Item::Spacer => false,
        _ => true,
    }
}

/// How many lines `thread`'s card shows.
pub fn card_lines(
    settings: &SidebarSettings,
    thread: &ThreadShell,
    has_branch: bool,
    grouped: bool,
) -> usize {
    settings
        .row_layout
        .row_lines(grouped, |item| shows(thread, has_branch, item))
        .count()
}

/// Where a row's content starts, upstream's `--sidebar-row-content-inset`.
pub const ROW_INSET: f32 = 10.;
/// The room between a group header's icon and the project's name,
/// upstream's `gap-2.5`.
pub const GROUP_GAP: f32 = 10.;
/// Where the content of a row in a group starts: under the project's name,
/// past the header's inset, its 16px icon and the gap (`ps-9`).
const GROUPED_INSET: f32 = ROW_INSET + 16. + GROUP_GAP;

pub fn card_height(lines: usize) -> Pixels {
    let gaps = lines.saturating_sub(1) as f32;
    px(CARD_PADDING * 2. + LINE_HEIGHT * lines as f32 + LINE_GAP * gaps)
}

/// What a thread's card shows, read when its row is drawn.
pub struct Card<'a> {
    pub id: SharedString,
    pub thread: &'a ThreadShell,
    pub branch: Option<SharedString>,
    /// The thread's project, whose badge and name it shows.
    pub project: Option<&'a ProjectShell>,
    /// Whether that is the No project.
    pub no_project: bool,
    /// The name of the machine the thread runs on.
    pub machine: String,
    /// The mark of the agent that runs the thread.
    pub agent: &'a dyn Fn(&App) -> AnyElement,
    pub settings: &'a SidebarSettings,
    /// Whether the card sits in a project group, under the group's name.
    pub grouped: bool,
    /// Whether the card is on the working shelf.
    pub working: bool,
    /// How many lines the card shows, which sets its height.
    pub lines: usize,
    pub selected: bool,
    /// Whether the thread has a notification the user has not seen.
    pub unseen: bool,
}

/// A thread's card: the lines its row layout gives, as a shelf card when
/// `working`.
pub fn card(card: Card<'_>, cx: &App) -> Stateful<Div> {
    card_with_pressure(card, None, cx)
}

/// A thread card with a pressure mark at the end of its first line.
pub fn card_with_pressure(
    card: Card<'_>,
    pressure: Option<SharedString>,
    cx: &App,
) -> Stateful<Div> {
    let Card {
        id,
        thread,
        branch,
        project,
        no_project,
        machine,
        agent,
        settings,
        grouped,
        working,
        lines,
        selected,
        unseen,
    } = card;
    let theme = cx.theme();
    let locale = text::locale(cx);
    let now = Timestamp::now();
    let has_branch = branch.is_some();
    let row_lines = settings
        .row_layout
        .row_lines(grouped, |item| shows(thread, has_branch, item));
    let pinned = thread.pinned_at.is_some();
    let item = |item: Item, cx: &App| -> Option<AnyElement> {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        Some(match item {
            Item::Title => div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_sm()
                .when(working, |this| this.font_semibold())
                .when(!working, |this| this.font_medium())
                .child(thread.title.clone())
                .into_any_element(),
            Item::ProjectIcon => h_flex()
                .flex_none()
                .gap_1()
                .child(project_badge(
                    project.map_or(Badge::Project(""), |project| Badge::of(project, no_project)),
                    cx,
                ))
                .when(pinned, |this| {
                    this.child(
                        Icon::empty()
                            .path("icons/pin.svg")
                            .size_3()
                            .text_color(muted),
                    )
                })
                .into_any_element(),
            Item::ProjectName => div()
                .min_w_0()
                .truncate()
                .text_xs()
                .text_color(muted)
                .child(project.map_or_else(String::new, |project| project.title.clone()))
                .into_any_element(),
            Item::Environment => h_flex()
                .min_w_0()
                .gap_1()
                .text_xs()
                .text_color(muted)
                .child(Icon::empty().path("icons/laptop.svg").size_3().flex_none())
                .child(div().min_w_0().truncate().child(machine.clone()))
                .into_any_element(),
            Item::Branch => h_flex()
                .min_w_0()
                .gap_1()
                .text_xs()
                .text_color(muted)
                .child(
                    Icon::empty()
                        .path("icons/git-branch.svg")
                        .size_3()
                        .flex_none(),
                )
                .child(div().min_w_0().truncate().child(branch.clone()?))
                .into_any_element(),
            Item::PullRequest => {
                let count = shown_pull_requests(thread);
                let label = match count {
                    0 => return None,
                    1 => thread
                        .pull_requests
                        .iter()
                        .find(|link| link.source != "stack-dismissed")
                        .map_or_else(String::new, |link| format!("#{}", link.number)),
                    _ => format!("+{count}"),
                };
                h_flex()
                    .flex_none()
                    .gap_0p5()
                    .text_xs()
                    .text_color(muted)
                    .child(Icon::empty().path("icons/git-pull-request.svg").size_3())
                    .child(label)
                    .into_any_element()
            }
            Item::Agents => div().flex_none().child(agent(cx)).into_any_element(),
            Item::Time => time_chip(thread, now, locale, cx),
            Item::Spacer => div().flex_1().into_any_element(),
        })
    };
    let title_line = row_lines
        .shown()
        .position(|items| items.contains(&Item::Title))
        .unwrap_or_default();
    let line_elements: Vec<AnyElement> = row_lines
        .shown()
        .enumerate()
        .map(|(index, items)| {
            // A pin shows after the project's badge, or else first on
            // the title's line.
            let pin_first = pinned
                && !items.contains(&Item::ProjectIcon)
                && items.contains(&Item::Title)
                && !row_lines
                    .shown()
                    .any(|line| line.contains(&Item::ProjectIcon));
            h_flex()
                .h(px(LINE_HEIGHT))
                .w_full()
                .min_w_0()
                .gap_1p5()
                .items_center()
                .when(unseen && index == title_line, |this| {
                    this.relative().child(unseen_dot(&id, locale, cx))
                })
                .when(pin_first, |this| {
                    this.child(
                        Icon::empty()
                            .path("icons/pin.svg")
                            .size_3()
                            .text_color(theme.muted_foreground),
                    )
                })
                .children(items.iter().filter_map(|&it| item(it, cx)))
                .children(if index == 0 {
                    pressure
                        .clone()
                        .map(|tip| crate::pressure::thread_mark(tip, cx))
                } else {
                    None
                })
                .into_any_element()
        })
        .collect();
    v_flex()
        .id(id)
        .w_full()
        .h(card_height(lines))
        .justify_center()
        .gap(px(LINE_GAP))
        // Upstream's row, which `look::picked` draws: its content 10px
        // in, 6px corners, and the selected row ringed in light.
        // In a group, the lines start under the project's name, as
        // upstream's `ps-9`; the ring's 1px border is part of the inset.
        .pl(px(if grouped { GROUPED_INSET } else { ROW_INSET } - 1.))
        .pr(px(ROW_INSET - 1.))
        .cursor_pointer()
        .map(|this| look::picked(this, selected, cx))
        .children(line_elements)
}

/// A shelf's or a search's heading: its name and, for a shelf, its count
/// at the far end, as upstream's section header.
pub fn heading_row(
    id: SharedString,
    label: SharedString,
    count: Option<usize>,
    cx: &App,
) -> Stateful<Div> {
    let theme = cx.theme();
    h_flex()
        .id(id)
        .w_full()
        .h(px(26.))
        .mt_1()
        .px_2()
        .gap_2()
        .text_xs()
        .font_medium()
        .text_color(theme.sidebar_foreground.opacity(0.7))
        .child(label)
        .children(count.map(|count| {
            div()
                .flex_1()
                .flex()
                .justify_end()
                .text_color(theme.muted_foreground)
                .child(count.to_string())
        }))
}

/// The time's place on a card: a status chip, or how long ago the thread
/// was active.
fn time_chip(thread: &ThreadShell, now: Timestamp, locale: Locale, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let t = crate::text::text(locale);
    let chip = |icon: Option<AnyElement>, label: String, color: Hsla| {
        h_flex()
            .flex_none()
            .gap_1()
            .text_xs()
            .text_color(color)
            .children(icon)
            .child(label)
            .into_any_element()
    };
    match Status::of(thread) {
        Some(Status::Working(since)) => {
            let label = match since {
                Some(since) => format!(
                    "{} {}",
                    t.status_working,
                    (t.elapsed)(Elapsed::between(since, now))
                ),
                None => t.status_working.to_owned(),
            };
            chip(
                Some(Spinner::new().xsmall().color(theme.info).into_any_element()),
                label,
                theme.info,
            )
        }
        Some(Status::SettingUp) => chip(
            Some(Spinner::new().xsmall().color(theme.info).into_any_element()),
            t.status_setting_up.into(),
            theme.info,
        ),
        Some(Status::Waiting) => chip(None, t.status_waiting.into(), theme.muted_foreground),
        Some(Status::Approval) => chip(
            Some(dot(theme.warning).into_any_element()),
            t.status_approval.into(),
            theme.warning,
        ),
        Some(Status::Input) => chip(
            Some(dot(theme.info).into_any_element()),
            t.status_input.into(),
            theme.info,
        ),
        // Upstream's `text-warning-foreground`, as the approval chip.
        Some(Status::Limited) => chip(
            Some(dot(theme.warning).into_any_element()),
            t.status_limited.into(),
            theme.warning,
        ),
        Some(Status::Failed) => chip(
            Some(dot(theme.danger).into_any_element()),
            t.status_failed.into(),
            theme.danger,
        ),
        Some(Status::Done) => chip(
            Some(Icon::new(IconName::Check).size_3().into_any_element()),
            t.status_done.into(),
            theme.success,
        ),
        None => {
            let ago = status::active_at(thread).map_or(Ago::Now, |at| Ago::between(at, now));
            div()
                .flex_none()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child((t.ago)(ago))
                .into_any_element()
        }
    }
}

/// Marks a thread whose notification the user has not seen, in the margin
/// before its title. The status dots sit at the row's far end with their words,
/// so the two do not read as one.
fn unseen_dot(card: &SharedString, locale: Locale, cx: &App) -> impl IntoElement + use<> {
    div()
        .id("unseen")
        .debug_selector(|| format!("unseen-{card}"))
        .role(Role::Image)
        .aria_label(crate::text::text(locale).unseen_notification)
        .absolute()
        .left(px(-UNSEEN_DOT - (ROW_INSET - UNSEEN_DOT) / 2.))
        .top(px((LINE_HEIGHT - UNSEEN_DOT) / 2.))
        .size(px(UNSEEN_DOT))
        .rounded_full()
        .bg(cx.theme().info)
}

fn dot(color: Hsla) -> impl IntoElement {
    div().size_2().rounded_full().bg(color)
}
