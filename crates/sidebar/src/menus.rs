//! What the menus of a thread, of the picked threads and of a project list, the
//! commands that a thread's menu sends, and which threads an action on several
//! applies to.

use jiff::Timestamp;
use tern_core::menus::thread_folder;
use tern_core::shell::is_snoozed;
use tern_core::{Shell, has_unseen_completion, is_settled};
use tern_protocol::command::Command;
use tern_protocol::ids::{ProjectId, ThreadId};
use tern_protocol::shell::{ShellThreadStatus, ThreadShell};

use crate::sections::pinned_threads;
use crate::{command, pin_order, snooze};

mod entries;

pub use entries::{
    Copied, PickedAction, PickedEntry, ProjectAction, ProjectEntry, ProjectMenu, ThreadAction,
    ThreadEntry, ThreadMenu,
};

/// What a thread's menu offers, as its server has the thread now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offers {
    pub pinned: bool,
    /// Whether a pinned thread is above it, or below.
    pub can_move_up: bool,
    pub can_move_down: bool,
    pub settled: bool,
    pub snoozed: bool,
    pub snoozable: bool,
    pub read_mark: ReadMark,
    /// The projects the thread can move to, by name.
    pub destinations: Vec<(ProjectId, String)>,
    /// The thread's worktree or project folder, on the server's machine.
    pub folder: Option<String>,
}

/// What the menu of `thread`, one of `shell`'s, offers at `now`.
pub fn offers(shell: &Shell, thread: &ThreadShell, now: Timestamp) -> Offers {
    let pinned = thread.pinned_at.is_some();
    // Where the thread sits in the pinned list, and how long the list is.
    let (pin_index, pin_count) = if pinned {
        let list = pinned_threads(shell, now);
        let index = list.iter().position(|row| row.id == thread.id);
        (index, list.len())
    } else {
        (None, 0)
    };
    let snoozed = is_snoozed(thread, now);
    Offers {
        pinned,
        can_move_up: pin_index.is_some_and(|index| index > 0),
        can_move_down: pin_index.is_some_and(|index| index + 1 < pin_count),
        settled: is_settled(thread),
        snoozed,
        snoozable: !snoozed && snooze::can_snooze(thread),
        read_mark: read_mark(thread),
        destinations: shell
            .projects
            .iter()
            .filter(|project| project.id != thread.project_id)
            .map(|project| (project.id.clone(), project.title.clone()))
            .collect(),
        folder: thread_folder(thread, &shell.projects).map(str::to_owned),
    }
}

/// What a thread's menu changes with a single command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// Pins it above the other pinned threads.
    Pin,
    Unpin,
    Unsettle,
    /// Snoozes it until this time.
    Snooze(String),
    Wake,
    MarkRead,
    MarkUnread,
    Archive,
}

impl Change {
    /// The command that changes `thread`, or `None` for a change that needs
    /// the thread's row once `shell` has it no more.
    pub fn command(self, thread: ThreadId, shell: &Shell) -> Option<Command> {
        Some(match self {
            Change::Pin => command::pin_thread(thread, pin_order::top_key(shell)),
            Change::Unpin => command::unpin_thread(thread),
            Change::Unsettle => command::unsettle_thread(thread),
            Change::Snooze(until) => command::snooze_thread(thread, until),
            Change::Wake => command::wake_thread(thread),
            Change::MarkRead => mark_read(shell.threads.iter().find(|row| row.id == thread)?),
            Change::MarkUnread => command::mark_unread(thread),
            Change::Archive => command::archive_thread(thread),
        })
    }
}

/// Which of the two read marks a thread's menu offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadMark {
    /// A run finished that the user has not seen.
    MarkRead,
    MarkUnread,
}

pub fn read_mark(thread: &ThreadShell) -> ReadMark {
    if has_unseen_completion(thread) {
        ReadMark::MarkRead
    } else {
        ReadMark::MarkUnread
    }
}

/// Records that the user saw `thread` as it is now, which is what opening it
/// does, without opening it.
pub fn mark_read(thread: &ThreadShell) -> Command {
    command::visit(thread.id.clone(), thread.updated_at.clone(), false, None)
}

/// What one action on several picked threads applies to: only the threads
/// it changes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Bulk {
    pub mark_read: Vec<ThreadId>,
    pub mark_unread: Vec<ThreadId>,
    pub settle: Vec<ThreadId>,
    pub archive: Vec<ThreadId>,
}

pub fn bulk<'a>(threads: impl IntoIterator<Item = &'a ThreadShell>) -> Bulk {
    let mut bulk = Bulk::default();
    for thread in threads {
        match read_mark(thread) {
            ReadMark::MarkRead => bulk.mark_read.push(thread.id.clone()),
            // Only a run that completed can be news again: one never run,
            // stopped or still going has nothing to read.
            ReadMark::MarkUnread
                if thread.latest_run_completed_at.is_some()
                    && !thread.status.is_live()
                    && !matches!(
                        thread.status,
                        ShellThreadStatus::Interrupted | ShellThreadStatus::Cancelled
                    ) =>
            {
                bulk.mark_unread.push(thread.id.clone())
            }
            ReadMark::MarkUnread => {}
        }
        if !is_settled(thread) {
            bulk.settle.push(thread.id.clone());
        }
        bulk.archive.push(thread.id.clone());
    }
    bulk
}

#[cfg(test)]
mod tests {
    use super::*;
    use tern_protocol::shell::SettledOverride;

    fn row(id: &str) -> ThreadShell {
        let mut shell = tern_core::Shell::default();
        include_str!("../../protocol/tests/fixtures/shell-stream.jsonl")
            .lines()
            .flat_map(|frame| tern_protocol::rpc::decode_frame(frame).unwrap())
            .flat_map(|message| match message {
                tern_protocol::rpc::ServerMessage::Chunk { values, .. } => values,
                other => panic!("expected only chunks, got {other:?}"),
            })
            .take(1)
            .for_each(|value| {
                shell.apply(serde_json::from_value(value).unwrap());
            });
        let mut row = shell.threads.remove(0);
        row.id = ThreadId(id.into());
        row.status = tern_protocol::shell::ShellThreadStatus::Completed;
        row.settled_override = None;
        row.worktree_path = None;
        row
    }

    fn unread(id: &str) -> ThreadShell {
        let mut row = row(id);
        row.latest_run_completed_at = Some("2026-11-30T02:00:00.000Z".into());
        row.last_visited_at = Some(Some("2026-11-30T01:00:00.000Z".into()));
        row
    }

    fn read(id: &str) -> ThreadShell {
        let mut row = unread(id);
        row.last_visited_at = Some(Some("2026-11-30T03:00:00.000Z".into()));
        row
    }

    fn ids(ids: &[&str]) -> Vec<ThreadId> {
        ids.iter().map(|id| ThreadId((*id).into())).collect()
    }

    fn pinned(id: &str, key: &str) -> ThreadShell {
        let mut row = row(id);
        row.pinned_at = Some("2026-11-30T01:00:00.000Z".into());
        row.pin_order_key = Some(key.into());
        row
    }

    fn shell(threads: Vec<ThreadShell>) -> Shell {
        Shell {
            threads,
            ..Shell::default()
        }
    }

    fn now() -> Timestamp {
        "2026-12-01T00:00:00Z".parse().unwrap()
    }

    #[test]
    fn a_pinned_thread_moves_only_past_another() {
        let shell = shell(vec![pinned("b", "b"), pinned("a", "a"), row("c")]);
        let moves = |thread: &ThreadShell| {
            let offers = offers(&shell, thread, now());
            (offers.pinned, offers.can_move_up, offers.can_move_down)
        };
        assert_eq!(moves(&shell.threads[1]), (true, false, true));
        assert_eq!(moves(&shell.threads[0]), (true, true, false));
        assert_eq!(moves(&shell.threads[2]), (false, false, false));
    }

    #[test]
    fn a_snoozed_thread_is_offered_waking_and_not_another_snooze() {
        let mut thread = row("a");
        let offers = |thread: &ThreadShell| {
            let offers = offers(&Shell::default(), thread, now());
            (offers.snoozed, offers.snoozable)
        };
        assert_eq!(offers(&thread), (false, true));
        thread.snoozed_until = Some("2026-12-02T00:00:00Z".into());
        assert_eq!(offers(&thread), (true, false));
    }

    #[test]
    fn a_thread_moves_to_any_project_but_its_own() {
        let thread = row("a");
        let project = |id: &str| {
            serde_json::from_value(serde_json::json!({
                "id": id, "title": id, "workspaceRoot": format!("/{id}"),
                "createdAt": "2026-11-30T00:00:00.000Z",
                "updatedAt": "2026-11-30T00:00:00.000Z",
            }))
            .unwrap()
        };
        let shell = Shell {
            projects: vec![project(&thread.project_id.0), project("other")],
            ..Shell::default()
        };
        let offers = offers(&shell, &thread, now());
        let other = (ProjectId("other".into()), "other".to_owned());
        assert_eq!(offers.destinations, [other]);
        assert_eq!(offers.folder, Some(format!("/{}", thread.project_id.0)));
    }

    #[test]
    fn a_new_pin_goes_above_the_others_and_a_read_mark_needs_the_row() {
        let shell = shell(vec![pinned("a", "m"), row("b")]);
        let sent = |change: Change, thread: &str| {
            change
                .command(ThreadId(thread.into()), &shell)
                .map(|command| serde_json::to_value(command).unwrap())
        };
        let pin = sent(Change::Pin, "b").unwrap();
        assert_eq!(pin["type"], "thread.pin");
        assert!(pin["orderKey"].as_str().unwrap() < "m");
        assert_eq!(sent(Change::MarkRead, "gone"), None);
        assert!(sent(Change::MarkRead, "b").is_some());
    }

    #[test]
    fn an_unseen_run_offers_mark_as_read() {
        assert_eq!(read_mark(&unread("a")), ReadMark::MarkRead);
        assert_eq!(read_mark(&read("a")), ReadMark::MarkUnread);
    }

    #[test]
    fn mark_as_read_records_a_visit_at_the_row_s_last_change() {
        let thread = unread("a");
        let sent = serde_json::to_value(mark_read(&thread)).unwrap();
        assert_eq!(sent["type"], "thread.visit");
        assert_eq!(sent["visitedAt"], thread.updated_at.as_str());
        assert_ne!(sent["opened"], true);
    }

    #[test]
    fn a_bulk_action_takes_only_the_threads_it_changes() {
        let mut settled = read("settled");
        settled.settled_override = Some(SettledOverride::Settled);
        let mut fresh = row("fresh");
        fresh.latest_run_completed_at = None;
        let mut stopped = read("stopped");
        stopped.status = ShellThreadStatus::Interrupted;
        let threads = [unread("unread"), read("read"), settled, fresh, stopped];
        let bulk = bulk(&threads);
        assert_eq!(bulk.mark_read, ids(&["unread"]));
        assert_eq!(bulk.mark_unread, ids(&["read", "settled"]));
        assert_eq!(bulk.settle, ids(&["unread", "read", "fresh", "stopped"]));
        assert_eq!(
            bulk.archive,
            ids(&["unread", "read", "settled", "fresh", "stopped"])
        );
    }
}
