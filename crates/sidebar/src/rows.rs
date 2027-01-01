//! The rows of the sidebar's list, across the servers tern follows: each
//! server's entries, under its name while there are several, then the threads
//! the active one found by their messages. `S` names a server.
//!
//! The rows are plain data, and [`change`] says which of them differ, so the
//! rows around those keep their place.

use std::ops::Range;

use tern_core::Shared;
use tern_protocol::ids::ThreadId;

use crate::Entry;
use crate::order::ListRow;

/// One row of the list, apart from how it draws, so a list that did not
/// change keeps its rows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Row<S> {
    /// A server's name, while more than one is followed.
    Server(S),
    /// Why a server lists nothing yet.
    ServerNote(S),
    /// What the server's list holds. `lines` is how many lines a thread's
    /// card shows, which sets its height.
    Entry {
        server: S,
        entry: Entry,
        lines: usize,
    },
    /// The heading over the threads the server found by their messages.
    FoundHeading,
    Found {
        id: ThreadId,
        lines: usize,
    },
}

/// The lists of all servers, and what the one on screen found in its messages.
///
/// Two are equal where each part is the one that was worked out before. So to compare them
/// costs as little as there are servers, however long their lists are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct List<S> {
    /// The server on screen, which searches its messages.
    pub active: Option<S>,
    pub servers: Vec<ServerList<S>>,
    pub found: Shared<Vec<FoundRow>>,
}

/// The list of one server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerList<S> {
    pub server: S,
    /// Whether its name is over it.
    pub named: bool,
    /// Whether a note says there why it may be missing something.
    pub noted: bool,
    pub rows: Shared<Vec<ListRow>>,
}

/// A thread that was found by its messages, and how many lines its card has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundRow {
    pub id: ThreadId,
    pub lines: usize,
}

impl<S> Default for List<S> {
    fn default() -> Self {
        Self {
            active: None,
            servers: Vec::new(),
            found: Shared::default(),
        }
    }
}

impl<S: Clone> ServerList<S> {
    /// Its name shows while there are `several`. With one server, the footer already says
    /// how its connection is, so nothing is noted either.
    pub fn new(server: &S, several: bool, is_whole: bool, rows: Shared<Vec<ListRow>>) -> Self {
        Self {
            server: server.clone(),
            named: several,
            noted: several && !is_whole,
            rows,
        }
    }
}

impl<S: Clone> List<S> {
    /// The rows to draw, top first.
    pub fn rows(&self) -> Vec<Row<S>> {
        let Self {
            active: _,
            servers,
            found,
        } = self;
        let mut rows = Vec::new();
        for list in servers {
            let server = || list.server.clone();
            rows.extend(list.named.then(|| Row::Server(server())));
            rows.extend(list.noted.then(|| Row::ServerNote(server())));
            rows.extend(list.rows.iter().map(|ListRow { entry, lines }| Row::Entry {
                server: server(),
                entry: entry.clone(),
                lines: *lines,
            }));
        }
        if !found.is_empty() {
            rows.push(Row::FoundHeading);
            rows.extend(found.iter().map(|FoundRow { id, lines }| Row::Found {
                id: id.clone(),
                lines: *lines,
            }));
        }
        rows
    }
}

/// Whether a search for `query` left `rows` without a thread.
pub fn none_match<S>(rows: &[Row<S>], query: &str) -> bool {
    let thread = |row: &Row<S>| {
        matches!(
            row,
            Row::Found { .. }
                | Row::Entry {
                    entry: Entry::Working(_) | Entry::Thread { .. },
                    ..
                }
        )
    };
    !query.trim().is_empty() && !rows.iter().any(thread)
}

/// Whether one of `rows` is a card of `thread` on the server `active`, the one
/// that found the threads listed for their messages. A thread the search or a
/// folded group leaves out has none.
pub fn lists<S: PartialEq>(rows: &[Row<S>], active: &S, thread: &ThreadId) -> bool {
    rows.iter().any(|row| match row {
        Row::Entry { server, entry, .. } => {
            server == active
                && matches!(
                    entry,
                    Entry::Working(id) | Entry::Thread { id, .. } if id == thread
                )
        }
        Row::Found { id, .. } => id == thread,
        Row::Server(_) | Row::ServerNote(_) | Row::FoundHeading => false,
    })
}

/// The part of a list that differs from what it was.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    /// The rows that went.
    pub old: Range<usize>,
    /// How many came in their place.
    pub new: usize,
}

/// What turns the rows `old` into `new`, or `None` when they are the same.
pub fn change<T: PartialEq>(old: &[T], new: &[T]) -> Option<Change> {
    let prefix = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    if prefix == old.len() && old.len() == new.len() {
        return None;
    }
    let rest = old.len().min(new.len()) - prefix;
    let suffix = old
        .iter()
        .rev()
        .zip(new.iter().rev())
        .take(rest)
        .take_while(|(a, b)| a == b)
        .count();
    Some(Change {
        old: prefix..old.len() - suffix,
        new: new.len() - prefix - suffix,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Group, Heading};
    use tern_protocol::ids::ProjectId;

    /// The rows in short: a server, its note, a heading or a thread with the
    /// lines of its card.
    fn short(rows: &[Row<&str>]) -> Vec<String> {
        rows.iter()
            .map(|row| match row {
                Row::Server(server) => format!("server {server}"),
                Row::ServerNote(server) => format!("note {server}"),
                Row::Entry { entry, lines, .. } => match entry {
                    Entry::Working(id) | Entry::Thread { id, .. } => format!("{id} {lines}"),
                    Entry::Group(group) => format!("group {}", group.title),
                    Entry::Heading(Heading::Settled { open, .. }) => format!("settled {open}"),
                    Entry::Heading(_) => "heading".into(),
                },
                Row::FoundHeading => "found".into(),
                Row::Found { id, lines } => format!("found {id} {lines}"),
            })
            .collect()
    }

    /// The list of a server with a group of these threads, whose cards have two lines.
    fn list(
        server: &'static str,
        several: bool,
        is_whole: bool,
        threads: &[&str],
    ) -> ServerList<&'static str> {
        let group = Entry::Group(Group {
            key: "folder:/project".into(),
            project: ProjectId("project".into()),
            title: "Project".into(),
            count: threads.len(),
            collapsed: false,
        });
        let threads = threads.iter().map(|id| ListRow {
            entry: Entry::Thread {
                id: ThreadId((*id).into()),
                grouped: true,
            },
            lines: 2,
        });
        let rows = [ListRow {
            entry: group,
            lines: 0,
        }];
        let rows = Shared::new(rows.into_iter().chain(threads).collect());
        ServerList::new(&server, several, is_whole, rows)
    }

    fn lists_of(servers: Vec<ServerList<&'static str>>, found: &[&str]) -> List<&'static str> {
        let found = found.iter().map(|id| FoundRow {
            id: ThreadId((*id).into()),
            lines: 3,
        });
        List {
            active: Some("two"),
            servers,
            found: Shared::new(found.collect()),
        }
    }

    #[test]
    fn servers_show_their_names_only_when_there_are_several() {
        // The footer says how a lone server's connection is.
        let alone = lists_of(vec![list("one", false, false, &["a"])], &[]);
        assert_eq!(short(&alone.rows()), ["group Project", "a 2"]);

        let several = vec![
            list("one", true, true, &["a"]),
            list("two", true, false, &[]),
        ];
        assert_eq!(
            short(&lists_of(several, &[]).rows()),
            [
                "server one",
                "group Project",
                "a 2",
                "server two",
                "note two",
                "group Project",
            ]
        );
    }

    #[test]
    fn threads_found_by_their_messages_close_the_list() {
        let servers = vec![
            list("one", true, true, &["a"]),
            list("two", true, true, &[]),
        ];
        let rows = lists_of(servers, &["b"]).rows();
        assert_eq!(
            short(&rows[3..]),
            ["server two", "group Project", "found", "found b 3"][..]
        );
        // The server on screen found it.
        let b = ThreadId("b".into());
        assert!(lists(&rows, &"two", &b));
        assert!(!lists(&rows[..5], &"two", &b));
        assert!(lists(&rows, &"one", &ThreadId("a".into())));
        assert!(!lists(&rows, &"two", &ThreadId("a".into())));
        assert!(!none_match(&rows, "words"));
        assert!(!none_match(&rows[3..], "words"));
        assert!(none_match(&rows[3..5], "words"));
        assert!(!none_match(&rows[3..5], " "));
    }

    #[test]
    fn a_list_is_the_same_while_each_part_is_the_one_from_before() {
        let servers = vec![list("one", true, true, &["a"])];
        let first = lists_of(servers, &[]);
        assert_eq!(first, first.clone());
        // Also one with the same rows is another, as no one compares those.
        let again = list("one", true, true, &["a"]);
        let second = List {
            servers: vec![again],
            ..first.clone()
        };
        assert_ne!(first, second);
        assert_eq!(change(&first.rows(), &second.rows()), None);
    }

    #[test]
    fn a_change_covers_only_the_rows_that_differ() {
        let change = |old: &str, new: &str| {
            let rows = |rows: &str| rows.chars().collect::<Vec<_>>();
            super::change(&rows(old), &rows(new)).map(|change| (change.old, change.new))
        };
        assert_eq!(change("abc", "abc"), None);
        assert_eq!(change("", ""), None);
        assert_eq!(change("", "ab"), Some((0..0, 2)));
        assert_eq!(change("abc", "axc"), Some((1..2, 1)));
        assert_eq!(change("abc", "abxc"), Some((2..2, 1)));
        assert_eq!(change("abc", "ac"), Some((1..2, 0)));
        // A repeated row is counted from one end only.
        assert_eq!(change("aa", "aaa"), Some((2..2, 1)));
        assert_eq!(change("aaa", "aa"), Some((2..3, 0)));
    }
}
