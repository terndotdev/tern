//! The marks the work board's rows share: a state's icon and color, a
//! label's chip, a pull request's number with its checks' state, and the
//! checks' and review's words.

use gpui_kit::component::*;
use gpui_kit::*;
use tern_protocol::pull_request::{ChecksState, PullRequestState, ReviewDecision};
use tern_protocol::work_board::IssueLabel;
use tern_ui::github_label::github_label;
use tern_ui::look::Spinner;
use tern_work_board::work::{PullRequestMark, WorkState};

use crate::text::Text;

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

/// The color a state shows in.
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

/// A label as GitHub draws it, a pill in its own color
/// (`tern_ui::github_label`), where upstream draws its label badge.
pub(crate) fn chip(label: &IssueLabel, cx: &App) -> AnyElement {
    github_label(label.name.clone(), label.color.as_deref(), cx)
        .max_w(px(120.))
        .into_any_element()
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
        PullRequestState::Open | PullRequestState::Unknown => {
            // A thread's link the server has not read yet has its checks
            // just started.
            checks_state(mark.checks.unwrap_or(ChecksState::Pending), text, cx)
        }
    }
}

/// The icon, color and words of an open pull request's checks.
pub(crate) fn checks_state(
    state: ChecksState,
    text: &'static Text,
    cx: &App,
) -> (&'static str, Hsla, &'static str) {
    let theme = cx.theme();
    match state {
        ChecksState::Pending => (
            "icons/circle-dashed.svg",
            theme.warning,
            text.checks_pending,
        ),
        ChecksState::Passing => ("icons/check.svg", theme.success, text.checks_passing),
        ChecksState::Failing => ("icons/x.svg", theme.danger, text.checks_failing),
        ChecksState::Unknown => (
            "icons/circle-dashed.svg",
            theme.muted_foreground,
            text.no_checks,
        ),
    }
}

/// The words and color of a pull request's review, `None` for a review
/// GitHub does not name.
pub(crate) fn review(
    decision: ReviewDecision,
    text: &'static Text,
    cx: &App,
) -> Option<(&'static str, Hsla)> {
    let theme = cx.theme();
    match decision {
        ReviewDecision::Approved => Some((text.approved, theme.success)),
        ReviewDecision::ChangesRequested => Some((text.changes_requested, theme.danger)),
        ReviewDecision::ReviewRequired => Some((text.review_required, theme.muted_foreground)),
        ReviewDecision::Unknown => None,
    }
}
