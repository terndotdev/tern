//! The session as the server holds it: `ProviderAdapterV2SessionRuntime`'s members, each run on
//! the [`Session`].

use std::sync::Arc;

use serde_json::{Value, json};
use tern_server_provider::AdapterError;
use tern_server_provider::adapter::{Answer, Opened, Operation, ProcessRoot, SessionRuntime};

use super::Session;

/// The session as the server holds it.
pub(crate) struct AcpSessionRuntime {
    pub session: Arc<Session>,
    pub opened: Opened,
}

impl SessionRuntime for AcpSessionRuntime {
    fn adapter(&self) -> &'static str {
        crate::NAME
    }

    fn id(&self) -> &str {
        &self.session.provider_session_id
    }

    fn opened(&self) -> &Opened {
        &self.opened
    }

    fn process_root(&self) -> Option<ProcessRoot> {
        let pid = self.session.lock().runtime.as_ref()?.pid()?;
        Some(ProcessRoot { pid, shared: false })
    }

    fn supports(&self, operation: Operation) -> bool {
        if operation == Operation::AwaitBackgroundTasks {
            return self.session.flavor.has_outliving_tools();
        }
        matches!(
            operation,
            Operation::EnsureThread
                | Operation::ResumeThread
                | Operation::ReadThreadSnapshot
                | Operation::RollbackThread
                | Operation::ForkThread
                | Operation::CompactThread
                | Operation::StartTurn
                | Operation::SteerTurn
                | Operation::InterruptTurn
                | Operation::RespondToRuntimeRequest
        )
    }

    fn run(&self, operation: Operation, input: Value) -> Answer {
        let session = self.session.clone();
        Box::pin(async move {
            match operation {
                Operation::EnsureThread => session.ensure_thread(input).await,
                Operation::ResumeThread => session.resume_thread(input).await,
                Operation::ReadThreadSnapshot => session.read_thread_snapshot(input).await,
                Operation::RollbackThread => session.rollback_thread(input).await,
                Operation::ForkThread => session.fork_thread(input).await,
                Operation::StartTurn => session.start_turn(input).await,
                Operation::CompactThread => {
                    let mut input = input;
                    input["message"]["text"] = json!("/compact");
                    session.start_turn(input).await
                }
                Operation::SteerTurn => session.steer_turn(input).await,
                Operation::InterruptTurn => session.interrupt_turn(input).await,
                Operation::RespondToRuntimeRequest => session.respond(input).await,
                Operation::AwaitBackgroundTasks if session.flavor.has_outliving_tools() => {
                    session.await_background_tasks(&input)
                }
                operation => {
                    let mut failure = tern_server_bridge::RpcError::new(
                        tern_server_bridge::RpcError::UNSUPPORTED,
                        format!("{} has no {}", session.driver, operation.method()),
                    );
                    failure.data = None;
                    Err(AdapterError::Failed(failure))
                }
            }
        })
    }

    fn context_window(&self, _input: Value) -> Answer {
        Box::pin(async { Ok(json!({ "reuse": false, "window": null })) })
    }

    fn close(&self) -> Answer<()> {
        let session = self.session.clone();
        Box::pin(async move {
            session.close().await;
            Ok(())
        })
    }
}
