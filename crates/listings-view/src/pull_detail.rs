//! A pull request's detail beside the list, as upstream's
//! `PullRequestDetailPanel` sums one up: its state, title, branches and
//! size, the review and checks, the threads working on it, and its
//! description. Reviewing and merging stay on GitHub, which the header
//! opens.

use gpui_kit::component::button::Button;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_listings::links;
use tern_protocol::pull_request::{CheckStatus, ReviewDecision};
use tern_protocol::pull_request_list::{Mergeability, PullRequestDetail, PullRequestListEntry};

use crate::common;
use crate::glyph;
use crate::host;
use crate::pulls_page::Detail;
use crate::text::t;

pub(crate) fn render(
    entry: &PullRequestListEntry,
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
    let state = loaded.map_or(entry.state, |detail| detail.state);
    let draft = loaded.map_or(entry.is_draft, |detail| detail.is_draft);
    let (additions, deletions) = loaded
        .filter(|detail| detail.additions + detail.deletions > 0)
        .map_or((entry.additions, entry.deletions), |detail| {
            (detail.additions, detail.deletions)
        });
    let mut meta = h_flex()
        .flex_wrap()
        .gap_2()
        .text_xs()
        .text_color(theme.muted_foreground)
        .child(glyph::pull_badge(state, draft, text, cx))
        .children(
            entry
                .author
                .as_ref()
                .map(|author| div().child((text.opened_by)(&author.login))),
        )
        .children(common::ago(&entry.updated_at, text).map(|ago| div().child(ago)));
    if additions + deletions > 0 {
        meta = meta.child(
            h_flex()
                .gap_1()
                .font_family(theme.mono_font_family.clone())
                .child(
                    div()
                        .text_color(theme.success)
                        .child(format!("+{additions}")),
                )
                .child(
                    div()
                        .text_color(theme.danger)
                        .child(format!("−{deletions}")),
                )
                .children(
                    loaded
                        .filter(|detail| detail.changed_files > 0)
                        .map(|detail| div().child((text.files_changed)(detail.changed_files))),
                ),
        );
    }
    let mergeability = loaded.map_or(entry.mergeability, |detail| detail.mergeability);
    let review = loaded
        .and_then(|detail| detail.review_decision)
        .or(entry.review_decision);
    let status = h_flex()
        .flex_wrap()
        .gap_2()
        .text_xs()
        .children(review.map(|review| {
            let (word, color) = match review {
                ReviewDecision::Approved => (text.approved, theme.success),
                ReviewDecision::ChangesRequested => (text.changes_requested, theme.danger),
                ReviewDecision::ReviewRequired | ReviewDecision::Unknown => {
                    (text.review_required, theme.muted_foreground)
                }
            };
            div().text_color(color).child(word)
        }))
        .when(mergeability == Mergeability::Conflicting, |this| {
            this.child(div().text_color(theme.danger).child(text.conflicts))
        });
    let branches = div()
        .text_xs()
        .font_family(theme.mono_font_family.clone())
        .text_color(theme.muted_foreground)
        .child(format!("{} → {}", entry.head_branch, entry.base_branch));
    let threads = host::threads(cx);
    let linked = links::pull_request_threads(entry, &threads);
    let start = {
        let (project, prompt) = (
            entry.project_id.clone(),
            (text.review_prompt)(entry.number, &entry.title, &entry.url),
        );
        Button::new("pull-detail-start")
            .outline()
            .small()
            .icon(Icon::empty().path("icons/message-square-plus.svg"))
            .label(text.start_thread)
            .on_click(move |_, window, cx| {
                host::start_thread(project.clone(), prompt.clone(), window, cx)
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
            .children(linked.iter().map(|thread| common::thread_link(thread, cx)))
            .child(div().pt_1().child(start)),
        cx,
    );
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
                .child(branches)
                .child(status)
                .when(!entry.labels.is_empty(), |this| {
                    this.child(common::labels(&entry.labels, entry.labels.len(), cx).flex_wrap())
                }),
        )
        .child(threads_section);
    match detail {
        Detail::Loading => {
            body = body.child(common::detail_skeleton(
                "pull-detail-loading",
                text.loading_detail,
                3,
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
        Detail::Loaded(detail) => body = loaded_sections(body, detail, cx),
    }
    common::detail_frame(
        "pull-detail",
        format!("{} #{}", entry.repository, entry.number),
        entry.url.clone(),
        text,
        close,
        body.into_any_element(),
        cx,
    )
}

fn loaded_sections(mut body: Div, detail: &PullRequestDetail, cx: &App) -> Div {
    let text = t(cx);
    let theme = cx.theme();
    if !detail.reviewers.is_empty() {
        body = body.child(common::section(
            text.reviewers,
            div().text_sm().child(
                detail
                    .reviewers
                    .iter()
                    .map(|r| r.login.clone())
                    .collect::<Vec<_>>()
                    .join(", "),
            ),
            cx,
        ));
    }
    let checks: Vec<AnyElement> = detail
        .checks
        .iter()
        .filter(|check| check.placeholder != Some(true))
        .map(|check| {
            let (path, color) = match check.status {
                CheckStatus::Success => ("icons/circle-check.svg", theme.success),
                CheckStatus::Failure | CheckStatus::Cancelled => {
                    ("icons/circle-x.svg", theme.danger)
                }
                CheckStatus::Pending | CheckStatus::ActionRequired => {
                    ("icons/circle-dashed.svg", theme.warning)
                }
                _ => ("icons/circle-slash.svg", theme.muted_foreground),
            };
            h_flex()
                .gap_2()
                .text_sm()
                .child(Icon::empty().path(path).size_3p5().text_color(color))
                .child(div().min_w_0().truncate().child(check.name.clone()))
                .into_any_element()
        })
        .collect();
    body = body.child(common::section(
        text.checks,
        v_flex().gap_1().map(|this| {
            if checks.is_empty() {
                this.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(text.no_checks),
                )
            } else {
                this.children(checks)
            }
        }),
        cx,
    ));
    let description = if detail.body.trim().is_empty() {
        div()
            .text_sm()
            .text_color(theme.muted_foreground)
            .child(text.no_description)
            .into_any_element()
    } else {
        common::markdown(
            format!("pull-body-{}-{}", detail.repository, detail.number),
            &detail.body,
            cx,
        )
    };
    body.child(
        div()
            .pt_3()
            .border_t_1()
            .border_color(theme.border)
            .text_sm()
            .child(description),
    )
}
