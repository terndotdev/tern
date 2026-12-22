//! Builds the commands the composer sends: a message, and what it does to
//! a run under way; stopping a thread; the queue's commands; and the
//! thread's model and modes.
//!
//! Ported from `dispatchThreadMessage` in
//! `upstream/packages/client-runtime/src/operations/commands.ts`.

use tern_conversation_interface::QueuedMessage;
use tern_protocol::command::{Command, CreatedBy, CreationSource, DeliveryIntent, DispatchMode};
use tern_protocol::ids::{CommandId, MessageId, RunId, ThreadId};
use tern_protocol::shell::ModelSelection;
use uuid::Uuid;

use crate::dispatch;

/// The command that sends `text` to `thread`, or `None` when there is nothing
/// to send. The text goes as typed, blank lines and all.
///
/// `mode` says what it does to a run under way, as upstream's
/// `dispatchThreadMessage`: a queued message waits for the run and starts
/// after it; any other starts now and steers the run, or, with `Auto`, lets
/// the server choose.
///
/// With `images`, an empty text is enough: the images are the message.
pub fn send_message(
    thread: ThreadId,
    text: &str,
    images: bool,
    mode: dispatch::DispatchMode,
) -> Option<Command> {
    if text.trim().is_empty() && !images {
        return None;
    }
    let (dispatch_mode, delivery_intent) = match mode {
        dispatch::DispatchMode::Auto => {
            (DispatchMode::StartImmediately, Some(DeliveryIntent::Auto))
        }
        dispatch::DispatchMode::Steer => {
            (DispatchMode::StartImmediately, Some(DeliveryIntent::Steer))
        }
        dispatch::DispatchMode::Queue => (DispatchMode::QueueAfterActive, None),
    };
    Some(Command::MessageDispatch {
        command_id: CommandId(Uuid::new_v4().to_string()),
        thread_id: thread,
        message_id: MessageId(Uuid::new_v4().to_string()),
        text: text.to_owned(),
        attachments: Vec::new(),
        context: None,
        created_by: CreatedBy::User,
        creation_source: CreationSource::Web,
        dispatch_mode,
        delivery_intent,
        manual_continuation_of_run_id: None,
        restart_continuation_of_run_id: None,
        notification: None,
    })
}

/// The command that moves a thread to `model`, or `None` when it is on it.
pub fn set_model(
    thread: ThreadId,
    current: &ModelSelection,
    model: ModelSelection,
) -> Option<Command> {
    (current != &model).then(|| Command::ThreadModelSet {
        command_id: new_id(),
        thread_id: thread,
        model_selection: model,
    })
}

/// The command that sets a thread's runtime mode, or `None` when it is in it.
pub fn set_runtime_mode(thread: ThreadId, current: &str, mode: &str) -> Option<Command> {
    (current != mode).then(|| Command::ThreadRuntimeModeSet {
        command_id: new_id(),
        thread_id: thread,
        runtime_mode: mode.to_owned(),
    })
}

/// The command that sets a thread's interaction mode, or `None` when it is in it.
pub fn set_interaction_mode(thread: ThreadId, current: &str, mode: &str) -> Option<Command> {
    (current != mode).then(|| Command::ThreadInteractionModeSet {
        command_id: new_id(),
        thread_id: thread,
        interaction_mode: mode.to_owned(),
    })
}

/// The command that lets a held queue go on.
pub fn resume_queue(thread: ThreadId) -> Command {
    Command::QueueResume {
        command_id: new_id(),
        thread_id: thread,
    }
}

/// The command that changes a queued message's text to `text`, or `None` when
/// it is the same, or blank with nothing attached to send instead. The text
/// goes as typed, as a new message's does.
pub fn edit_queued(thread: ThreadId, message: &QueuedMessage<'_>, text: &str) -> Option<Command> {
    if text == message.text || (text.trim().is_empty() && message.attachments.is_empty()) {
        return None;
    }
    Some(Command::QueuedRunEdit {
        command_id: new_id(),
        thread_id: thread,
        run_id: message.run.clone(),
        text: text.to_owned(),
    })
}

/// The command "Send now" sends for a queued message: it starts the
/// message's run while none is under way, or else sends the message into the
/// run under way. `None` when neither can happen now.
///
/// Ported from `sendQueuedMessage` in upstream's `QueuedRunsControl.tsx`.
pub fn send_queued_now(thread: ThreadId, message: &QueuedMessage<'_>) -> Option<Command> {
    if message.starts_now {
        return Some(Command::QueuedRunStart {
            command_id: new_id(),
            thread_id: thread,
            run_id: message.run.clone(),
        });
    }
    let target = message.steer_into?;
    Some(Command::QueuedMessagePromoteToSteer {
        command_id: new_id(),
        thread_id: thread,
        queued_run_id: message.run.clone(),
        target_run_id: target.clone(),
    })
}

/// The command that drops a queued message before its run starts.
pub fn cancel_queued(thread: ThreadId, run: RunId) -> Command {
    Command::QueuedRunCancel {
        command_id: new_id(),
        thread_id: thread,
        run_id: run,
    }
}

fn new_id() -> CommandId {
    CommandId(Uuid::new_v4().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dispatch::DispatchMode::{Auto, Queue, Steer};

    fn thread() -> ThreadId {
        ThreadId("thread".into())
    }

    #[test]
    fn a_setting_already_in_place_is_not_sent() {
        assert_eq!(set_runtime_mode(thread(), "auto", "auto"), None);
        assert!(set_runtime_mode(thread(), "auto", "full-access").is_some());
        assert_eq!(set_interaction_mode(thread(), "plan", "plan"), None);
        let model = |name: &str| {
            ModelSelection(serde_json::json!({ "instanceId": "codex", "model": name }))
        };
        assert_eq!(set_model(thread(), &model("a"), model("a")), None);
        assert!(set_model(thread(), &model("a"), model("b")).is_some());
    }

    #[test]
    fn an_edit_needs_new_text_or_something_attached() {
        let run = RunId("run".into());
        let image = tern_conversation_interface::SentAttachment {
            id: "a",
            name: "a.png",
            image: true,
        };
        let queued = |attached: bool| QueuedMessage {
            run: &run,
            text: "old",
            attachments: if attached { vec![image] } else { Vec::new() },
            steer_into: None,
            starts_now: false,
            attribution: None,
            scheduled_task: None,
            sender: None,
        };
        assert_eq!(edit_queued(thread(), &queued(false), "old"), None);
        assert_eq!(edit_queued(thread(), &queued(false), " \n "), None);
        assert!(edit_queued(thread(), &queued(true), "").is_some());
        let Some(Command::QueuedRunEdit { text, .. }) =
            edit_queued(thread(), &queued(false), " new\n")
        else {
            panic!("expected an edit");
        };
        assert_eq!(text, " new\n");
    }

    #[test]
    fn send_now_starts_the_run_or_joins_the_one_under_way() {
        let (run, active) = (RunId("run".into()), RunId("active".into()));
        let queued = |steer_into, starts_now| QueuedMessage {
            run: &run,
            text: "t",
            attachments: Vec::new(),
            steer_into,
            starts_now,
            attribution: None,
            scheduled_task: None,
            sender: None,
        };
        assert!(matches!(
            send_queued_now(thread(), &queued(None, true)),
            Some(Command::QueuedRunStart { run_id, .. }) if run_id == run
        ));
        assert!(matches!(
            send_queued_now(thread(), &queued(Some(&active), false)),
            Some(Command::QueuedMessagePromoteToSteer { target_run_id, .. }) if target_run_id == active
        ));
        assert_eq!(send_queued_now(thread(), &queued(None, false)), None);
    }

    #[test]
    fn blank_text_is_not_sent() {
        assert_eq!(send_message(thread(), "", false, Auto), None);
        assert_eq!(send_message(thread(), " \n\t ", false, Auto), None);
    }

    #[test]
    fn images_need_no_text() {
        assert!(send_message(thread(), "", true, Auto).is_some());
    }

    #[test]
    fn text_goes_as_typed() {
        let Some(Command::MessageDispatch { text, .. }) =
            send_message(thread(), "\n  hi  \n", false, Auto)
        else {
            panic!("expected a message");
        };
        assert_eq!(text, "\n  hi  \n");
    }

    #[test]
    fn a_queued_message_waits_for_the_run_and_a_steer_joins_it() {
        let modes = |mode| match send_message(thread(), "hi", false, mode) {
            Some(Command::MessageDispatch {
                dispatch_mode,
                delivery_intent,
                ..
            }) => (dispatch_mode, delivery_intent),
            other => panic!("expected a message, got {other:?}"),
        };
        assert_eq!(modes(Queue), (DispatchMode::QueueAfterActive, None));
        assert_eq!(
            modes(Steer),
            (DispatchMode::StartImmediately, Some(DeliveryIntent::Steer))
        );
        assert_eq!(
            modes(Auto),
            (DispatchMode::StartImmediately, Some(DeliveryIntent::Auto))
        );
    }

    #[test]
    fn each_message_gets_its_own_ids() {
        let ids = |command| match command {
            Some(Command::MessageDispatch {
                command_id,
                message_id,
                ..
            }) => (command_id, message_id),
            other => panic!("expected a message, got {other:?}"),
        };
        let (first_command, first_message) = ids(send_message(thread(), "hi", false, Auto));
        let (second_command, second_message) = ids(send_message(thread(), "hi", false, Auto));
        assert_ne!(first_command, second_command);
        assert_ne!(first_message, second_message);
    }
}
