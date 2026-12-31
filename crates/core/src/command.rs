//! Builds the commands the UI sends.
//!
//! Ported from `dispatchThreadMessage` in
//! `upstream/packages/client-runtime/src/operations/commands.ts`.

use std::collections::BTreeMap;

use tern_protocol::command::{
    Command, CreatedBy, CreationSource, DispatchMode, LAUNCH_FOLDER_MISSING, Notification,
    NotificationOutcome, NotificationSource, UserInputAnswer,
};
use tern_protocol::ids::{CommandId, MessageId, ProjectId, RunId, RuntimeRequestId, ThreadId};
use tern_protocol::thread::ApprovalDecision;
use uuid::Uuid;

use crate::RpcError;

/// What a request that failed was meant to do, which says how its failure
/// shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Attempt {
    /// Send a message.
    Message,
    /// Change a setting or a name, which stays as it was.
    Change,
    /// Anything else, such as stopping a run.
    Action,
}

impl Attempt {
    pub fn of(command: &Command) -> Self {
        match command {
            // Resume and Retry go as messages, but the user wrote none.
            Command::MessageDispatch {
                manual_continuation_of_run_id: None,
                restart_continuation_of_run_id: None,
                ..
            } => Self::Message,
            Command::ThreadModelSet { .. }
            | Command::ThreadRuntimeModeSet { .. }
            | Command::ThreadInteractionModeSet { .. }
            | Command::ThreadRename { .. }
            | Command::ThreadRegenerateTitle { .. }
            | Command::ThreadMetadataUpdate { .. }
            | Command::QueuedRunEdit { .. } => Self::Change,
            _ => Self::Action,
        }
    }
}

/// Why a message was not sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotSent {
    pub reason: String,
    /// The project of the thread it was to start, when that needs the
    /// project's folder and the folder is not there.
    pub folder_missing: Option<ProjectId>,
}

impl From<String> for NotSent {
    fn from(reason: String) -> Self {
        Self {
            reason,
            folder_missing: None,
        }
    }
}

impl From<RpcError> for NotSent {
    fn from(error: RpcError) -> Self {
        let project = match &error {
            RpcError::Failed(error) if error["cause"]["name"] == LAUNCH_FOLDER_MISSING => {
                error["projectId"].as_str()
            }
            _ => None,
        };
        Self {
            folder_missing: project.map(|project| ProjectId(project.to_owned())),
            reason: error.to_string(),
        }
    }
}

/// A request the server refused, other than a message: what it was meant to
/// do, and which thread it was for, whose conversation says why it failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused {
    pub attempt: Attempt,
    /// `None` for what is no thread's, such as a change to a project.
    pub thread: Option<ThreadId>,
    /// The thread it was to start, when it was a fork of `thread`.
    pub fork: Option<ThreadId>,
    /// The command's id, by which whoever sent it finds what waited for its
    /// answer. `None` for a request that is no command.
    pub command: Option<CommandId>,
}

impl Refused {
    pub fn of(command: &Command) -> Self {
        let (thread, fork) = match command {
            Command::ThreadFork {
                source_thread_id,
                target_thread_id,
                ..
            } => (source_thread_id, Some(target_thread_id)),
            Command::SubagentStart {
                parent_thread_id, ..
            } => (parent_thread_id, None),
            Command::MessageDispatch { thread_id, .. }
            | Command::ThreadRename { thread_id, .. }
            | Command::ThreadRegenerateTitle { thread_id, .. }
            | Command::ThreadArchive { thread_id, .. }
            | Command::ThreadPin { thread_id, .. }
            | Command::ThreadPinReorder { thread_id, .. }
            | Command::ThreadActiveReorder { thread_id, .. }
            | Command::ThreadUnpin { thread_id, .. }
            | Command::ThreadVisit { thread_id, .. }
            | Command::ThreadMarkUnread { thread_id, .. }
            | Command::ThreadUnarchive { thread_id, .. }
            | Command::ThreadDelete { thread_id, .. }
            | Command::ThreadModelSet { thread_id, .. }
            | Command::ThreadRuntimeModeSet { thread_id, .. }
            | Command::ThreadInteractionModeSet { thread_id, .. }
            | Command::ThreadStop { thread_id, .. }
            | Command::SubagentStop { thread_id, .. }
            | Command::ThreadSettle { thread_id, .. }
            | Command::ThreadUnsettle { thread_id, .. }
            | Command::ThreadSnooze { thread_id, .. }
            | Command::ThreadMetadataUpdate { thread_id, .. }
            | Command::ThreadUnsnooze { thread_id, .. }
            | Command::QueueResume { thread_id, .. }
            | Command::QueuedRunStart { thread_id, .. }
            | Command::QueuedRunEdit { thread_id, .. }
            | Command::QueuedMessagePromoteToSteer { thread_id, .. }
            | Command::QueuedRunCancel { thread_id, .. }
            | Command::CheckpointRollback { thread_id, .. }
            | Command::RuntimeRequestRespond { thread_id, .. } => (thread_id, None),
        };
        Self {
            attempt: Attempt::of(command),
            thread: Some(thread.clone()),
            fork: fork.cloned(),
            command: Some(command.id().clone()),
        }
    }

    /// A request that is not a command, for `thread`, or for none.
    pub fn request(attempt: Attempt, thread: Option<ThreadId>) -> Self {
        Self {
            attempt,
            thread,
            fork: None,
            command: None,
        }
    }
}

/// The command that stops what a thread is doing.
///
/// The web client sends this when it names no run, on a server that offers it,
/// as every server at the baseline does.
pub fn stop_thread(thread: ThreadId) -> Command {
    Command::ThreadStop {
        command_id: new_id(),
        thread_id: thread,
    }
}

/// The command that resumes `run` of `thread`, which a usage limit stopped,
/// as upstream's Resume does: the server sends its own prompt to go on, so
/// the run picks up where it stopped, on whatever account is signed in now.
pub fn continue_run(thread: ThreadId, run: RunId) -> Command {
    Command::MessageDispatch {
        command_id: new_id(),
        thread_id: thread,
        message_id: MessageId(Uuid::new_v4().to_string()),
        text: String::new(),
        attachments: Vec::new(),
        context: None,
        created_by: CreatedBy::User,
        creation_source: CreationSource::Web,
        dispatch_mode: DispatchMode::StartImmediately,
        delivery_intent: None,
        manual_continuation_of_run_id: Some(run),
        restart_continuation_of_run_id: None,
        notification: None,
    }
}

/// The prompt that continues a run a server restart cut short, upstream's
/// `CONTINUE_PROMPT` in `RestartContinuation.ts`.
pub const RESTART_CONTINUE_PROMPT: &str = "Continue where you left off. Your last turn was cut short, so a command or other action it started may have finished or may still be running. Before you repeat one that changes state, confirm it did not take effect and is not still running; if you cannot tell, say so instead of repeating it.";

/// The notice the continuation shows, as tern's own server words it: upstream's
/// names the product, which tern does not show.
pub const RESTART_CONTINUE_SUMMARY: &str = "The server restarted and resumed this turn";

/// The id the server's own continuation of `run` gives its message.
pub fn restart_continuation_message(run: &RunId) -> MessageId {
    MessageId(format!("message:restart-continuation:{}", run.0))
}

/// The command that continues `run` of `thread`, which a server restart
/// cancelled, the way the server's own continuation does
/// (`continueRestartedRun`): the same prompt shown as the same notice, under
/// the message id the server would give it, so a continuation the server
/// still owes sees it was sent. The server refuses it once the run can no
/// longer be continued.
pub fn continue_restarted_run(thread: ThreadId, run: RunId) -> Command {
    Command::MessageDispatch {
        command_id: new_id(),
        thread_id: thread,
        message_id: restart_continuation_message(&run),
        text: RESTART_CONTINUE_PROMPT.to_owned(),
        attachments: Vec::new(),
        context: None,
        created_by: CreatedBy::User,
        creation_source: CreationSource::Web,
        dispatch_mode: DispatchMode::StartImmediately,
        delivery_intent: None,
        manual_continuation_of_run_id: None,
        restart_continuation_of_run_id: Some(run),
        notification: Some(Notification {
            source: NotificationSource::System,
            outcome: NotificationOutcome::Updated,
            summary: RESTART_CONTINUE_SUMMARY.to_owned(),
            detail: RESTART_CONTINUE_PROMPT.to_owned(),
        }),
    }
}

/// The command that answers an approval.
pub fn respond_to_approval(
    thread: ThreadId,
    request: RuntimeRequestId,
    decision: ApprovalDecision,
) -> Command {
    Command::RuntimeRequestRespond {
        command_id: CommandId(Uuid::new_v4().to_string()),
        thread_id: thread,
        request_id: request,
        decision: Some(decision),
        answers: None,
        attachments_by_question_id: None,
    }
}

/// The command that renames a thread, or `None` when the new title is blank
/// or the same as the current one. Titles are trimmed, as the server requires.
pub fn rename_thread(thread: ThreadId, current: &str, title: &str) -> Option<Command> {
    let title = title.trim();
    if title.is_empty() || title == current.trim() {
        return None;
    }
    Some(Command::ThreadRename {
        command_id: new_id(),
        thread_id: thread,
        title: title.to_owned(),
    })
}

pub fn delete_thread(thread: ThreadId) -> Command {
    Command::ThreadDelete {
        command_id: new_id(),
        thread_id: thread,
        only_if_unused: false,
    }
}

/// The command that deletes `thread` only if no message was ever sent to
/// it, as closing a side chat that never ran does. The server leaves one
/// that has a message.
pub fn delete_thread_if_unused(thread: ThreadId) -> Command {
    Command::ThreadDelete {
        command_id: new_id(),
        thread_id: thread,
        only_if_unused: true,
    }
}

/// A new command's id.
pub fn new_id() -> CommandId {
    CommandId(Uuid::new_v4().to_string())
}

/// The command that answers questions, keyed by question id.
pub fn answer_questions(
    thread: ThreadId,
    request: RuntimeRequestId,
    answers: BTreeMap<String, UserInputAnswer>,
) -> Command {
    Command::RuntimeRequestRespond {
        command_id: CommandId(Uuid::new_v4().to_string()),
        thread_id: thread,
        request_id: request,
        decision: None,
        answers: Some(answers),
        attachments_by_question_id: None,
    }
}

#[cfg(test)]
mod tests {
    use tern_protocol::command::ForkPoint;

    use super::*;

    fn thread() -> ThreadId {
        ThreadId("thread".into())
    }

    #[test]
    fn only_a_written_message_that_fails_was_not_sent() {
        let mut message = continue_run(thread(), RunId("r1".into()));
        assert_eq!(Attempt::of(&message), Attempt::Action);
        if let Command::MessageDispatch {
            text,
            manual_continuation_of_run_id,
            ..
        } = &mut message
        {
            *text = "Hi".into();
            *manual_continuation_of_run_id = None;
        }
        assert_eq!(Attempt::of(&message), Attempt::Message);
        let mode = Command::ThreadRuntimeModeSet {
            command_id: new_id(),
            thread_id: thread(),
            runtime_mode: "full-access".into(),
        };
        assert_eq!(Attempt::of(&mode), Attempt::Change);
        let model = Command::ThreadModelSet {
            command_id: new_id(),
            thread_id: thread(),
            model_selection: serde_json::from_value(
                serde_json::json!({ "instanceId": "codex", "model": "gpt-5" }),
            )
            .expect("a selection decodes"),
        };
        assert_eq!(Attempt::of(&model), Attempt::Change);
        let stop = Command::ThreadStop {
            command_id: new_id(),
            thread_id: thread(),
        };
        assert_eq!(Attempt::of(&stop), Attempt::Action);
    }

    #[test]
    fn what_was_refused_belongs_to_the_thread_it_was_sent_from() {
        let child = ThreadId("child".into());
        let fork = Command::ThreadFork {
            command_id: new_id(),
            created_by: CreatedBy::User,
            creation_source: CreationSource::Web,
            source_thread_id: thread(),
            target_thread_id: child.clone(),
            source_point: ForkPoint::LatestStable,
            title: None,
            side_chat: true,
        };
        assert_eq!(
            Refused::of(&fork),
            Refused {
                attempt: Attempt::Action,
                thread: Some(thread()),
                fork: Some(child),
                command: Some(fork.id().clone()),
            }
        );
        let start = Command::SubagentStart {
            command_id: new_id(),
            parent_thread_id: thread(),
            model_selection: serde_json::from_value(
                serde_json::json!({ "instanceId": "codex", "model": "gpt-5" }),
            )
            .expect("a selection decodes"),
            runtime_mode: "full-access".into(),
            interaction_mode: "default".into(),
            text: "Look".into(),
            title: None,
            created_by: CreatedBy::User,
            creation_source: CreationSource::Web,
        };
        for command in [start, stop_thread(thread())] {
            let from_the_thread = Refused {
                command: Some(command.id().clone()),
                ..Refused::request(Attempt::Action, Some(thread()))
            };
            assert_eq!(Refused::of(&command), from_the_thread);
        }
    }

    #[test]
    fn a_rename_needs_a_new_title() {
        assert_eq!(rename_thread(thread(), "Old", "  "), None);
        assert_eq!(rename_thread(thread(), "Old", " Old "), None);
        let Some(Command::ThreadRename { title, .. }) = rename_thread(thread(), "Old", "  New  ")
        else {
            panic!("expected a rename");
        };
        assert_eq!(title, "New");
    }

    #[test]
    fn resuming_a_run_sends_no_text_and_starts_now() {
        let run = RunId("r1".into());
        match continue_run(thread(), run.clone()) {
            Command::MessageDispatch {
                text,
                dispatch_mode,
                manual_continuation_of_run_id,
                ..
            } => {
                assert_eq!(text, "");
                assert_eq!(dispatch_mode, DispatchMode::StartImmediately);
                assert_eq!(manual_continuation_of_run_id, Some(run));
            }
            other => panic!("expected a message, got {other:?}"),
        }
    }

    #[test]
    fn a_launch_refused_for_a_missing_folder_names_the_project() {
        let refused = |cause: &str| {
            NotSent::from(RpcError::Failed(serde_json::json!({
                "_tag": "OrchestrationV2ThreadLaunchError", "commandId": "c", "projectId": "p",
                "message": "No folder.", "cause": { "name": cause, "message": "No folder." },
            })))
        };
        let missing = refused("ThreadLaunchFolderMissingError").folder_missing;
        assert_eq!(missing, Some(ProjectId("p".into())));
        assert_eq!(refused("ThreadLaunchBaseRefError").folder_missing, None);
    }

    #[test]
    fn continuing_a_cancelled_run_asks_as_the_server_would_and_starts_now() {
        let run = RunId("r1".into());
        match continue_restarted_run(thread(), run.clone()) {
            Command::MessageDispatch {
                message_id,
                text,
                dispatch_mode,
                manual_continuation_of_run_id,
                restart_continuation_of_run_id,
                notification,
                ..
            } => {
                assert_eq!(message_id.0, "message:restart-continuation:r1");
                assert_eq!(text, RESTART_CONTINUE_PROMPT);
                assert_eq!(dispatch_mode, DispatchMode::StartImmediately);
                assert_eq!(manual_continuation_of_run_id, None);
                assert_eq!(restart_continuation_of_run_id, Some(run));
                let notification = notification.expect("a notice");
                assert_eq!(notification.summary, RESTART_CONTINUE_SUMMARY);
                assert_eq!(notification.detail, RESTART_CONTINUE_PROMPT);
            }
            other => panic!("expected a message, got {other:?}"),
        }
    }
}
