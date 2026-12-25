//! The rows of the sidebar's list, across the servers tern follows: each
//! server's entries, under its name while there are several, then the threads
//! the active one found by their messages. `S` names a server.
//!
//! The rows are plain data, worked out again only when their [`Key`] changes,
//! and [`change`] says which of them differ, so the rows around those keep
//! their place.

use std::collections::BTreeSet;
use std::ops::Range;

use jiff::Timestamp;
use tern_core::Shell;
use tern_core::shell::Shelves;
use tern_protocol::ids::ThreadId;
use tern_protocol::shell::ThreadShell;

use crate::{Entry, ShellSidebar as _, SidebarSettings, View};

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

/// What the rows depend on.
#[derive(Debug, Clone, PartialEq)]
pub struct Key<S> {
    /// Counts the servers' news.
    pub epoch: u64,
    pub active: Option<S>,
    pub query: String,
    /// The shelves the user opened.
    pub shelves: Shelves,
    pub settings: SidebarSettings,
    /// The keys of the groups the user folded.
    pub collapsed: BTreeSet<String>,
    /// The threads of the active server found by their messages.
    pub found: Vec<ThreadId>,
    /// The minute, for snoozes that end.
    pub minute: i64,
}

/// A server to list.
#[derive(Debug, Clone, Copy)]
pub struct Listed<'a, S> {
    pub server: &'a S,
    pub origin: &'a str,
    pub shell: &'a Shell,
    pub connected: bool,
}

/// The shelves the list opens: those the user opened, or every one while
/// searching, since their threads stay searchable.
pub fn shelves_shown(opened: Shelves, query: &str) -> Shelves {
    if query.trim().is_empty() {
        opened
    } else {
        Shelves {
            snoozed: true,
            settled: true,
        }
    }
}

impl<S: Clone + PartialEq> Key<S> {
    /// The rows of `servers` at `now`. `lines` is how many lines the card of
    /// a server's thread shows, in a group or not.
    pub fn rows(
        &self,
        servers: &[Listed<'_, S>],
        now: Timestamp,
        lines: impl Fn(&S, &ThreadShell, bool) -> usize,
    ) -> Vec<Row<S>> {
        let shelves = shelves_shown(self.shelves, &self.query);
        let several = servers.len() > 1;
        let mut rows = Vec::new();
        for listed in servers {
            let (server, shell) = (listed.server, listed.shell);
            if several {
                rows.push(Row::Server(server.clone()));
            }
            // With one server, the footer already says how its connection is.
            if several && !(listed.connected && shell.synchronized) {
                rows.push(Row::ServerNote(server.clone()));
            }
            let listing = shell.sidebar(&View {
                origin: listed.origin,
                settings: &self.settings,
                query: &self.query,
                shelves,
                collapsed: &self.collapsed,
                now,
            });
            let lines = |id: &ThreadId, grouped| {
                thread(shell, id).map_or(0, |thread| lines(server, thread, grouped))
            };
            rows.extend(listing.entries.into_iter().map(|entry| {
                let lines = match &entry {
                    Entry::Working(id) => lines(id, false),
                    Entry::Thread { id, grouped } => lines(id, *grouped),
                    Entry::Heading(_) | Entry::Group(_) => 0,
                };
                Row::Entry {
                    server: server.clone(),
                    entry,
                    lines,
                }
            }));
        }
        if !self.found.is_empty() {
            let active = servers
                .iter()
                .find(|listed| Some(listed.server) == self.active.as_ref());
            rows.push(Row::FoundHeading);
            rows.extend(self.found.iter().map(|id| {
                Row::Found {
                    id: id.clone(),
                    lines: active
                        .and_then(|active| Some((active.server, thread(active.shell, id)?)))
                        .map_or(0, |(server, thread)| lines(server, thread, false)),
                }
            }));
        }
        rows
    }
}

fn thread<'a>(shell: &'a Shell, id: &ThreadId) -> Option<&'a ThreadShell> {
    shell.threads.iter().find(|thread| &thread.id == id)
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
    use crate::{Heading, groups};
    use tern_protocol::ids::ProjectId;
    use tern_protocol::shell::ProjectShell;

    const NOW: &str = "2026-12-01T00:00:00Z";

    fn shell(threads: &[&str]) -> Shell {
        let project = ProjectShell {
            id: ProjectId("project".into()),
            title: "Project".into(),
            workspace_root: "/project".into(),
            created_at: NOW.into(),
            updated_at: NOW.into(),
            archived_at: None,
            default_model_selection: None,
            default_thread_env_mode: None,
            fallback_model_selection: None,
            default_runtime_mode: None,
            repository_identity: None,
        };
        Shell {
            projects: vec![project],
            threads: threads
                .iter()
                .map(|id| tern_core::testing::thread(id, "project", id, NOW))
                .collect(),
            synchronized: true,
            ..Shell::default()
        }
    }

    fn key(active: &'static str, query: &str) -> Key<&'static str> {
        Key {
            epoch: 0,
            active: Some(active),
            query: query.into(),
            shelves: Shelves::default(),
            settings: SidebarSettings::default(),
            collapsed: BTreeSet::new(),
            found: Vec::new(),
            minute: 0,
        }
    }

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

    fn listed<'a>(
        server: &'a &'static str,
        shell: &'a Shell,
        connected: bool,
    ) -> Listed<'a, &'static str> {
        Listed {
            origin: server,
            server,
            shell,
            connected,
        }
    }

    #[test]
    fn servers_show_their_names_only_when_there_are_several() {
        let (one, two) = (shell(&["a"]), shell(&["b"]));
        let mut loading = shell(&[]);
        loading.synchronized = false;
        let now = NOW.parse().unwrap();
        // How a card's lines are asked for: by its server, in a group.
        let lines = |server: &&str, _: &ThreadShell, grouped: bool| server.len() + grouped as usize;

        // The footer says how a lone server's connection is.
        let alone = key("one", "").rows(&[listed(&"one", &one, false)], now, lines);
        assert_eq!(short(&alone), ["group Project", "a 4", "settled false"]);

        let several = key("one", "").rows(
            &[
                listed(&"one", &one, true),
                listed(&"second", &two, false),
                listed(&"third", &loading, true),
            ],
            now,
            lines,
        );
        assert_eq!(
            short(&several),
            [
                "server one",
                "group Project",
                "a 4",
                "settled false",
                "server second",
                "note second",
                "group Project",
                "b 7",
                "settled false",
                "server third",
                "note third",
                "group Project",
                "settled false",
            ]
        );
    }

    #[test]
    fn threads_found_by_their_messages_close_the_list() {
        let (one, two) = (shell(&["a"]), shell(&["b"]));
        let mut key = key("two", "words");
        key.found = vec![ThreadId("b".into()), ThreadId("gone".into())];
        let servers = [listed(&"one", &one, true), listed(&"two", &two, true)];
        let rows = key.rows(&servers, NOW.parse().unwrap(), |_, _, _| 2);
        // The active server found them, and one it no longer lists stays
        // without a card until the next search.
        assert_eq!(
            short(&rows),
            [
                "server one",
                "server two",
                "found",
                "found b 2",
                "found gone 0"
            ]
        );
        assert!(!none_match(&rows, "words"));
        assert!(none_match(&rows[..2], "words"));
        assert!(!none_match(&rows[..2], " "));
        assert!(lists(&rows, &"two", &ThreadId("b".into())));
        assert!(!lists(&rows[..2], &"two", &ThreadId("b".into())));
    }

    #[test]
    fn a_folded_group_keeps_its_header() {
        let shell = shell(&["a"]);
        let mut key = key("one", "");
        let a = ThreadId("a".into());
        let open = key.rows(
            &[listed(&"one", &shell, true)],
            NOW.parse().unwrap(),
            |_, _, _| 1,
        );
        assert!(lists(&open, &"one", &a));
        assert!(!lists(&open, &"two", &a));
        key.collapsed = [groups::group_projects(&shell.projects, &key.settings)[0]
            .key
            .clone()]
        .into();
        let rows = key.rows(
            &[listed(&"one", &shell, true)],
            NOW.parse().unwrap(),
            |_, _, _| 1,
        );
        assert_eq!(short(&rows), ["group Project", "settled false"]);
        assert!(!lists(&rows, &"one", &a));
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
