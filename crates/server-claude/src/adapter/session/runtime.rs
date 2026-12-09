//! The session as the server holds it: `ProviderAdapterV2SessionRuntime`'s members, each run on
//! the [`Session`].

use std::sync::Arc;

use serde_json::{Value, json};
use tern_server_bridge::RpcError;
use tern_server_provider::AdapterError;
use tern_server_provider::adapter::{Answer, Opened, Operation, SessionRuntime};

use super::Session;

/// The operations the session runs so far; the turns and the operations on a live query come
/// with the steps after 18n-4, and until then the adapter stays out of the registry unless
/// `TERN_RUST_ADAPTERS` names it.
const OPERATIONS: [Operation; 3] = [
    Operation::EnsureThread,
    Operation::ResumeThread,
    Operation::ReadThreadSnapshot,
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

    fn supports(&self, operation: Operation) -> bool {
        OPERATIONS.contains(&operation)
    }

    fn run(&self, operation: Operation, input: Value) -> Answer {
        let session = self.session.clone();
        Box::pin(async move {
            match operation {
                Operation::EnsureThread => session.ensure_thread(input).await,
                Operation::ResumeThread => session.resume_thread(input).await,
                Operation::ReadThreadSnapshot => Err(session.read_thread_snapshot(&input)),
                operation => Err(AdapterError::Failed(RpcError::new(
                    RpcError::UNSUPPORTED,
                    format!(
                        "Claude's Rust adapter does not run {} yet. Unset TERN_RUST_ADAPTERS to run Claude on the bridge.",
                        operation.method()
                    ),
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

/// A number as JavaScript writes it in JSON.
fn number_value(number: f64) -> Value {
    if number.fract() == 0.0 && number.abs() < 9_007_199_254_740_992.0 {
        json!(number as i64)
    } else {
        json!(number)
    }
}
