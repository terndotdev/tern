//! The actions on threads that wait for their server's answer, by the ids of
//! their commands.
//!
//! The same action again does nothing until then, so a second press sends
//! nothing. A refusal shows where the user acted ([`Origin`]). And the thread
//! on screen gives way to the next once the server settled it, not before: one
//! that it refused to settle still needs the user.

use tern_core::Shell;
use tern_protocol::command::Command;
use tern_protocol::ids::{CommandId, ProjectId, ThreadId};
use tern_protocol::shell::ThreadShell;

use crate::{ShellSidebar as _, View};

/// Where the user acted, which is where a refusal shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// The sidebar: the menu of a row or of the picked ones, the undo of its
    /// footer, and the archive.
    Sidebar,
    /// The conversation and what is around it: a shortcut, the palette or the
    /// app's menu for the thread on screen, a notice, or a side chat's tab.
    Conversation,
}

/// What an action asks for its thread. The same for two commands says that
/// they differ in nothing but their ids.
#[derive(Debug, PartialEq, Eq)]
enum Ask<'a> {
    Settle,
    /// With the active anchor to put back, if it is an undo's.
    Unsettle(Option<&'a Option<String>>),
    Snooze(&'a str),
    Wake,
    Pin(Option<&'a str>),
    Unpin,
    Archive,
    Unarchive,
    Delete {
        only_if_unused: bool,
    },
}

/// The thread that `command` acts on and what it asks for it, or `None` for a
/// command that may be sent again before its answer.
fn ask(command: &Command) -> Option<(&ThreadId, Ask<'_>)> {
    Some(match command {
        Command::ThreadSettle { thread_id, .. } => (thread_id, Ask::Settle),
        Command::ThreadUnsettle {
            thread_id,
            restore_unsettled_at,
            ..
        } => (thread_id, Ask::Unsettle(restore_unsettled_at.as_ref())),
        Command::ThreadSnooze {
            thread_id,
            snoozed_until,
            ..
        } => (thread_id, Ask::Snooze(snoozed_until)),
        Command::ThreadUnsnooze { thread_id, .. } => (thread_id, Ask::Wake),
        Command::ThreadPin {
            thread_id,
            order_key,
            ..
        } => (thread_id, Ask::Pin(order_key.as_deref())),
        Command::ThreadUnpin { thread_id, .. } => (thread_id, Ask::Unpin),
        Command::ThreadArchive { thread_id, .. } => (thread_id, Ask::Archive),
        Command::ThreadUnarchive { thread_id, .. } => (thread_id, Ask::Unarchive),
        Command::ThreadDelete {
            thread_id,
            only_if_unused,
            ..
        } => (
            thread_id,
            Ask::Delete {
                only_if_unused: *only_if_unused,
            },
        ),
        _ => return None,
    })
}

/// Whether `command` is an action on a thread, and not on what goes on in its
/// conversation, such as a message.
fn acts_on_thread(command: &Command) -> bool {
    ask(command).is_some()
        || matches!(
            command,
            Command::ThreadRename { .. }
                | Command::ThreadRegenerateTitle { .. }
                | Command::ThreadPinReorder { .. }
                | Command::ThreadActiveReorder { .. }
                | Command::ThreadMarkUnread { .. }
                | Command::ThreadVisit { .. }
        )
}

/// The thread on screen on its way to Settled, alone or with others.
#[derive(Debug, Clone)]
pub struct Leaving {
    /// The command that settles it.
    command: CommandId,
    /// Its row from before that, which has its place in the list. The settled
    /// row can come before the answer does.
    row: ThreadShell,
    /// The settles sent together, its own too, but for those refused so far.
    settles: Vec<(CommandId, ThreadId)>,
}

impl Leaving {
    /// `open` is the row of the thread on screen, and `settles` what settles
    /// it and others. `None` when `open` is not among them.
    pub fn new(open: &ThreadShell, settles: Vec<(CommandId, ThreadId)>) -> Option<Self> {
        let (command, _) = settles.iter().find(|(_, thread)| thread == &open.id)?;
        Some(Self {
            command: command.clone(),
            row: open.clone(),
            settles,
        })
    }

    /// The project of the thread that leaves.
    pub fn project(&self) -> &ProjectId {
        &self.row.project_id
    }

    /// The thread to open in its place, from `shell`'s list as it is now, or
    /// `None` when no other is open.
    pub fn next(&self, shell: &Shell, view: &View) -> Option<ThreadId> {
        let settled: Vec<ThreadId> = self.settles.iter().map(|(_, id)| id.clone()).collect();
        shell.after_settling_in(&self.row, &settled, view)
    }
}

/// The actions on one server's threads that it has not answered yet.
#[derive(Debug)]
pub struct Awaited {
    /// Oldest first.
    sent: Vec<(Command, Origin)>,
    leaving: Option<Leaving>,
}

impl Awaited {
    pub fn none() -> Self {
        Self {
            sent: Vec::new(),
            leaving: None,
        }
    }

    /// The command that waits and asks for what `command` would ask again. An
    /// earlier one than the last on its thread does not count: settle, undo
    /// and settle are three.
    pub fn repeated(&self, command: &Command) -> Option<&CommandId> {
        let (thread, asked) = ask(command)?;
        let last = self
            .sent
            .iter()
            .rev()
            .find_map(|(sent, _)| ask(sent).filter(|(of, _)| *of == thread).zip(Some(sent)));
        let ((_, waiting), sent) = last?;
        (waiting == asked).then(|| sent.id())
    }

    /// Notes that `command` goes to the server for what the user did at
    /// `origin`, if it is an action on a thread.
    pub fn send(&mut self, command: Command, origin: Origin) {
        // Bringing the thread on screen back keeps it there.
        if let Command::ThreadUnsettle { thread_id, .. } = &command {
            self.leaving.take_if(|leaving| &leaving.row.id == thread_id);
        }
        if acts_on_thread(&command) {
            self.sent.push((command, origin));
        }
    }

    /// Where the user did what `command` asks, while that waits.
    pub fn origin_of(&self, command: &CommandId) -> Option<Origin> {
        let mut sent = self.sent.iter();
        sent.find_map(|(sent, origin)| (sent.id() == command).then_some(*origin))
    }

    /// Notes that the thread on screen gives way once it is settled.
    pub fn leave(&mut self, leaving: Leaving) {
        match &mut self.leaving {
            // Settled again before the answer, with others this time.
            Some(under_way) if under_way.command == leaving.command => {
                for settle in leaving.settles {
                    if !under_way.settles.contains(&settle) {
                        under_way.settles.push(settle);
                    }
                }
            }
            other => *other = Some(leaving),
        }
    }

    /// Notes that the user went elsewhere, which is where they stay.
    pub fn stay(&mut self) {
        self.leaving = None;
    }

    /// What `command` settles, when the thread on screen gives way with it.
    pub fn leaving_with(&self, command: &CommandId) -> Option<&Leaving> {
        self.leaving
            .as_ref()
            .filter(|leaving| &leaving.command == command)
    }

    /// The thread that `command` deletes.
    pub fn deleted_by(&self, command: &CommandId) -> Option<&ThreadId> {
        self.deletes()
            .find_map(|(id, thread)| (id == command).then_some(thread))
    }

    /// The threads on their way to be deleted.
    pub fn deleting(&self) -> impl Iterator<Item = &ThreadId> {
        self.deletes().map(|(_, thread)| thread)
    }

    fn deletes(&self) -> impl Iterator<Item = (&CommandId, &ThreadId)> {
        self.sent.iter().filter_map(|(command, _)| match command {
            Command::ThreadDelete {
                command_id,
                thread_id,
                ..
            } => Some((command_id, thread_id)),
            _ => None,
        })
    }

    /// Takes in the server's answer to `command`: whether it was `taken`.
    pub fn answer(&mut self, command: &CommandId, taken: bool) {
        self.sent.retain(|(sent, _)| sent.id() != command);
        self.leaving.take_if(|leaving| &leaving.command == command);
        if let Some(leaving) = self.leaving.as_mut().filter(|_| !taken) {
            leaving.settles.retain(|(settle, _)| settle != command);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command;

    fn id(id: &str) -> ThreadId {
        ThreadId(id.into())
    }

    #[test]
    fn an_action_repeats_only_the_last_one_that_waits_on_its_thread() {
        let mut awaited = Awaited::none();
        let settle = command::settle_thread(id("a"));
        assert_eq!(awaited.repeated(&settle), None);
        awaited.send(settle.clone(), Origin::Sidebar);
        let again = command::settle_thread(id("a"));
        assert_eq!(awaited.repeated(&again), Some(settle.id()));
        assert_eq!(awaited.repeated(&command::settle_thread(id("b"))), None);

        // An undo in between makes it news.
        let undo = command::restore_unsettled(id("a"), None);
        awaited.send(undo.clone(), Origin::Sidebar);
        assert_eq!(awaited.repeated(&again), None);
        awaited.answer(undo.id(), true);
        awaited.answer(settle.id(), false);
        assert_eq!(awaited.repeated(&again), None);

        // So does another time to sleep until.
        let snooze = |until: &str| command::snooze_thread(id("a"), until.into());
        awaited.send(snooze("x"), Origin::Sidebar);
        assert!(awaited.repeated(&snooze("x")).is_some());
        assert_eq!(awaited.repeated(&snooze("y")), None);
    }

    #[test]
    fn a_change_that_does_not_come_between_leaves_a_repeat_one() {
        let mut awaited = Awaited::none();
        awaited.send(command::settle_thread(id("a")), Origin::Conversation);
        let unread = command::mark_unread(id("a"));
        awaited.send(unread.clone(), Origin::Sidebar);
        assert_eq!(awaited.repeated(&command::mark_unread(id("a"))), None);
        assert!(awaited.repeated(&command::settle_thread(id("a"))).is_some());

        assert_eq!(awaited.origin_of(unread.id()), Some(Origin::Sidebar));
        awaited.answer(unread.id(), false);
        assert_eq!(awaited.origin_of(unread.id()), None);
    }
}
