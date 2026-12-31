use std::time::Instant;

use jiff::Timestamp;
use tern_core::Shell;
use tern_protocol::command::Command;
use tern_protocol::ids::{CommandId, ThreadId};
use tern_sidebar::awaited::{Awaited, Leaving, Origin};
use tern_sidebar::title::{self, Outcome};
use tern_sidebar::undo::{Action, Undo, Undos};

use super::Effect;

/// What the user did to threads of the server on screen, for as long as it waits
/// for its answer, shows or can be undone.
pub(super) struct Actions {
    /// Those the server has not answered yet.
    awaited: Awaited,
    /// Those that can still be undone, which the sidebar's footer names.
    undos: Undos,
    /// When they no longer can. It counts from the latest of those named together.
    undo_ends: Option<Instant>,
    /// The titles the server was asked to make and has not.
    titles: Vec<title::Request>,
}

impl Actions {
    pub(super) fn none() -> Self {
        Self {
            awaited: Awaited::none(),
            undos: Undos::default(),
            undo_ends: None,
            titles: Vec::new(),
        }
    }

    /// Forgets what can no longer be undone by `now`. Only [`Input::Woke`] does, which
    /// draws the window: ended by an input that draws nothing, the footer would go on
    /// to name what a click no longer undoes, and the state would not wake for it.
    ///
    /// [`Input::Woke`]: super::Input::Woke
    pub(super) fn end_undos(&mut self, now: Instant) {
        if self.undo_ends.take_if(|ends| *ends <= now).is_some() {
            self.undos.clear();
        }
    }

    pub(super) fn undo_ends(&self) -> Option<Instant> {
        self.undo_ends
    }

    pub(super) fn awaited(&self) -> &Awaited {
        &self.awaited
    }

    pub(super) fn undo_notice(&self) -> Option<(Action, usize)> {
        self.undos.notice()
    }

    pub(super) fn asks_title(&self, thread: &ThreadId) -> bool {
        self.titles.iter().any(|asked| &asked.thread == thread)
    }

    /// Notes `command`, for what the user did at `origin`, before it goes to the
    /// server. Gives the id of the command whose answer says how it went, and
    /// `command` back if it goes: the same action again does not while the first
    /// waits for its answer. `shell` is as it is before the command, and `on_screen`
    /// the thread selected.
    pub(super) fn send(
        &mut self,
        command: Command,
        origin: Origin,
        shell: &Shell,
        on_screen: Option<&ThreadId>,
        now: Instant,
    ) -> (CommandId, Option<Command>) {
        if let Some(waiting) = self.awaited.repeated(&command) {
            return (waiting.clone(), None);
        }
        if self.undos.record(&command, shell, on_screen, now) {
            self.time_undos(now);
        }
        let id = command.id().clone();
        self.awaited.send(command.clone(), origin);
        (id, Some(command))
    }

    /// Notes that the thread on screen gives way once it is settled.
    pub(super) fn leave(&mut self, leaving: Leaving) {
        self.awaited.leave(leaving);
    }

    /// Notes that the user went elsewhere, which is where they stay.
    pub(super) fn stay(&mut self) {
        self.awaited.stay();
    }

    /// What undoes the latest actions, whose commands wait for their answers from
    /// here on.
    pub(super) fn undo(&mut self, shell: &Shell, time: Timestamp) -> Option<Undo> {
        let undo = self.undos.take(shell, time)?;
        for command in &undo.commands {
            self.awaited.send(command.clone(), Origin::Sidebar);
        }
        Some(undo)
    }

    /// The command that asks for a title that fits the conversation of `thread`,
    /// unless one is on its way.
    pub(super) fn ask_title(
        &mut self,
        thread: ThreadId,
        origin: Origin,
        shell: &Shell,
    ) -> Option<Command> {
        let mut rows = shell.threads.iter();
        let is_made = rows.any(|row| row.id == thread && row.title_regeneration.is_some());
        if is_made || self.asks_title(&thread) {
            return None;
        }
        let (request, command) = title::regenerate(thread);
        self.titles.push(request);
        self.awaited.send(command.clone(), origin);
        Some(command)
    }

    /// Takes in that the server took `command` as the shell's change with
    /// `sequence`, and gives what comes of that.
    pub(super) fn taken(
        &mut self,
        command: &CommandId,
        sequence: u64,
        shell: &Shell,
    ) -> Vec<Effect> {
        let mut effects = Vec::new();
        if let Some(asked) = self.titles.iter_mut().find(|asked| &asked.id == command) {
            asked.taken_at = Some(sequence);
            // The rows may have come this far before the answer did.
            effects = self.end_titles(shell);
        }
        let deleted = self.awaited.deleted_by(command).cloned();
        effects.extend(deleted.map(Effect::ThreadDeleted));
        let leaving = self.awaited.leaving_with(command).cloned();
        effects.extend(leaving.map(|leaving| Effect::OpenAfter(Box::new(leaving))));
        self.awaited.answer(command, true);
        effects
    }

    /// Takes in that the server refused `command`, and gives where the user did what
    /// it asked, if it waited.
    pub(super) fn refused(&mut self, command: &CommandId, now: Instant) -> Option<Origin> {
        // Its menu item is back to try again. A request whose answer was lost with
        // the connection fails here too: if the server took it all the same, the
        // thread's row names it after the reconnect, which keeps the item off until
        // it ends.
        self.titles.retain(|asked| &asked.id != command);
        // The notice may say it was done.
        if self.undos.refused(command) {
            self.time_undos(now);
        }
        let origin = self.awaited.origin_of(command);
        self.awaited.answer(command, false);
        origin
    }

    /// Tells how the titles went that are made or not by the rows of `shell`.
    pub(super) fn end_titles(&mut self, shell: &Shell) -> Vec<Effect> {
        let mut effects = Vec::new();
        self.titles.retain(|asked| {
            let Some(outcome) = title::outcome(shell, asked) else {
                return true;
            };
            effects.extend(match outcome {
                // The row says it, or something else took its place.
                Outcome::Renamed | Outcome::Dropped => None,
                Outcome::Kept => Some(Effect::TitleKept),
                Outcome::Failed(reason) => Some(Effect::TitleFailed(reason)),
            });
            false
        });
        effects
    }

    fn time_undos(&mut self, now: Instant) {
        // With no action to name nothing shows, and the time under way ends what a
        // refusal could still bring back.
        let Some(left) = self.undos.time_left(now) else {
            return;
        };
        if left.is_zero() {
            // It was over before what is refused now took its place.
            self.undos.clear();
            self.undo_ends = None;
        } else {
            self.undo_ends = Some(now + left);
        }
    }
}
