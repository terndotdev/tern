//! An issue's detail beside the list, as upstream's `IssueDetailPanel` sums
//! one up: its state, title and people, the threads working on it and the
//! pull requests that close it, its description and its latest comments.
//! Commenting and closing stay on GitHub, which the header opens.

use gpui_kit::component::button::Button;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use tern_listings::issues::{self, MilestoneMark};
use tern_listings::links;
use tern_protocol::issue_list::{IssueDetail, IssueListEntry};

use crate::common;
use crate::content::{self, Ask, Content};
use crate::glyph;
use crate::issues_page::Detail;
use crate::text::t;

pub(crate) fn render(
    content: &Entity<Content>,
    entry: &IssueListEntry,
    detail: &Detail,
    close: impl Fn(&mut Window, &mut App) + 'static,
    cx: &App,
) -> AnyElement {
    let text = t(cx);
    let theme = cx.theme();
    let loaded = match detail {
        Detail::Loaded(detail) => Some(detail.as_ref()),
        _ => None,
    };
    let state = loaded.map_or(&entry.state, |detail| &detail.summary.state);
    let meta = h_flex()
        .flex_wrap()
        .gap_2()
        .text_xs()
        .text_color(theme.muted_foreground)
        .child(glyph::issue_badge(
            state.category,
            state.close_reason.as_deref(),
            text,
            cx,
        ))
        .children(
            entry
                .author
                .as_ref()
                .map(|author| div().child((text.opened_by)(&author.login))),
        )
        .children(common::ago(&entry.updated_at, text).map(|ago| div().child(ago)))
        .when(entry.comment_count > 0, |this| {
            this.child(div().child((text.comment_count)(entry.comment_count)))
        });
    let milestone = issues::milestone(entry, today()).map(|mark| {
        let due = mark.due.map(|due| (text.due)(due));
        milestone_tag(&mark, cx)
            .text_color(theme.foreground)
            .children(due.map(|due| div().text_color(theme.muted_foreground).child(due)))
    });
    let closing = loaded.map_or(&[][..], |detail| &detail.linked_pull_requests[..]);
    let threads = content.read(cx).threads();
    let linked = links::issue_threads(entry, closing, threads);
    let start = {
        let (content, project, prompt) = (
            content.clone(),
            entry.project_id.clone(),
            (text.resolve_prompt)(&entry.display_key, &entry.title, &entry.url),
        );
        Button::new("issue-detail-start")
            .outline()
            .small()
            .icon(Icon::empty().path("icons/message-square-plus.svg"))
            .label(text.start_thread)
            .on_click(move |_, _, cx| {
                let start = Ask::StartThread(project.clone(), prompt.clone());
                content::ask(&content, start, cx);
            })
    };
    let threads_section = common::section(
        text.threads,
        v_flex()
            .gap_0p5()
            .when(linked.is_empty(), |this| {
                this.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(text.no_threads),
                )
            })
            .children(
                linked
                    .iter()
                    .map(|thread| common::thread_link(content, thread, cx)),
            )
            .child(div().pt_1().child(start)),
        cx,
    );
    let assignees = entry
        .assignees
        .iter()
        .map(|a| a.login.clone())
        .collect::<Vec<_>>()
        .join(", ");
    let mut body = v_flex()
        .gap_4()
        .child(
            v_flex()
                .gap_2()
                .child(
                    div()
                        .text_lg()
                        .font_semibold()
                        .text_color(theme.foreground)
                        .child(entry.title.clone()),
                )
                .child(meta)
                .children(milestone.map(|line| line.text_xs()))
                .when(!assignees.is_empty(), |this| {
                    this.child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(assignees),
                    )
                })
                .when(!entry.labels.is_empty(), |this| {
                    this.child(common::labels(&entry.labels, entry.labels.len(), cx).flex_wrap())
                }),
        )
        .child(threads_section);
    match detail {
        Detail::Loading => {
            body = body.child(common::detail_skeleton(
                "issue-detail-loading",
                text.loading_detail,
                1,
                cx,
            ));
        }
        Detail::Failed(message) => {
            body = body.child(
                div()
                    .text_sm()
                    .text_color(theme.danger)
                    .child(tern_ui::look::with_code(message, cx)),
            );
        }
        Detail::Loaded(detail) => body = loaded_sections(content, body, detail, cx),
    }
    common::detail_frame(
        "issue-detail",
        format!("{} {}", entry.scope, entry.display_key),
        entry.url.clone(),
        content,
        close,
        body.into_any_element(),
        cx,
    )
}

/// Today in the system's time zone, against which a due date leaves out its
/// year.
pub(crate) fn today() -> Date {
    Timestamp::now()
        .to_zoned_datetime(TimeZone::system())
        .date()
}

/// An issue's milestone: a calendar-clock icon, then its title in full. It
/// is plain text, never a pill, so it does not read as one more label, and
/// it never shrinks.
pub(crate) fn milestone_tag(mark: &MilestoneMark, cx: &App) -> Div {
    h_flex()
        .flex_none()
        .gap_1()
        .child(
            Icon::empty()
                .path("icons/calendar-clock.svg")
                .size_3()
                .text_color(cx.theme().muted_foreground),
        )
        .child(mark.title.clone())
}

fn loaded_sections(
    content: &Entity<Content>,
    mut body: Div,
    detail: &IssueDetail,
    cx: &App,
) -> Div {
    let text = t(cx);
    let theme = cx.theme();
    if !detail.linked_pull_requests.is_empty() {
        body = body.child(common::section(
            text.closing_pull_requests,
            v_flex()
                .gap_1()
                .children(detail.linked_pull_requests.iter().map(|pr| {
                    let (path, color) = glyph::pull_icon(pr.state, pr.is_draft, cx);
                    let url = pr.url.clone();
                    let menu_url = url.clone();
                    let asks = content.read(cx).asks().clone();
                    let menu_asks = asks.clone();
                    h_flex()
                        .id(SharedString::from(format!(
                            "issue-pr-{}-{}",
                            pr.repository, pr.number
                        )))
                        .gap_2()
                        .px_2()
                        .py_1()
                        .rounded(theme.radius)
                        .cursor_pointer()
                        .hover(|this| this.bg(tern_ui::look::hover_fill(cx)))
                        .child(Icon::empty().path(path).size_3p5().text_color(color))
                        .child(common::number(format!("#{}", pr.number), cx))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_sm()
                                .child(pr.title.clone()),
                        )
                        .on_click(move |event, _, cx| {
                            content::click_link(&asks, &url, event, cx);
                        })
                        .on_mouse_up(MouseButton::Right, move |event, _, cx| {
                            common::link_menu(&menu_asks, &menu_url, event, cx);
                        })
                })),
            cx,
        ));
    }
    let description = if detail.body.trim().is_empty() {
        div()
            .text_sm()
            .text_color(theme.muted_foreground)
            .child(text.no_description)
            .into_any_element()
    } else {
        common::markdown(
            content,
            format!("issue-body-{}-{}", detail.summary.scope, detail.summary.key),
            &detail.body,
            cx,
        )
    };
    body = body.child(
        div()
            .pt_3()
            .border_t_1()
            .border_color(theme.border)
            .text_sm()
            .child(description),
    );
    if !detail.comments.is_empty() {
        let earlier = detail
            .summary
            .comment_count
            .saturating_sub(detail.comments.len() as u64);
        body = body.child(common::section(
            text.comments,
            v_flex()
                .gap_3()
                .when(earlier > 0, |this| {
                    this.child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child((text.more_comments)(earlier)),
                    )
                })
                .children(detail.comments.iter().map(|comment| {
                    v_flex()
                        .gap_1()
                        .p_3()
                        .rounded(theme.radius_lg)
                        .border_1()
                        .border_color(theme.border)
                        .child(
                            h_flex()
                                .gap_2()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(
                                    div().font_medium().text_color(theme.foreground).child(
                                        comment
                                            .author
                                            .as_ref()
                                            .map_or("ghost".to_owned(), |a| a.login.clone()),
                                    ),
                                )
                                .children(common::ago(&comment.created_at, text)),
                        )
                        .child(div().text_sm().child(common::markdown(
                            content,
                            format!("issue-comment-{}", comment.id),
                            &comment.body,
                            cx,
                        )))
                })),
            cx,
        ));
    }
    body
}
