//! The session as the server holds it: `ProviderAdapterV2SessionRuntime`'s members, each run on
//! the [`Session`].

use std::sync::Arc;

use serde_json::{Value, json};
use tern_server_bridge::RpcError;
use tern_server_provider::AdapterError;
use tern_server_provider::adapter::{Answer, Opened, Operation, ProcessRoot, SessionRuntime};

use super::Session;

/// The operations the session runs. tern never sends the rest to Claude (`task.stop`,
/// `feedback.upload`), nor history injection, an unload or a kept
/// turn, which upstream's Claude adapter does not run either.
const OPERATIONS: [Operation; 16] = [
    Operation::EnsureThread,
    Operation::ResumeThread,
    Operation::CompactThread,
    Operation::ReadThreadSnapshot,
    Operation::RollbackThread,
    Operation::ForkThread,
    Operation::ApplyModelSelection,
    Operation::ApplyThreadTitle,
    Operation::StartTurn,
    Operation::ResumeTurn,
    Operation::SteerTurn,
    Operation::InterruptTurn,
    Operation::StopSubagent,
    Operation::AwaitBackgroundTasks,
    Operation::RespondToRuntimeRequest,
    Operation::McpSignIn,
];

/// The session as the server holds it.
pub(crate) struct ClaudeSessionRuntime {
    pub session: Arc<Session>,
    pub opened: Opened,
}

impl SessionRuntime for ClaudeSessionRuntime {
    fn adapter(&self) -> &'static str {
        crate::adapter::NAME
    }

    fn id(&self) -> &str {
        &self.session.provider_session_id
    }

    fn opened(&self) -> &Opened {
        &self.opened
    }

    fn process_root(&self) -> Option<ProcessRoot> {
        let state = self.session.lock();
        let live = state.live.as_ref()?;
        let pid = live.pid.load(std::sync::atomic::Ordering::Relaxed);
        (pid != 0).then_some(ProcessRoot { pid, shared: false })
    }

    fn supports(&self, operation: Operation) -> bool {
        OPERATIONS.contains(&operation)
    }

    fn run(&self, operation: Operation, input: Value) -> Answer {
        let session = self.session.clone();
        Box::pin(async move {
            match operation {
                Operation::EnsureThread => session.ensure_thread(input).await,
                Operation::ResumeThread => session.resume_thread(input).await,
                Operation::CompactThread => session.compact_thread(input).await,
                Operation::ReadThreadSnapshot => Err(session.read_thread_snapshot(&input)),
                Operation::RollbackThread => session.rollback_thread(input).await,
                Operation::ForkThread => session.fork_thread(input).await,
                Operation::ApplyModelSelection => session.apply_model_selection(input).await,
                Operation::ApplyThreadTitle => session.apply_thread_title(input).await,
                Operation::McpSignIn => session.mcp_sign_in(input).await,
                Operation::StartTurn => session.start_turn(input).await,
                Operation::ResumeTurn => session.start_turn(resume_turn_input(input)).await,
                Operation::SteerTurn => session.steer_turn(input).await,
                Operation::InterruptTurn => session.interrupt_turn(input).await,
                Operation::StopSubagent => session.stop_subagent(input).await,
                Operation::AwaitBackgroundTasks => Ok(session.await_background_tasks(&input)),
                Operation::RespondToRuntimeRequest => session.respond(input),
                operation => Err(AdapterError::Failed(RpcError::new(
                    RpcError::UNSUPPORTED,
                    format!("Claude's adapter does not run {}.", operation.method()),
                ))),
            }
        })
    }

    fn context_window(&self, input: Value) -> Answer {
        let window = self.session.context_window(&input["modelSelection"]);
        Box::pin(async move {
            Ok(json!({
                "reuse": false,
                "window": window.map(number_value).unwrap_or(Value::Null),
            }))
        })
    }

    fn close(&self) -> Answer<()> {
        let session = self.session.clone();
        Box::pin(async move {
            session.close().await;
            Ok(())
        })
    }
}

/// `resumeTurnInput`: a turn that resumes an interrupted one, with an empty prompt.
fn resume_turn_input(mut input: Value) -> Value {
    let message_id = input
        .as_object_mut()
        .and_then(|input| input.remove("messageId"))
        .unwrap_or(Value::Null);
    input["resume"] = json!(true);
    input["message"] = json!({
        "messageId": message_id,
        "text": "",
        "attachments": [],
        "createdBy": "user",
        "creationSource": "server",
    });
    input
}

/// A number as JavaScript writes it in JSON.
fn number_value(number: f64) -> Value {
    if number.fract() == 0.0 && number.abs() < 9_007_199_254_740_992.0 {
        json!(number as i64)
    } else {
        json!(number)
    }
}
