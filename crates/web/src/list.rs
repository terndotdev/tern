//! The thread list in the shapes that cross. What is listed and what each card says,
//! `tern_state` and `tern_sidebar` decide, as for the desktop's window.

use std::collections::HashMap;

use jiff::Timestamp;
use tern_connections::servers::ServerKey;
use tern_core::{is_settled, timestamps};
use tern_protocol::ids::ThreadId;
use tern_sidebar::badge::{self, SHADES};
use tern_sidebar::hover_card;
use tern_sidebar::row_layout::Item;
use tern_sidebar::rows;
use tern_sidebar::shown::{ShownThread, When};
use tern_sidebar::{Entry, Heading, status};
use tern_state::{Server, State};

use crate::wire::{
    self, Ago, Badge, Branch, Card, Elapsed, Line, Placed, Row, Shelf, Splice, Status,
};

/// The rows of `list`. The page follows one server, so no row names it.
pub fn rows(list: &rows::List<ServerKey>, state: &State) -> Vec<Row> {
    let server = state.servers().active();
    let rows = list.rows().into_iter().filter_map(|row| match row {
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
    rows.collect()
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
    let lines = shown.lines.iter().map(|line| Line {
        pin: line.pin,
        items: line
            .items
            .iter()
            .filter_map(|item| piece(*item, &shown, now))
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

/// `None` where a card has nothing to show for it.
fn piece(item: Item, shown: &ShownThread, now: Timestamp) -> Option<wire::Item> {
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
            branch: match shown.branch.clone()? {
                hover_card::Branch::CheckedOut(name) => Branch::CheckedOut(name),
                hover_card::Branch::Detached => Branch::Detached,
                hover_card::Branch::Reading => Branch::Reading,
                hover_card::Branch::Unavailable => Branch::Unavailable,
                hover_card::Branch::Recorded(name) => Branch::Recorded(name),
            },
        },
        Item::PullRequest => wire::Item::PullRequests {
            label: shown.pull_request.clone()?,
        },
        Item::Agents => wire::Item::Agent {
            driver: shown.driver.clone(),
        },
        Item::Time => time(shown.when, now),
        Item::Spacer => wire::Item::Spacer,
    })
}

fn time(when: When, now: Timestamp) -> wire::Item {
    let status = match when {
        When::Active(at) => {
            let ago = at.map_or(timestamps::Ago::Now, |at| timestamps::Ago::between(at, now));
            return wire::Item::Ago {
                ago: match ago {
                    timestamps::Ago::Now => Ago::Now,
                    timestamps::Ago::Minutes(minutes) => Ago::Minutes(minutes),
                    timestamps::Ago::Hours(hours) => Ago::Hours(hours),
                    timestamps::Ago::Days(days) => Ago::Days(days),
                },
            };
        }
        When::Status(status) => status,
    };
    let mut elapsed = None;
    let status = match status {
        status::Status::Working(since) => {
            elapsed = since.map(|since| match timestamps::Elapsed::between(since, now) {
                timestamps::Elapsed::Seconds(seconds) => Elapsed::Seconds(seconds),
                timestamps::Elapsed::Minutes(minutes) => Elapsed::Minutes(minutes),
                timestamps::Elapsed::HoursMinutes(hours, minutes) => {
                    Elapsed::HoursMinutes(hours, minutes)
                }
            });
            Status::Working
        }
        status::Status::Approval => Status::Approval,
        status::Status::Input => Status::Input,
        status::Status::SettingUp => Status::SettingUp,
        status::Status::Waiting => Status::Waiting,
        status::Status::Limited => Status::Limited,
        status::Status::Failed => Status::Failed,
        status::Status::Done => Status::Done,
    };
    wire::Item::Status { status, elapsed }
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
