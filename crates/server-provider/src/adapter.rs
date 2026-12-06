//! The adapter seam: `ProviderAdapterV2` and its session runtime
//! (`packages/provider-core/src/server/ProviderAdapter.ts`), as tern reaches every adapter.
//!
//! Inputs and answers are JSON encoded as upstream's schemas encode them
//! (`ProviderAdapterV2EnsureThreadInput`, `OrchestrationV2ProviderThread`, ...), which is what
//! the server already reads and stores, so an adapter in Rust and one behind the bridge answer
//! alike. What a session reports arrives as [`SessionEvent`](crate::event::SessionEvent)s on the
//! sink its adapter was made with.

use std::sync::Arc;

use futures_util::future::BoxFuture;
use serde_json::{Map, Value};

use crate::error::AdapterError;

/// An adapter's answer to one request.
pub type Answer<T = Value> = BoxFuture<'static, Result<T, AdapterError>>;

/// What a session runtime can be asked, by upstream's member names. A runtime may leave out the
/// optional ones ([`Operation::required`]); asked one it lacks, it fails with
/// `RpcError::UNSUPPORTED`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Operation {
    EnsureThread,
    ResumeThread,
    InjectHistory,
    CompactThread,
    ReadThreadSnapshot,
    RollbackThread,
    ForkThread,
    ApplyModelSelection,
    ApplyThreadTitle,
    UnloadThread,
    NativeTurnKept,
    StartTurn,
    ResumeTurn,
    SteerTurn,
    InterruptTurn,
    RespondToRuntimeRequest,
    StopTask,
    AwaitBackgroundTasks,
    StopSubagent,
    UploadFeedback,
    /// `mcpSignIn.start` and `.complete`: the input is `{operation: "start" | "complete",
    /// providerThread, server, callbackUrl?}`.
    McpSignIn,
}

impl Operation {
    pub const ALL: [Self; 21] = [
        Self::EnsureThread,
        Self::ResumeThread,
        Self::InjectHistory,
        Self::CompactThread,
        Self::ReadThreadSnapshot,
        Self::RollbackThread,
        Self::ForkThread,
        Self::ApplyModelSelection,
        Self::ApplyThreadTitle,
        Self::UnloadThread,
        Self::NativeTurnKept,
        Self::StartTurn,
        Self::ResumeTurn,
        Self::SteerTurn,
        Self::InterruptTurn,
        Self::RespondToRuntimeRequest,
        Self::StopTask,
        Self::AwaitBackgroundTasks,
        Self::StopSubagent,
        Self::UploadFeedback,
        Self::McpSignIn,
    ];

    /// Its name in the bridge's protocol (`operations` in `bridge/src/main.ts`).
    pub const fn method(self) -> &'static str {
        match self {
            Self::EnsureThread => "thread.ensure",
            Self::ResumeThread => "thread.resume",
            Self::InjectHistory => "thread.injectHistory",
            Self::CompactThread => "thread.compact",
            Self::ReadThreadSnapshot => "thread.readSnapshot",
            Self::RollbackThread => "thread.rollback",
            Self::ForkThread => "thread.fork",
            Self::ApplyModelSelection => "thread.applyModelSelection",
            Self::ApplyThreadTitle => "thread.applyTitle",
            Self::UnloadThread => "thread.unload",
            Self::NativeTurnKept => "thread.nativeTurnKept",
            Self::StartTurn => "turn.start",
            Self::ResumeTurn => "turn.resume",
            Self::SteerTurn => "turn.steer",
            Self::InterruptTurn => "turn.interrupt",
            Self::RespondToRuntimeRequest => "runtimeRequest.respond",
            Self::StopTask => "task.stop",
            Self::AwaitBackgroundTasks => "tasks.await",
            Self::StopSubagent => "subagent.stop",
            Self::UploadFeedback => "feedback.upload",
            Self::McpSignIn => "session.mcpSignIn",
        }
    }

    /// The operation the bridge's method names.
    pub fn from_method(method: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|operation| operation.method() == method)
    }

    /// Every session runtime has it: upstream's members that are not optional.
    pub const fn required(self) -> bool {
        matches!(
            self,
            Self::EnsureThread
                | Self::ResumeThread
                | Self::ReadThreadSnapshot
                | Self::RollbackThread
                | Self::ForkThread
                | Self::StartTurn
                | Self::SteerTurn
                | Self::InterruptTurn
                | Self::RespondToRuntimeRequest
        )
    }
}

/// What an opened session is (`ProviderAdapterV2SessionRuntime`'s fields).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Opened {
    /// `providerSession`, encoded as `OrchestrationV2ProviderSession`.
    pub provider_session: Map<String, Value>,
    /// `canResumeAfterRestart`: false keeps conversations alive when the provider cannot
    /// restore them after a restart.
    pub can_resume_after_restart: bool,
    /// `backgroundTasksEndWithProcess`: releasing the session ends its background tasks and
    /// tool calls.
    pub background_tasks_end_with_process: bool,
}

/// One provider session (`ProviderAdapterV2SessionRuntime`).
pub trait SessionRuntime: Send + Sync {
    /// The [`ProviderAdapter::name`] of the adapter that opened it.
    fn adapter(&self) -> &'static str;

    /// `providerSessionId`.
    fn id(&self) -> &str;

    /// What it is.
    fn opened(&self) -> &Opened;

    /// Whether it has the operation.
    fn supports(&self, operation: Operation) -> bool;

    /// Runs one operation on it.
    fn run(&self, operation: Operation, input: Value) -> Answer;

    /// `getModelContextWindow` with `canReuseContextUsage`: the input is
    /// `{modelSelection, previousSelection, cwd}`, the answer `{window, reuse}`.
    fn context_window(&self, input: Value) -> Answer;

    /// Closes it, which ends its events.
    fn close(&self) -> Answer<()>;
}

/// A provider adapter (`ProviderAdapterV2`) for the instances the registry routes to it.
pub trait ProviderAdapter: Send + Sync {
    /// What names it in logs and in [`SessionEvent::Exited`](crate::event::SessionEvent).
    fn name(&self) -> &'static str;

    /// `getCapabilities`, encoded as `OrchestrationV2ProviderCapabilities`.
    fn capabilities(&self, instance_id: &str) -> Answer;

    /// `planSelectionTransition`: `{current, target, sessionCapabilities}` to the plan.
    fn plan_selection_transition(&self, instance_id: &str, input: Value) -> Answer;

    /// `tryHandlePromptCommand` (`ProviderRegistry`'s, for the instance the input names): an
    /// account command such as sign-out, `{handled, failure?}`.
    fn try_handle_prompt_command(&self, input: Value) -> Answer;

    /// `openSession`, with `ProviderAdapterV2OpenSessionInput`.
    fn open_session(&self, instance_id: &str, input: Value) -> Answer<Arc<dyn SessionRuntime>>;
}
