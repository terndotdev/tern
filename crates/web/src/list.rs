//! The thread list in the shapes that cross. What is listed and what each card says,
//! `tern_state` and `tern_sidebar` decide, as for the desktop's window.

use std::collections::HashMap;

use jiff::Timestamp;
use tern_connections::servers::ServerKey;
use tern_core::is_settled;
use tern_l10n::Locale;
use tern_protocol::ids::ThreadId;
use tern_providers::provider_settings::Service;
use tern_sidebar::badge::{self, SHADES};
use tern_sidebar::row_layout::Item;
use tern_sidebar::rows;
use tern_sidebar::shown::{ShownThread, When};
use tern_sidebar::status;
use tern_sidebar::text::{Text, text};
use tern_sidebar::{Entry, Heading};
use tern_state::{Server, State};

use crate::wire::{
    self, Badge, Card, Line, Mark, Opened, Placed, Row, Said, Shelf, Splice, Status, Words,
};

/// The rows of `list`, and whether the search left no thread among them. The page follows one
/// server, so no row names it.
pub fn rows(list: &rows::List<ServerKey>, state: &State) -> (Vec<Row>, bool) {
    let server = state.servers().active();
    let rows = list.rows();
    let none_match = rows::none_match(&rows, state.sidebar_query());
    let rows = rows.into_iter().filter_map(|row| match row {
        rows::Row::Server(_) | rows::Row::ServerNote(_) => None,
        rows::Row::FoundHeading => Some(Row::Found),
        rows::Row::Found { id, lines } => Some(thread(id, false, false, lines)),
        rows::Row::Entry { entry, lines, .. } => Some(match entry {
            Entry::Working(id) => thread(id, false, true, lines),
            Entry::Thread { id, grouped } => thread(id, grouped, false, lines),
            Entry::Heading(heading) => shelf(heading),
            Entry::Group(group) => Row::Group {
                badge: group_badge(server, &group),
                group: group.key,
                title: group.title,
                count: group.count,
                open: !group.collapsed,
            },
        }),
    });
    (rows.collect(), none_match)
}

fn thread(id: ThreadId, grouped: bool, working: bool, lines: usize) -> Row {
    Row::Thread {
        thread: id.0,
        grouped,
        working,
        lines,
    }
}

fn shelf(heading: Heading) -> Row {
    let (shelf, count, open) = match heading {
        Heading::Pinned => return Row::Pinned,
        Heading::Snoozed { count, open } => (Shelf::Snoozed, count, open),
        Heading::Settled { count, open } => (Shelf::Settled, count, open),
    };
    Row::Shelf { shelf, count, open }
}

fn group_badge(server: Option<&Server>, group: &tern_sidebar::Group) -> Badge {
    let project = server.and_then(|server| server.project(&group.project).zip(Some(server)));
    let none = project.is_some_and(|(project, server)| server.is_no_project(project));
    drawn_badge(if none {
        badge::Badge::NoProject
    } else {
        badge::Badge::Project(&group.title)
    })
}

fn drawn_badge(badge: badge::Badge<'_>) -> Badge {
    match badge {
        badge::Badge::NoProject => Badge::NoProject,
        badge::Badge::Project(name) => {
            let (light, dark) = SHADES[badge::color(name)];
            Badge::Project {
                text: badge::monogram(name),
                light: format!("#{light:06x}"),
                dark: format!("#{dark:06x}"),
            }
        }
    }
}

/// What the card of `row` says at `now`, if it is a thread's that is still there.
pub fn card(state: &State, row: &Row, now: Timestamp) -> Option<Card> {
    let Row::Thread {
        thread, grouped, ..
    } = row
    else {
        return None;
    };
    let id = ThreadId(thread.clone());
    let servers = state.servers();
    let (key, server) = servers.active_key().zip(servers.active())?;
    let shown = state.sidebar_card(key, &id, *grouped)?;
    let t = text(state.locale());
    let lines = shown.lines.iter().map(|line| Line {
        pin: line.pin,
        items: line
            .items
            .iter()
            .filter_map(|item| piece(*item, &shown, now, t))
            .collect(),
    });
    Some(Card {
        lines: lines.collect(),
        thread: id.0.clone(),
        selected: shown.selected,
        pinned: shown.pinned,
        settled: server.thread(&id).is_some_and(is_settled),
        title: shown.title,
    })
}

/// What the top bar says of the thread on screen at `now`, once the server lists it.
pub fn opened(state: &State, now: Timestamp) -> Option<Opened> {
    let key = state.servers().active_key()?;
    let shown = state.sidebar_card(key, state.selected()?, false)?;
    Some(Opened {
        status: said(shown.when, now, text(state.locale())),
        badge: drawn_badge(shown.badge()),
        title: shown.title,
        project: shown.project,
    })
}

/// `None` where a card has nothing to show for it.
fn piece(item: Item, shown: &ShownThread, now: Timestamp, t: &Text) -> Option<wire::Item> {
    Some(match item {
        Item::Title => wire::Item::Title,
        Item::ProjectIcon => wire::Item::ProjectIcon {
            badge: drawn_badge(shown.badge()),
            pin: shown.pinned,
        },
        Item::ProjectName => wire::Item::ProjectName {
            name: shown.project.clone(),
        },
        Item::Environment => wire::Item::Environment {
            name: shown.machine.clone(),
        },
        Item::Branch => wire::Item::Branch {
            name: shown.branch.as_ref()?.words(t),
        },
        Item::PullRequest => wire::Item::PullRequests {
            label: shown.pull_request.clone()?,
        },
        Item::Agents => wire::Item::Agent {
            mark: match shown.driver.as_deref().and_then(Service::of_driver) {
                Some(Service::Codex) => Mark::Codex,
                Some(Service::Claude) => Mark::Claude,
                Some(Service::Google) => Mark::Google,
                None => Mark::Other,
            },
        },
        Item::Time => match said(shown.when, now, t) {
            Some(said) => wire::Item::Status { said },
            None => wire::Item::Ago {
                words: shown.when.words(now, t),
            },
        },
        Item::Spacer => wire::Item::Spacer,
    })
}

/// The status of a thread that has one.
fn said(when: When, now: Timestamp, t: &Text) -> Option<Said> {
    let When::Status(status) = when else {
        return None;
    };
    let status = match status {
        status::Status::Working(_) => Status::Working,
        status::Status::Approval => Status::Approval,
        status::Status::Input => Status::Input,
        status::Status::SettingUp => Status::SettingUp,
        status::Status::Waiting => Status::Waiting,
        status::Status::Limited => Status::Limited,
        status::Status::Failed => Status::Failed,
        status::Status::Done => Status::Done,
    };
    Some(Said {
        status,
        words: when.words(now, t),
    })
}

/// The words of the sidebar that do not go with a row.
pub fn words(locale: Locale) -> Words {
    let t = text(locale);
    Words {
        threads: t.threads.into(),
        toggle_sidebar: t.toggle_sidebar.into(),
        search: t.search_placeholder.into(),
        no_match: t.no_thread_matches.into(),
        pinned: t.pinned.into(),
        snoozed: t.snoozed.into(),
        settled: t.settled.into(),
        in_messages: t.in_messages.into(),
    }
}

/// What makes `old` into `new`, if they differ. A row that only has another place goes
/// by the place it had, so a thread that moves to the top sends one number for each row
/// it passes.
pub fn splice(old: &[Row], new: &[Row]) -> Option<Splice> {
    let rows::Change {
        old: gone,
        new: count,
    } = rows::change(old, new)?;
    let start = gone.start;
    let places: HashMap<Name<'_>, usize> = gone
        .clone()
        .map(|place| (name(&old[place]), place))
        .collect();
    let rows = new[start..start + count].iter().map(|row| {
        let was = places.get(&name(row));
        match was.filter(|was| old[**was] == *row) {
            Some(was) => Placed::Moved(*was),
            None => Placed::New(row.clone()),
        }
    });
    Some(Splice {
        start,
        removed: gone.len(),
        rows: rows.collect(),
    })
}

/// What a row is of, which no other row of the list is.
#[derive(PartialEq, Eq, Hash)]
enum Name<'a> {
    Pinned,
    Snoozed,
    Settled,
    Found,
    Group(&'a str),
    Thread(&'a str),
}

fn name(row: &Row) -> Name<'_> {
    match row {
        Row::Pinned => Name::Pinned,
        Row::Shelf { shelf, .. } => match shelf {
            Shelf::Snoozed => Name::Snoozed,
            Shelf::Settled => Name::Settled,
        },
        Row::Found => Name::Found,
        Row::Group { group, .. } => Name::Group(group),
        Row::Thread { thread, .. } => Name::Thread(thread),
    }
}
