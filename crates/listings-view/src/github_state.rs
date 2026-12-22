//! A pull request's or an issue's state as GitHub's own badge, Primer's
//! `StateLabel` at its medium size as on GitHub's pages: a solid pill in the
//! state's color, GitHub's icon and the word on it in white, in light and in
//! dark. T3 Code draws a faint pill with colored text; the user asked for
//! GitHub's.

use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, StyledExt as _, h_flex};
use gpui_kit::*;

use tern_ui::theme::{self, GithubTone};

/// A state GitHub has a badge for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GithubState {
    PullOpen,
    PullDraft,
    PullClosed,
    PullMerged,
    IssueOpen,
    /// Closed as completed, or with no reason given.
    IssueCompleted,
    /// Closed as not planned or as a duplicate.
    IssueNotPlanned,
}

impl GithubState {
    fn tone(self) -> GithubTone {
        match self {
            Self::PullOpen | Self::IssueOpen => GithubTone::Open,
            Self::PullMerged | Self::IssueCompleted => GithubTone::Done,
            Self::PullClosed => GithubTone::Closed,
            Self::PullDraft | Self::IssueNotPlanned => GithubTone::Neutral,
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Self::PullOpen => "octicons/git-pull-request.svg",
            Self::PullDraft => "octicons/git-pull-request-draft.svg",
            Self::PullClosed => "octicons/git-pull-request-closed.svg",
            Self::PullMerged => "octicons/git-merge.svg",
            Self::IssueOpen => "octicons/issue-opened.svg",
            Self::IssueCompleted => "octicons/issue-closed.svg",
            Self::IssueNotPlanned => "octicons/skip.svg",
        }
    }
}

/// The badge of `state`, saying `word`.
pub(crate) fn github_state(state: GithubState, word: impl Into<SharedString>, cx: &App) -> Div {
    let (fill, edge) = theme::github_state(state.tone(), cx.theme().is_dark());
    let ink = theme::github_state_ink();
    h_flex()
        .flex_none()
        .gap(px(4.))
        // GitHub's 8px and 12px, less the edge, which it draws inside them.
        .px(px(11.))
        .py(px(7.))
        .rounded_full()
        .border_1()
        .border_color(edge)
        .bg(fill)
        .text_size(px(14.))
        .line_height(px(16.))
        .font_semibold()
        .text_color(ink)
        .child(
            Icon::empty()
                .path(state.icon())
                .with_size(px(16.))
                .text_color(ink),
        )
        .child(word.into())
}

#[cfg(test)]
mod tests {
    use gpui_kit::AssetSource as _;

    use super::GithubState;
    use tern_ui::assets::AppAssets;

    #[test]
    fn every_state_has_its_icon() {
        for state in [
            GithubState::PullOpen,
            GithubState::PullDraft,
            GithubState::PullClosed,
            GithubState::PullMerged,
            GithubState::IssueOpen,
            GithubState::IssueCompleted,
            GithubState::IssueNotPlanned,
        ] {
            let icon = AppAssets.load(state.icon());
            assert!(matches!(icon, Ok(Some(_))), "{state:?}");
        }
    }
}
