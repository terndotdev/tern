//! How a row marks where a pull request or an issue stands, as upstream's
//! `PullRequestStateGlyph`, `PullRequestConflictGlyph` and `IssueStateGlyph`:
//! GitHub's icons in the state's color.

use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_protocol::issue_list::IssueStateCategory;
use tern_protocol::pull_request::{ChecksState, PullRequestState, ReviewDecision};
use tern_protocol::pull_request_list::Mergeability;

use crate::text::Text;

/// A pull request's state icon and color: open in `success`, a draft
/// muted, closed in `danger` and merged in `magenta`, as GitHub draws them.
pub(crate) fn pull_icon(state: PullRequestState, draft: bool, cx: &App) -> (&'static str, Hsla) {
    let theme = cx.theme();
    match state {
        PullRequestState::Merged => ("icons/git-merge.svg", theme.magenta),
        PullRequestState::Closed => ("icons/git-pull-request-closed.svg", theme.danger),
        PullRequestState::Open | PullRequestState::Unknown if draft => {
            ("icons/git-pull-request-draft.svg", theme.muted_foreground)
        }
        PullRequestState::Open | PullRequestState::Unknown => {
            ("icons/git-pull-request.svg", theme.success)
        }
    }
}

/// A row's state glyph, with a `danger` dot at its corner when an open pull
/// request conflicts with its base.
pub(crate) fn pull_state(
    state: PullRequestState,
    draft: bool,
    mergeability: Mergeability,
    cx: &App,
) -> AnyElement {
    let (path, color) = pull_icon(state, draft, cx);
    let conflict = state == PullRequestState::Open && mergeability == Mergeability::Conflicting;
    let theme = cx.theme();
    div()
        .relative()
        .size(px(16.))
        .flex_none()
        .child(Icon::empty().path(path).size(px(16.)).text_color(color))
        .when(conflict, |this| {
            this.child(
                div()
                    .absolute()
                    .right(px(-2.))
                    .bottom(px(-2.))
                    .size(px(7.))
                    .rounded_full()
                    .border_1()
                    .border_color(theme.background)
                    .bg(theme.danger),
            )
        })
        .into_any_element()
}

/// A pull request's state as a word in its color, for the detail.
pub(crate) fn pull_badge(
    state: PullRequestState,
    draft: bool,
    text: &'static Text,
    cx: &App,
) -> Div {
    let (path, color) = pull_icon(state, draft, cx);
    let word = match state {
        PullRequestState::Merged => text.merged,
        PullRequestState::Closed => text.closed,
        PullRequestState::Open | PullRequestState::Unknown if draft => text.draft,
        PullRequestState::Open | PullRequestState::Unknown => text.open,
    };
    badge(path, word, color, cx)
}

/// An issue's state icon and color: open in `success`, closed as completed
/// in `magenta` and closed otherwise muted, as GitHub draws them.
pub(crate) fn issue_icon(
    category: IssueStateCategory,
    reason: Option<&str>,
    cx: &App,
) -> (&'static str, Hsla) {
    let theme = cx.theme();
    match (category, reason) {
        (IssueStateCategory::Open, _) => ("icons/circle-dot.svg", theme.success),
        (IssueStateCategory::Closed, Some("completed") | None) => {
            ("icons/circle-check.svg", theme.magenta)
        }
        (IssueStateCategory::Closed, Some(_)) => ("icons/circle-slash.svg", theme.muted_foreground),
    }
}

/// A row's issue state glyph.
pub(crate) fn issue_state(
    category: IssueStateCategory,
    reason: Option<&str>,
    cx: &App,
) -> AnyElement {
    let (path, color) = issue_icon(category, reason, cx);
    Icon::empty()
        .path(path)
        .size(px(16.))
        .flex_none()
        .text_color(color)
        .into_any_element()
}

/// An issue's state as a word in its color, for the detail.
pub(crate) fn issue_badge(
    category: IssueStateCategory,
    reason: Option<&str>,
    text: &'static Text,
    cx: &App,
) -> Div {
    let (path, color) = issue_icon(category, reason, cx);
    let word = match category {
        IssueStateCategory::Open => text.open,
        IssueStateCategory::Closed => text.closed,
    };
    badge(path, word, color, cx)
}

fn badge(path: &'static str, word: &'static str, color: Hsla, cx: &App) -> Div {
    h_flex()
        .flex_none()
        .gap_1()
        .px_2()
        .py_0p5()
        .rounded_full()
        .bg(color.opacity(0.12))
        .text_xs()
        .font_medium()
        .text_color(color)
        .child(Icon::empty().path(path).size_3p5().text_color(color))
        .child(word)
        .rounded(cx.theme().radius_lg)
}

/// The checks' mark: a `success` check, a `danger` x, or a `warning` dashed
/// circle while they run.
pub(crate) fn checks(state: ChecksState, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let (path, color) = match state {
        ChecksState::Passing => ("icons/circle-check.svg", theme.success),
        ChecksState::Failing => ("icons/circle-x.svg", theme.danger),
        ChecksState::Pending => ("icons/circle-dashed.svg", theme.warning),
        ChecksState::Unknown => ("icons/circle-dashed.svg", theme.muted_foreground),
    };
    Icon::empty()
        .path(path)
        .size_3p5()
        .flex_none()
        .text_color(color)
        .into_any_element()
}

/// A review decision in its color, as a short word, when it says anything.
pub(crate) fn review(
    decision: ReviewDecision,
    text: &'static Text,
    cx: &App,
) -> Option<AnyElement> {
    let theme = cx.theme();
    let (word, color) = match decision {
        ReviewDecision::Approved => (text.approved, theme.success),
        ReviewDecision::ChangesRequested => (text.changes_requested, theme.danger),
        ReviewDecision::ReviewRequired | ReviewDecision::Unknown => return None,
    };
    Some(
        div()
            .flex_none()
            .text_size(px(11.))
            .text_color(color)
            .child(word)
            .into_any_element(),
    )
}
