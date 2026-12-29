//! How a row marks where a pull request or an issue stands, as upstream's
//! `PullRequestStateGlyph`, `PullRequestConflictGlyph` and `IssueStateGlyph`:
//! GitHub's icons in the state's color. A linked thread's agent state is
//! tern's own mark beside them.

use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_listings::agent::AgentState;
use tern_protocol::issue_list::IssueStateCategory;
use tern_protocol::pull_request::{ChecksState, PullRequestState, ReviewDecision};
use tern_protocol::pull_request_list::Mergeability;
use tern_ui::look::Spinner;

use crate::github_state::{GithubState, github_state};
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

/// A pull request's state as GitHub's badge, for the detail.
pub(crate) fn pull_badge(
    state: PullRequestState,
    draft: bool,
    text: &'static Text,
    cx: &App,
) -> Div {
    let (state, word) = match state {
        PullRequestState::Merged => (GithubState::PullMerged, text.merged),
        PullRequestState::Closed => (GithubState::PullClosed, text.closed),
        PullRequestState::Open | PullRequestState::Unknown if draft => {
            (GithubState::PullDraft, text.draft)
        }
        PullRequestState::Open | PullRequestState::Unknown => (GithubState::PullOpen, text.open),
    };
    github_state(state, word, cx)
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
    let (state, word) = match (category, reason) {
        (IssueStateCategory::Open, _) => (GithubState::IssueOpen, text.open),
        (IssueStateCategory::Closed, Some("completed") | None) => {
            (GithubState::IssueCompleted, text.closed)
        }
        (IssueStateCategory::Closed, Some(_)) => (GithubState::IssueNotPlanned, text.closed),
    };
    github_state(state, word, cx)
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

/// A linked thread's agent state: a 12px icon
/// and a short word in the state's color. Working spins in `info`, needs
/// input and a usage limit are `warning`, a failed run `danger`.
pub(crate) fn agent(state: AgentState, text: &'static Text, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let (word, color) = match state {
        AgentState::NeedsInput => (text.agent_needs_input, theme.warning),
        AgentState::Failed => (text.agent_failed, theme.danger),
        AgentState::UsageLimit => (text.agent_usage_limit, theme.warning),
        AgentState::Working => (text.agent_working, theme.info),
    };
    let icon = |path: &'static str| {
        Icon::empty()
            .path(path)
            .size_3()
            .text_color(color)
            .into_any_element()
    };
    let glyph = match state {
        AgentState::NeedsInput => icon("icons/message-circle-question-mark.svg"),
        AgentState::Failed => icon("icons/circle-alert.svg"),
        AgentState::UsageLimit => icon("icons/gauge.svg"),
        AgentState::Working => Spinner::new()
            .with_size(px(12.))
            .color(color)
            .into_any_element(),
    };
    h_flex()
        .debug_selector(|| format!("listing-agent-{state:?}"))
        .flex_none()
        // Set apart from the review's word after it, which can share its
        // color.
        .mr_1()
        .gap_1()
        .text_size(px(11.))
        .text_color(color)
        .child(glyph)
        .child(word)
        .into_any_element()
}
