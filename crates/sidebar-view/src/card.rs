//! A thread's card in the sidebar: the lines its row layout gives, with the
//! project's badge, the branch, the pull requests, the agent, and the time
//! or the thread's status. The app adds what a click and a right-click do.

use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jiff::Timestamp;
use tern_core::timestamps::{Ago, Elapsed};
use tern_l10n::Locale;
use tern_sidebar::badge::{self, Badge, SHADES};
use tern_sidebar::row_layout::Item;
use tern_sidebar::shown::{ShownThread, When};
use tern_sidebar::status::Status;
use tern_ui::look::{self, Lucide, Spinner};
use tern_ui::text;

use crate::hover_card::branch_label;
use crate::text::Text;

/// A line of a card, the room between lines, and the space around them, as
/// upstream's thread rows: 8px above and below, lines 2px apart.
const LINE_HEIGHT: f32 = 20.;
const LINE_GAP: f32 = 2.;
const CARD_PADDING: f32 = 8.;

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
    let (light, dark) = SHADES[badge::color(name)];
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

/// A thread's card as its row has it.
pub struct Card<'a> {
    pub id: SharedString,
    pub shown: &'a ShownThread,
    /// The mark of the agent that runs the thread.
    pub agent: AnyElement,
    /// Whether the card sits in a project group, under the group's name.
    pub grouped: bool,
    /// Whether the card is on the working shelf.
    pub working: bool,
    /// How many lines the card shows, which sets its height.
    pub lines: usize,
    /// Whether the user has not seen yet what it notified of.
    pub unseen: bool,
}

/// A thread's card: the lines its row layout gives, as a shelf card when
/// `working`. What it costs its computer has a mark at the end of the first line.
pub fn card(card: Card<'_>, cx: &App) -> Stateful<Div> {
    let Card {
        id,
        shown,
        agent,
        grouped,
        working,
        lines,
        unseen,
    } = card;
    let ShownThread {
        title,
        pinned,
        lines: row_lines,
        project,
        // The badge goes by it.
        no_project: _,
        // That of the row, which the drag of the card goes by.
        group: _,
        machine,
        branch,
        pull_request,
        // The app gives its mark.
        driver: _,
        when,
        pressure,
        selected,
    } = shown;
    let theme = cx.theme();
    let locale = text::locale(cx);
    let now = Timestamp::now();
    // Each item is on one line alone.
    let mut agent = Some(agent);
    let mut item = |item: Item, cx: &App| -> Option<AnyElement> {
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
                .child(title.clone())
                .into_any_element(),
            Item::ProjectIcon => h_flex()
                .flex_none()
                .gap_1()
                .child(project_badge(shown.badge(), cx))
                .when(*pinned, |this| {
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
                .child(project.clone())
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
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .child(branch_label(branch.as_ref()?, cx)),
                )
                .into_any_element(),
            Item::PullRequest => {
                let label = pull_request.clone()?;
                h_flex()
                    .flex_none()
                    .gap_0p5()
                    .text_xs()
                    .text_color(muted)
                    .child(Icon::empty().path("icons/git-pull-request.svg").size_3())
                    .child(label)
                    .into_any_element()
            }
            Item::Agents => div().flex_none().child(agent.take()?).into_any_element(),
            Item::Time => time_chip(*when, now, locale, cx),
            Item::Spacer => div().flex_1().into_any_element(),
        })
    };
    let line_elements: Vec<AnyElement> = row_lines
        .iter()
        .enumerate()
        .map(|(index, line)| {
            h_flex()
                .h(px(LINE_HEIGHT))
                .w_full()
                .min_w_0()
                .gap_1p5()
                .items_center()
                // Independent of the configured items and the status chip.
                .when(index == 0 && unseen, |this| this.child(dot(theme.info)))
                .when(line.pin, |this| {
                    this.child(
                        Icon::empty()
                            .path("icons/pin.svg")
                            .size_3()
                            .text_color(theme.muted_foreground),
                    )
                })
                .children(line.items.iter().filter_map(|&it| item(it, cx)))
                .children(if index == 0 {
                    let tip = pressure.clone().map(SharedString::from);
                    tip.map(|tip| crate::pressure::thread_mark(tip, cx))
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
        .map(|this| look::picked(this, *selected, cx))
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

/// What the place of the time on a card says at `now`: the status, or how long ago the
/// thread was active.
fn says(when: When, now: Timestamp, t: &Text) -> String {
    let says = match when {
        When::Active(at) => return (t.ago)(at.map_or(Ago::Now, |at| Ago::between(at, now))),
        When::Status(Status::Working(Some(since))) => {
            let elapsed = (t.elapsed)(Elapsed::between(since, now));
            return format!("{} {elapsed}", t.status_working);
        }
        When::Status(Status::Working(None)) => t.status_working,
        When::Status(Status::SettingUp) => t.status_setting_up,
        When::Status(Status::Waiting) => t.status_waiting,
        When::Status(Status::Approval) => t.status_approval,
        When::Status(Status::Input) => t.status_input,
        When::Status(Status::Limited) => t.status_limited,
        When::Status(Status::Failed) => t.status_failed,
        When::Status(Status::Done) => t.status_done,
    };
    says.to_owned()
}

/// The place of the time on a card, with what a status has before its words.
fn time_chip(when: When, now: Timestamp, locale: Locale, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let dotted = |color| (Some(dot(color).into_any_element()), color);
    let (icon, color) = match when {
        When::Active(_) | When::Status(Status::Waiting) => (None, theme.muted_foreground),
        When::Status(Status::Working(_) | Status::SettingUp) => {
            let spinner = Spinner::new().xsmall().color(theme.info);
            (Some(spinner.into_any_element()), theme.info)
        }
        When::Status(Status::Input) => dotted(theme.info),
        // Upstream's `text-warning-foreground`.
        When::Status(Status::Approval | Status::Limited) => dotted(theme.warning),
        When::Status(Status::Failed) => dotted(theme.danger),
        When::Status(Status::Done) => {
            let check = Icon::new(IconName::Check).size_3();
            (Some(check.into_any_element()), theme.success)
        }
    };
    h_flex()
        .flex_none()
        .gap_1()
        .text_xs()
        .text_color(color)
        .children(icon)
        .child(says(when, now, crate::text::text(locale)))
        .into_any_element()
}

fn dot(color: Hsla) -> impl IntoElement {
    div().flex_none().size_2().rounded_full().bg(color)
}

#[cfg(test)]
mod tests {
    use tern_l10n::Locale;

    use super::{Status, When, says};

    #[test]
    fn a_card_that_stays_the_same_says_another_time_as_that_passes() {
        let t = crate::text::text(Locale::English);
        let at = |time: &str| format!("2026-12-01T12:{time}Z").parse().unwrap();
        let active = When::Active(Some(at("00:00")));
        assert_eq!(says(active, at("05:00"), t), "5m");
        assert_eq!(says(active, at("06:00"), t), "6m");
        let working = When::Status(Status::Working(Some(at("00:00"))));
        assert_ne!(says(working, at("00:05"), t), says(working, at("00:06"), t));
        let done = When::Status(Status::Done);
        assert_eq!(says(done, at("05:00"), t), t.status_done);
    }
}
