//! What both pages draw alike: the header, the toolbar's menus, the empty
//! and failed states, the labels and the times rows show.

use gpui_kit::component::button::Button;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jiff::Timestamp;
use tern_core::timestamps::Ago;
use tern_listings::read::{Failure, Problem, ViewMode};
use tern_protocol::pull_request_list::{PullRequestActor, PullRequestLabel};
use tern_ui::Sends;
use tern_ui::avatar::Avatar;
use tern_ui::github_label::github_label;
use tern_ui::live_tooltip::LiveTooltip as _;
use tern_ui::look::{self, SkeletonShape::*};

use crate::content::{self, Ask, Content, LinkClick};
use crate::text::{Text, t};

#[cfg(test)]
mod tests;

/// The widest the list runs, as upstream's `WorkspacePageContainer`.
pub(crate) const LIST_WIDTH: f32 = 960.;
/// The labels a row shows; the detail shows them all.
pub(crate) const ROW_LABELS: usize = 3;

pub(crate) fn list_skeleton(mode: ViewMode, label: &'static str, cx: &App) -> Stateful<Div> {
    let rows = |widths: &[f32]| {
        v_flex()
            .gap_0p5()
            .when(mode == ViewMode::Grouped, |group| {
                group.child(
                    h_flex()
                        .h_5()
                        .px_1()
                        .gap_2()
                        .child(look::skeleton(Line, cx).w_24().h_2())
                        .child(look::skeleton(Line, cx).w_3().h_2()),
                )
            })
            .children(widths.iter().map(|width| {
                h_flex()
                    .w_full()
                    .items_start()
                    .gap_2()
                    .px_2()
                    .py_1p5()
                    .child(look::skeleton(Pill, cx).size_4().mt_0p5().flex_none())
                    .child(
                        v_flex()
                            .min_w_0()
                            .flex_1()
                            .gap_0p5()
                            .child(
                                h_flex()
                                    .h_5()
                                    .gap_1p5()
                                    .child(look::skeleton(Line, cx).w_8().h_2p5())
                                    .child(look::skeleton(Line, cx).w(relative(*width)).h_3()),
                            )
                            .child(
                                h_flex()
                                    .h_4()
                                    .gap_1p5()
                                    .child(look::skeleton(Line, cx).w_16().h_2())
                                    .child(look::skeleton(Pill, cx).w_12().h_2()),
                            ),
                    )
            }))
    };
    v_flex()
        .id("listing-loading")
        .role(Role::ProgressIndicator)
        .aria_label(label)
        .debug_selector(|| "listing-loading".into())
        .w_full()
        .gap_3()
        .child(rows(&[0.55, 0.72, 0.46]))
        .child(rows(&[0.64, 0.49, 0.69]))
}

pub(crate) fn detail_skeleton(
    id: &'static str,
    label: &'static str,
    rows: usize,
    cx: &App,
) -> Stateful<Div> {
    v_flex()
        .id(id)
        .role(Role::ProgressIndicator)
        .aria_label(label)
        .gap_4()
        .child(
            v_flex()
                .gap_1p5()
                .child(look::skeleton(Line, cx).w_16().h_2())
                .children([0.55, 0.68, 0.44].into_iter().take(rows).map(|width| {
                    h_flex()
                        .h_5()
                        .gap_2()
                        .child(look::skeleton(Pill, cx).size_3p5())
                        .child(look::skeleton(Line, cx).w(relative(width)).h_2p5())
                })),
        )
        .child(
            v_flex()
                .gap_2()
                .child(look::skeleton(Line, cx).w_20().h_2())
                .children(
                    [0.93, 0.86, 0.62]
                        .map(|width| look::skeleton(Line, cx).w(relative(width)).h_2p5()),
                ),
        )
}

/// The page's top row: the page's name, 48px as the archive's. As
/// upstream's `WorkspacePageHeader`, it has no way back; the sidebar's
/// footer, Esc and the Go menu go back.
pub(crate) fn header(title: &'static str, cx: &App) -> Div {
    let theme = cx.theme();
    h_flex()
        .flex_none()
        .h(px(48.))
        .px_3()
        .gap_3()
        .border_b_1()
        .border_color(theme.border)
        .child(div().text_sm().font_medium().child(title))
}

/// A toolbar menu: an outlined button naming the choice, and its menu.
pub(crate) fn menu_button(
    id: impl Into<ElementId>,
    icon: impl Into<Icon>,
    label: impl Into<SharedString>,
    menu: impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static,
) -> AnyElement {
    Button::new(id)
        .outline()
        .small()
        .icon(icon)
        .label(label)
        .dropdown_caret(true)
        .dropdown_menu_with_anchor(Anchor::TopRight, menu)
        .into_any_element()
}

/// A menu item that is chosen when `checked`.
pub(crate) fn choice(
    label: impl Into<SharedString>,
    checked: bool,
    pick: impl Fn(&mut Window, &mut App) + 'static,
) -> PopupMenuItem {
    PopupMenuItem::new(label)
        .checked(checked)
        .on_click(move |_, window, cx| pick(window, cx))
}

/// The refresh button, turning while a read is out.
pub(crate) fn refresh(
    id: &'static str,
    tooltip: &'static str,
    loading: bool,
    on: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    // The button stays while it turns, the size it is at rest, so the
    // toolbar and the rows under it do not move when a read starts or ends.
    Button::new(id)
        .outline()
        .small()
        .icon(IconName::RotateCw)
        .loading(loading)
        .tooltip(tooltip)
        .on_click(move |_, window, cx| on(window, cx))
        .into_any_element()
}

/// A page's empty state: an icon, a line, a hint and its optional action, centered
/// in the list. The hint may be a server's reason, so a command it names in
/// backticks is drawn as code, as `empty_state` draws a hint otherwise.
pub(crate) fn empty(
    icon: impl Into<Icon>,
    title: impl Into<SharedString>,
    hint: impl Into<SharedString>,
    action: Option<AnyElement>,
    cx: &App,
) -> AnyElement {
    let hint = hint.into();
    let state = look::empty_state(icon, title, None, cx).h_auto().child(
        div()
            .debug_selector(|| "listing-empty-hint".into())
            .max_w(rems(20.))
            .text_xs()
            .text_center()
            .text_color(cx.theme().muted_foreground)
            .child(look::with_code(&hint, cx)),
    );
    v_flex()
        .w_full()
        .py(px(64.))
        .items_center()
        .gap_3()
        .child(state)
        .when_some(action, |this, action| {
            this.child(
                h_flex()
                    .debug_selector(|| "listing-empty-actions".into())
                    .gap_2()
                    .justify_center()
                    .child(action),
            )
        })
        .into_any_element()
}

/// The reason a list could not be read, with the next step in the hint.
pub(crate) fn list_problem(
    icon: impl Into<Icon>,
    unread: &'static str,
    problem: Option<&Problem>,
    text: &'static Text,
    cx: &App,
) -> AnyElement {
    let (title, hint) = match problem {
        Some(Problem::Unsupported) => (text.unsupported, text.unsupported_hint.into()),
        Some(Problem::Failed(detail)) => (unread, format!("{detail}\n{}", text.refresh_hint)),
        Some(Problem::Offline) | None => (unread, text.offline.into()),
    };
    empty(icon, title, hint, None, cx)
}

/// A small outlined button for a list action.
pub(crate) fn small_button(
    id: impl Into<ElementId>,
    label: &'static str,
    on: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    Button::new(id)
        .outline()
        .small()
        .label(label)
        .on_click(move |_, window, cx| on(window, cx))
        .into_any_element()
}

/// The footer both pages end their list with while the server has more:
/// a `Load more` button, or the spinner alone while that read is out. Both
/// states sit in the small button's height, so the list does not jump when
/// one turns into the other. A failed read is no longer out, so the button
/// comes back for another try.
pub(crate) fn load_more(
    id: &'static str,
    loading: bool,
    text: &'static Text,
    on: impl Fn(&mut Window, &mut App) + 'static,
    cx: &App,
) -> AnyElement {
    let footer = h_flex()
        .id(id)
        .debug_selector(|| "listing-load-more".into())
        .h_6()
        .items_center()
        .justify_center();
    if loading {
        footer
            .role(Role::ProgressIndicator)
            .aria_label(text.loading_more)
            .text_color(cx.theme().muted_foreground)
            .child(
                div()
                    .debug_selector(|| "listing-load-more-spinner".into())
                    .child(look::Spinner::new().small()),
            )
            .into_any_element()
    } else {
        footer
            .child(
                div()
                    .debug_selector(|| "listing-load-more-button".into())
                    .child(small_button("load-more", text.load_more, on)),
            )
            .into_any_element()
    }
}

/// Why a read gave nothing, as the page says it.
pub(crate) fn problem_line(problem: &Problem, text: &'static Text) -> String {
    match problem {
        Problem::Unsupported => text.unsupported.to_owned(),
        Problem::Offline => text.offline.to_owned(),
        Problem::Failed(detail) => detail.clone(),
    }
}

/// A `warning` line over rows the page keeps from the last read.
pub(crate) fn notice(message: String, text: &'static Text, cx: &App) -> AnyElement {
    let theme = cx.theme();
    div()
        .w_full()
        .px_3()
        .py_2()
        .rounded(theme.radius_lg)
        .border_1()
        .border_color(theme.warning.opacity(0.3))
        .bg(theme.warning.opacity(0.08))
        .text_xs()
        .child(look::with_code(&(text.showing_last)(&message), cx))
        .into_any_element()
}

/// The projects a read could not reach, a `danger` line for each reason
/// naming them, as upstream lists `{projectTitle}: {message}` over the rows.
/// A command the reason names in backticks is drawn as code.
pub(crate) fn failures(failures: &[Failure], cx: &App) -> AnyElement {
    let theme = cx.theme();
    v_flex()
        .w_full()
        .gap_1()
        .px_3()
        .py_2()
        .rounded(theme.radius_lg)
        .border_1()
        .border_color(theme.danger.opacity(0.3))
        .bg(theme.danger.opacity(0.08))
        .text_xs()
        .text_color(theme.danger)
        .children(failures.iter().map(|failure| {
            // The titles as written, the server's reason with its code.
            let lead = format!("{}: ", failure.projects.join(", "));
            div().child(look::with_code_after(&lead, &failure.message, cx))
        }))
        .into_any_element()
}

/// A group's heading: its name and how many rows it holds.
pub(crate) fn group_heading(name: impl Into<SharedString>, count: usize, cx: &App) -> Div {
    let theme = cx.theme();
    h_flex()
        .gap_2()
        .px_1()
        .pt_1()
        .pb_0p5()
        .text_xs()
        .font_medium()
        .text_color(theme.muted_foreground)
        .child(name.into())
        .child(
            div()
                .text_color(theme.muted_foreground.opacity(0.7))
                .child(count.to_string()),
        )
}

/// The first `max` labels as GitHub's pills, then `+N` for the rest.
pub(crate) fn labels(labels: &[PullRequestLabel], max: usize, cx: &App) -> Div {
    let more = labels.len().saturating_sub(max);
    h_flex()
        .min_w_0()
        .gap_1()
        .overflow_hidden()
        .children(labels.iter().take(max).map(|label| {
            // A pill with no room is cut with an ellipsis, not through
            // its edge.
            github_label(label.name.clone(), label.color.as_deref(), cx).flex_initial()
        }))
        .when(more > 0, |this| {
            this.child(div().flex_none().child(format!("+{more}")))
        })
}

/// How many assignees a row shows pictures of, upstream's three.
pub(crate) const ROW_ASSIGNEES: usize = 3;
/// How far each assignee's picture slides under the one before it,
/// upstream's `-space-x-1`.
const ASSIGNEE_OVERLAP: f32 = 4.;
/// The author's picture in a row, upstream's `size-3.5`.
const AUTHOR_SIZE: f32 = 14.;
/// A reviewer's picture, as beside a pull request on GitHub.
const REVIEWER_SIZE: f32 = 20.;
/// How tall a row's second line is: a label's pill, so a row without one is
/// as tall as a row with one.
pub(crate) const META_HEIGHT: f32 = 20.;
/// The login GitHub shows for a deleted account, as upstream does.
const GHOST: &str = "ghost";

/// A row's author: their picture and login, and their name with the login in
/// a tooltip, as upstream's `PullRequestRowAuthor`. A deleted account
/// (`None`) is GitHub's ghost.
pub(crate) fn author(row: &SharedString, actor: Option<&PullRequestActor>) -> Stateful<Div> {
    person(format!("{row}-author"), actor, AUTHOR_SIZE)
        .flex_none()
        .max_w(px(160.))
}

/// A pull request's reviewers, each with their picture and login, wrapping
/// where they do not fit.
pub(crate) fn reviewers(reviewers: &[PullRequestActor]) -> Div {
    h_flex()
        .flex_wrap()
        .gap_x_3()
        .gap_y_1()
        .text_sm()
        .children(reviewers.iter().enumerate().map(|(index, reviewer)| {
            person(
                format!("pull-reviewer-{index}"),
                Some(reviewer),
                REVIEWER_SIZE,
            )
            .max_w_full()
        }))
}

/// Someone's picture and login, cut where there is no room, with their name
/// in a tooltip.
fn person(
    id: impl Into<SharedString>,
    actor: Option<&PullRequestActor>,
    size: f32,
) -> Stateful<Div> {
    let login = actor.map_or(GHOST, |actor| actor.login.as_str());
    let url = actor.and_then(|actor| actor.avatar_url.clone());
    let label = SharedString::from(actor_label(actor));
    h_flex()
        .id(id.into())
        .gap_1()
        .child(Avatar::new(login.to_owned(), url).size(px(size)))
        .child(div().min_w_0().truncate().child(login.to_owned()))
        .live_tooltip(label)
}

/// Who `actor` is, for a tooltip: "Mona Lisa (@octocat)", or the login
/// alone when the name is missing or the same.
pub(crate) fn actor_label(actor: Option<&PullRequestActor>) -> String {
    let Some(actor) = actor else {
        return GHOST.to_owned();
    };
    match actor.name.as_deref().map(str::trim) {
        Some(name) if !name.is_empty() && name != actor.login => {
            format!("{name} (@{})", actor.login)
        }
        _ => actor.login.clone(),
    }
}

/// A row's assignees: up to [`ROW_ASSIGNEES`] overlapping pictures and
/// the same people's logins, then `+N` for the rest, with every login in a
/// tooltip. Upstream shows the pictures alone; tern keeps the logins too, as
/// the user asked, and cuts them by person so a long list never ends in half
/// a name. Nothing when nobody is assigned.
pub(crate) fn assignees(
    row: &SharedString,
    assignees: &[PullRequestActor],
) -> Option<Stateful<Div>> {
    if assignees.is_empty() {
        return None;
    }
    let (shown, more) = assignee_logins(assignees);
    let everyone = SharedString::from(
        assignees
            .iter()
            .map(|a| a.login.as_str())
            .collect::<Vec<_>>()
            .join(", "),
    );
    let pictures = assignees
        .iter()
        .take(ROW_ASSIGNEES)
        .enumerate()
        .map(|(index, a)| {
            // The ring is drawn inside the circle, so the overlap keeps the
            // row's height.
            div()
                .when(index > 0, |this| this.ml(px(-ASSIGNEE_OVERLAP)))
                .child(Avatar::new(a.login.clone(), a.avatar_url.clone()).ring())
        });
    Some(
        h_flex()
            .id(SharedString::from(format!("{row}-assignees")))
            .min_w_0()
            .gap_1()
            .child(h_flex().flex_none().children(pictures))
            .child(div().min_w_0().truncate().child(shown))
            .when(more > 0, |this| {
                this.child(div().flex_none().child(format!("+{more}")))
            })
            .live_tooltip(everyone),
    )
}

/// The logins a row writes out, those of the pictures it shows, and how
/// many more people are assigned.
pub(crate) fn assignee_logins(assignees: &[PullRequestActor]) -> (String, usize) {
    let shown = assignees
        .iter()
        .take(ROW_ASSIGNEES)
        .map(|a| a.login.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    (shown, assignees.len().saturating_sub(ROW_ASSIGNEES))
}

/// How long ago `at`, an ISO 8601 time, was: "5m ago", "3d ago".
pub(crate) fn ago(at: &str, text: &'static Text) -> Option<String> {
    let at = at.parse::<Timestamp>().ok()?;
    Some(match Ago::between(at, Timestamp::now()) {
        Ago::Now => text.just_now.to_owned(),
        Ago::Minutes(count) => (text.minutes_ago)(count),
        Ago::Hours(count) => (text.hours_ago)(count),
        Ago::Days(count) => (text.days_ago)(count),
    })
}

/// A row's frame: a full-width click target, as upstream's
/// `PULL_REQUEST_ROW_CLASS`, picked as the thread sidebar's row
/// (`look::picked`).
pub(crate) fn row(id: impl Into<ElementId>, selected: bool, cx: &App) -> Stateful<Div> {
    let row = h_flex()
        .id(id)
        .w_full()
        .items_start()
        .gap_2()
        // 8px and 6px in, the border's 1px included.
        .px(px(7.))
        .py(px(5.))
        .cursor_pointer();
    look::picked(row, selected, cx)
}

/// A row's number, in the mono font, muted.
pub(crate) fn number(text: impl Into<SharedString>, cx: &App) -> Div {
    let theme = cx.theme();
    div()
        .flex_none()
        .font_family(theme.mono_font_family.clone())
        .text_xs()
        .text_color(theme.muted_foreground)
        .child(text.into())
}

/// The detail panel's frame: beside the list, half the page, with its own
/// header holding the item's number, Open on GitHub and Close.
pub(crate) fn detail_frame(
    id: &'static str,
    heading: impl Into<SharedString>,
    url: String,
    content: &Entity<Content>,
    close: impl Fn(&mut Window, &mut App) + 'static,
    body: AnyElement,
    cx: &App,
) -> AnyElement {
    let (text, theme) = (t(cx), cx.theme());
    let menu_url = url.clone();
    let asks = content.read(cx).asks().clone();
    let menu_asks = asks.clone();
    v_flex()
        .w(relative(0.5))
        .min_w(px(360.))
        .h_full()
        .flex_none()
        .border_l_1()
        .border_color(theme.border)
        .bg(theme.background)
        .child(
            h_flex()
                .flex_none()
                .h(px(40.))
                .px_3()
                .gap_1()
                .border_b_1()
                .border_color(theme.border)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(heading.into()),
                )
                .child(
                    div()
                        .on_mouse_up(MouseButton::Right, move |event, _, cx| {
                            link_menu(&menu_asks, &menu_url, event, cx);
                        })
                        .child(
                            look::icon_button(
                                SharedString::from(format!("{id}-github")),
                                Icon::empty().path("icons/external-link.svg"),
                                text.open_on_github,
                            )
                            .on_click(move |event, _, cx| {
                                content::click_link(&asks, &url, event, cx);
                            }),
                        ),
                )
                .child(
                    look::icon_button(
                        SharedString::from(format!("{id}-close")),
                        IconName::Close,
                        text.close_detail,
                    )
                    .on_click(move |_, window, cx| close(window, cx)),
                ),
        )
        .child(
            div()
                .id(id)
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .child(v_flex().p_4().gap_4().child(body)),
        )
        .into_any_element()
}

/// A section of the detail panel: a muted heading over its content.
pub(crate) fn section(title: impl Into<SharedString>, content: impl IntoElement, cx: &App) -> Div {
    v_flex()
        .gap_1p5()
        .child(
            div()
                .text_xs()
                .font_medium()
                .text_color(cx.theme().muted_foreground)
                .child(title.into()),
        )
        .child(content)
}

/// A thread the detail links: its title, opening it on a click.
pub(crate) fn thread_link(
    content: &Entity<Content>,
    thread: &tern_protocol::shell::ThreadShell,
    cx: &App,
) -> Stateful<Div> {
    let theme = cx.theme();
    let (content, id) = (content.clone(), thread.id.clone());
    h_flex()
        .id(SharedString::from(format!("listing-thread-{}", thread.id)))
        .gap_2()
        .px_2()
        .py_1()
        .rounded(theme.radius)
        .cursor_pointer()
        .hover(|this| this.bg(look::hover_fill(cx)))
        .child(
            Icon::empty()
                .path("icons/message-circle.svg")
                .size_3p5()
                .text_color(theme.muted_foreground),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_sm()
                .child(thread.title.clone()),
        )
        .on_click(move |_, _, cx| content::ask(&content, Ask::OpenThread(id.clone()), cx))
}

pub(crate) fn link_menu(asks: &Sends<Ask>, href: &str, event: &MouseUpEvent, cx: &mut App) {
    let menu = LinkClick::Menu(event.position);
    asks.send(Ask::OpenLink(href.to_owned(), menu), cx);
}

/// Markdown as the detail shows a body or a comment, its images read as
/// the app reads them.
pub(crate) fn markdown(
    content: &Entity<Content>,
    id: impl Into<SharedString>,
    body: &str,
    cx: &App,
) -> AnyElement {
    let content = content.read(cx);
    let (asks, image) = (content.asks().clone(), content.image());
    gpui_kit::component::text::TextView::markdown(id.into(), SharedString::from(body.to_owned()))
        .selectable(true)
        .on_link_click(move |href, event, _, cx| content::click_link(&asks, href, event, cx))
        .image_source(move |src| image(src))
        .into_any_element()
}
