//! What a thread's card says on its lines, apart from how it draws: which items have
//! something to show, where its pin stands and what its pull requests are called.

use tern_protocol::pull_request::ThreadPullRequestLink;
use tern_protocol::shell::ThreadShell;

use crate::row_layout::{Item, RowLayout, RowLines};

/// Which of the items that a thread can be without it has. They decide which lines its
/// card folds away, and so how tall it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shows {
    pub branch: bool,
    pub pull_request: bool,
}

impl Shows {
    /// What `thread` has to show. The branch is that of its folder, which its server
    /// reads.
    pub fn of(thread: &ThreadShell, branch: bool) -> Self {
        Self {
            branch,
            pull_request: linked(&thread.pull_requests).next().is_some(),
        }
    }

    fn has(self, item: Item) -> bool {
        match item {
            Item::Branch => self.branch,
            Item::PullRequest => self.pull_request,
            Item::Spacer => false,
            Item::Title
            | Item::ProjectIcon
            | Item::ProjectName
            | Item::Environment
            | Item::Agents
            | Item::Time => true,
        }
    }

    fn resolve(self, layout: &RowLayout, grouped: bool) -> RowLines {
        layout.row_lines(grouped, |item| self.has(item))
    }

    /// How many lines the card has, in a project group or not.
    pub fn line_count(self, layout: &RowLayout, grouped: bool) -> usize {
        self.resolve(layout, grouped).count()
    }

    /// The lines of the card, top first. A `pinned` thread has its pin after the project's
    /// badge, or else first on the line of the title.
    pub fn lines(self, layout: &RowLayout, grouped: bool, pinned: bool) -> Vec<Line> {
        let lines = self.resolve(layout, grouped);
        let has_badge = lines.shown().any(|line| line.contains(&Item::ProjectIcon));
        let lines = lines.shown().map(|items| Line {
            pin: pinned && !has_badge && items.contains(&Item::Title),
            items: items.to_vec(),
        });
        lines.collect()
    }
}

/// A line of a card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    /// Whether the pin is first on it, before the items.
    pub pin: bool,
    pub items: Vec<Item>,
}

/// Those of `links` that the user did not dismiss.
pub(crate) fn linked(
    links: &[ThreadPullRequestLink],
) -> impl Iterator<Item = &ThreadPullRequestLink> {
    let links = links.iter();
    links.filter(|link| link.source != "stack-dismissed")
}

/// What a card calls the pull requests of `thread`: a lone one by its number, several by
/// how many they are. `None` without any.
pub fn pull_request_label(thread: &ThreadShell) -> Option<String> {
    let mut links = linked(&thread.pull_requests);
    let first = links.next()?;
    Some(match links.count() {
        0 => format!("#{}", first.number),
        others => format!("+{}", others + 1),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::row_layout::Line as Place;

    const NONE: Shows = Shows {
        branch: false,
        pull_request: false,
    };

    fn thread(pull_requests: &[(u64, &str)]) -> ThreadShell {
        let link = |(number, source): &(u64, &str)| ThreadPullRequestLink {
            host: "github.com".into(),
            repository: "example/tern".into(),
            number: *number,
            url: format!("https://github.com/example/tern/pull/{number}"),
            source: (*source).into(),
            linked_at: "2026-12-01T00:00:00.000Z".into(),
            snapshot: None,
        };
        ThreadShell {
            pull_requests: pull_requests.iter().map(link).collect(),
            ..tern_core::testing::thread("a", "project", "Title", "2026-12-01T00:00:00.000Z")
        }
    }

    /// The lines in short: the pin as `*`, then the items.
    fn short(lines: &[Line]) -> Vec<String> {
        let lines = lines.iter().map(|line| {
            let pin = if line.pin { "*" } else { "" };
            format!("{pin}{:?}", line.items)
        });
        lines.collect()
    }

    #[test]
    fn a_lone_pull_request_goes_by_its_number_and_several_by_how_many_they_are() {
        let label = |links: &[(u64, &str)]| pull_request_label(&thread(links));
        assert_eq!(label(&[]), None);
        assert_eq!(label(&[(171, "agent")]).as_deref(), Some("#171"));
        assert_eq!(label(&[(1, "agent"), (2, "user")]).as_deref(), Some("+2"));
        // One that was dismissed neither counts nor shows.
        let dismissed = (3, "stack-dismissed");
        assert_eq!(label(&[dismissed]), None);
        assert_eq!(label(&[dismissed, (4, "agent")]).as_deref(), Some("#4"));
        assert!(!Shows::of(&thread(&[dismissed]), false).pull_request);
        assert!(Shows::of(&thread(&[(4, "agent")]), false).pull_request);
    }

    #[test]
    fn the_pin_follows_the_badge_and_else_opens_the_line_of_the_title() {
        let layout = RowLayout::default();
        let on = |grouped, pinned| short(&NONE.lines(&layout, grouped, pinned));
        // The badge draws it.
        assert!(on(false, true).iter().all(|line| !line.starts_with('*')));
        // A group names the project, so its cards have no badge.
        assert_eq!(
            on(true, true)
                .iter()
                .filter(|line| line.starts_with('*'))
                .count(),
            1
        );
        assert!(
            on(true, true)
                .iter()
                .any(|line| line.starts_with("*[Title"))
        );
        assert!(on(true, false).iter().all(|line| !line.starts_with('*')));

        let mut hidden = RowLayout::default();
        hidden.move_item(Item::ProjectIcon, Place::Hidden);
        let lines = short(&NONE.lines(&hidden, false, true));
        assert!(
            lines.iter().any(|line| line.starts_with("*[Title")),
            "{lines:?}"
        );
    }

    #[test]
    fn a_line_goes_with_the_last_of_what_it_shows() {
        // The bottom line holds the pull requests and the branch alone.
        let mut layout = RowLayout::default();
        layout.move_item(Item::Environment, Place::Hidden);
        layout.move_item(Item::Branch, Place::Bottom);
        let count = |branch, pull_request| {
            let shows = Shows {
                branch,
                pull_request,
            };
            let count = shows.line_count(&layout, false);
            assert_eq!(count, shows.lines(&layout, false, false).len());
            count
        };
        assert_eq!(count(false, false), 2);
        assert_eq!(count(true, false), 3);
        assert_eq!(count(false, true), 3);
        assert_eq!(count(true, true), 3);
    }
}
