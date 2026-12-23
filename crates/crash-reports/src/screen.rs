//! What the window shows, in counts and kinds only, and what the user last
//! did there, told from one screen to the next. Neither names a thread, a
//! project or a file.

use serde::{Deserialize, Serialize};

/// What shows in the window's main area.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Page {
    Conversation,
    /// No thread is open: a new one's composer, or nothing yet.
    NoThread,
    Archive,
    PullRequests,
    Issues,
    Workflows,
    Usage,
    Settings,
}

impl Page {
    /// The page in a sentence, as a report writes it.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Conversation => "the conversation",
            Self::NoThread => "no thread",
            Self::Archive => "the archive",
            Self::PullRequests => "the pull requests",
            Self::Issues => "the issues",
            Self::Workflows => "the workflows",
            Self::Usage => "the Usage page",
            Self::Settings => "the settings",
        }
    }
}

/// The window as it is now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Screen {
    pub page: Page,
    /// Which thread is open. It only tells one thread from the next here and
    /// is never written down.
    pub thread: Option<String>,
    /// How many threads the servers list.
    pub threads: usize,
    /// How many tabs the panels hold, those of the threads off screen too.
    pub tabs: usize,
}

/// What the user did, as the change from one screen to the next shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Action {
    WentTo(Page),
    OpenedThread,
    OpenedTab,
    ClosedTab,
}

impl Action {
    pub(crate) fn between(before: &Screen, now: &Screen) -> Option<Self> {
        if before.page != now.page {
            Some(Self::WentTo(now.page))
        } else if before.thread != now.thread {
            Some(Self::OpenedThread)
        } else if before.tabs != now.tabs {
            Some(if before.tabs < now.tabs {
                Self::OpenedTab
            } else {
                Self::ClosedTab
            })
        } else {
            None
        }
    }

    pub(crate) fn sentence(self) -> String {
        match self {
            Self::WentTo(page) => format!("went to {}", page.name()),
            Self::OpenedThread => "opened another thread".into(),
            Self::OpenedTab => "opened a panel tab".into(),
            Self::ClosedTab => "closed a panel tab".into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_of_the_screen_says_what_the_user_did() {
        let thread = |id: &str, tabs| Screen {
            page: Page::Conversation,
            thread: Some(id.into()),
            threads: 4,
            tabs,
        };
        let settings = Screen {
            page: Page::Settings,
            ..thread("a", 1)
        };
        let between = |before: &Screen, now: &Screen| Action::between(before, now);
        let a = thread("a", 1);
        assert_eq!(between(&a, &settings), Some(Action::WentTo(Page::Settings)));
        assert_eq!(between(&a, &thread("b", 1)), Some(Action::OpenedThread));
        assert_eq!(between(&a, &thread("a", 2)), Some(Action::OpenedTab));
        assert_eq!(between(&a, &thread("a", 0)), Some(Action::ClosedTab));
        // A thread another client started is not the user's doing here.
        let more = Screen {
            threads: 5,
            ..a.clone()
        };
        assert_eq!(between(&a, &more), None);
    }
}
