//! Asking the server for a new thread title, and reading how it went.
//!
//! Ported from `armTitleRegeneration` in
//! `upstream/packages/client-runtime/src/state/threadCommands.ts` and
//! `settledOutcome` in `threadTitleRegeneration.ts` beside it.

use tern_core::Shell;
use tern_protocol::command::Command;
use tern_protocol::ids::{CommandId, ThreadId};
use tern_protocol::shell::TitleRegenerationStatus;
use uuid::Uuid;

/// A title generation the user asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub thread: ThreadId,
    /// The command that asks for it, which the outcome carries.
    pub id: CommandId,
    /// The shell's change that put it on the thread's row, once the server
    /// said so. A shell older than that knows nothing of it yet.
    pub taken_at: Option<u64>,
}

/// The request for a new title for `thread`, and the command that sends it.
pub fn regenerate(thread: ThreadId) -> (Request, Command) {
    let id = CommandId(Uuid::new_v4().to_string());
    let command = Command::ThreadRegenerateTitle {
        command_id: id.clone(),
        thread_id: thread.clone(),
        regenerate_title: true,
    };
    let request = Request {
        thread,
        id,
        taken_at: None,
    };
    (request, command)
}

/// How a title generation ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Renamed,
    /// The title already fit, so the server kept it.
    Kept,
    /// Why it failed, when the server said.
    Failed(Option<String>),
    /// It has no outcome of its own: a rename or a newer request took its
    /// place, or the thread left the list.
    Dropped,
}

/// How `request` ended, by the rows of `shell`, or `None` while it is under
/// way.
pub fn outcome(shell: &Shell, request: &Request) -> Option<Outcome> {
    let Some(row) = shell.threads.iter().find(|row| row.id == request.thread) else {
        return Some(Outcome::Dropped);
    };
    if let Some(last) = &row.last_title_regeneration
        && last.request_id == request.id
    {
        return Some(match last.status {
            TitleRegenerationStatus::Renamed => Outcome::Renamed,
            TitleRegenerationStatus::Unchanged => Outcome::Kept,
            TitleRegenerationStatus::Failed | TitleRegenerationStatus::Unknown => {
                Outcome::Failed(last.message.clone())
            }
        });
    }
    let named = row
        .title_regeneration
        .as_ref()
        .is_some_and(|running| running.request_id == request.id);
    let caught_up = request.taken_at.is_some_and(|at| shell.sequence >= at);
    (caught_up && !named).then_some(Outcome::Dropped)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tern_protocol::shell::{LastTitleRegeneration, ThreadShell, TitleRegeneration};

    /// The shell of the recorded stream, whose first thread `mine` is for.
    fn shell() -> Shell {
        let mut shell = Shell::default();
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
        shell
    }

    /// A request for the shell's first thread that the server took as the
    /// change after the ones the shell has.
    fn mine(shell: &Shell) -> Request {
        Request {
            thread: shell.threads[0].id.clone(),
            id: CommandId("mine".into()),
            taken_at: Some(shell.sequence + 1),
        }
    }

    /// Has the next change to `shell` be `change` to its first thread.
    fn next(shell: &mut Shell, change: impl FnOnce(&mut ThreadShell)) {
        shell.sequence += 1;
        change(&mut shell.threads[0]);
    }

    fn names(request: &str) -> Option<TitleRegeneration> {
        Some(TitleRegeneration {
            request_id: CommandId(request.into()),
        })
    }

    fn ended(status: TitleRegenerationStatus, message: Option<&str>) -> Shell {
        let mut shell = shell();
        next(&mut shell, |row| {
            row.last_title_regeneration = Some(LastTitleRegeneration {
                request_id: CommandId("mine".into()),
                status,
                message: message.map(str::to_owned),
            });
        });
        shell
    }

    #[test]
    fn reads_the_outcome_of_its_own_request_only() {
        let shell = ended(TitleRegenerationStatus::Renamed, None);
        let mine = mine(&shell);
        assert_eq!(outcome(&shell, &mine), Some(Outcome::Renamed));
        // An earlier request's outcome means this one is still under way.
        let later = Request {
            id: CommandId("later".into()),
            ..mine
        };
        assert_eq!(outcome(&shell, &later), None);
    }

    #[test]
    fn a_kept_title_and_a_failure_say_so() {
        let shell = ended(TitleRegenerationStatus::Unchanged, None);
        assert_eq!(outcome(&shell, &mine(&shell)), Some(Outcome::Kept));
        let shell = ended(TitleRegenerationStatus::Failed, Some("No model"));
        assert_eq!(
            outcome(&shell, &mine(&shell)),
            Some(Outcome::Failed(Some("No model".into())))
        );
        let shell = ended(TitleRegenerationStatus::Failed, None);
        assert_eq!(outcome(&shell, &mine(&shell)), Some(Outcome::Failed(None)));
    }

    #[test]
    fn a_request_its_row_has_not_caught_up_with_is_under_way() {
        let mut shell = shell();
        let taken = mine(&shell);
        let unanswered = Request {
            taken_at: None,
            ..taken.clone()
        };
        assert_eq!(outcome(&shell, &taken), None);
        // Until the server answers, a newer row may still be from before it.
        next(&mut shell, |row| row.title = "Renamed before".into());
        assert_eq!(outcome(&shell, &unanswered), None);
    }

    #[test]
    fn a_request_that_a_rename_or_a_newer_one_replaced_has_ended() {
        for replaced_by in [None, names("newer")] {
            let mut shell = shell();
            let mine = mine(&shell);
            next(&mut shell, |row| row.title_regeneration = names("mine"));
            assert_eq!(outcome(&shell, &mine), None);
            next(&mut shell, |row| row.title_regeneration = replaced_by);
            assert_eq!(outcome(&shell, &mine), Some(Outcome::Dropped));
        }
    }

    #[test]
    fn a_request_for_a_thread_that_left_the_list_has_ended() {
        let mut shell = shell();
        let mine = mine(&shell);
        shell.threads.remove(0);
        assert_eq!(outcome(&shell, &mine), Some(Outcome::Dropped));
    }
}
