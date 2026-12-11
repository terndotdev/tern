//! The commands the conversation sends.

use tern_core::command::new_id;
use tern_protocol::command::{Command, CreatedBy, CreationSource, ForkPoint};
use tern_protocol::ids::{RunId, ThreadId};
use uuid::Uuid;

/// The command that forks `source` at the end of `run` into a new thread, and
/// that thread's id. The new thread is titled after the source, as the web
/// client does.
pub fn fork_thread(source: ThreadId, run: RunId, title: &str) -> (ThreadId, Command) {
    let target = ThreadId(Uuid::new_v4().to_string());
    let title = title.trim();
    let command = Command::ThreadFork {
        command_id: new_id(),
        created_by: CreatedBy::User,
        creation_source: CreationSource::Web,
        source_thread_id: source,
        target_thread_id: target.clone(),
        source_point: ForkPoint::Run { run_id: run },
        title: (!title.is_empty()).then(|| format!("{title} fork")),
        side_chat: false,
    };
    (target, command)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn thread() -> ThreadId {
        ThreadId("thread".into())
    }

    #[test]
    fn a_fork_is_titled_after_its_source() {
        let title = |source: &str| match fork_thread(thread(), RunId("run".into()), source).1 {
            Command::ThreadFork { title, .. } => title,
            other => panic!("expected a fork, got {other:?}"),
        };
        assert_eq!(title(" Fix login "), Some("Fix login fork".into()));
        assert_eq!(title("  "), None);
    }

    #[test]
    fn a_fork_goes_to_the_thread_it_names() {
        let (target, command) = fork_thread(thread(), RunId("run".into()), "T");
        let Command::ThreadFork {
            target_thread_id, ..
        } = command
        else {
            panic!("expected a fork");
        };
        assert_eq!(target, target_thread_id);
        assert_ne!(target, thread());
    }
}
