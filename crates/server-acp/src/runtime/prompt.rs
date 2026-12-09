//! `session/prompt` and `session/cancel` (`prompt` and `cancel` in `AcpSessionRuntime.ts`).
//!
//! Prompts go out one at a time. A cancel waits until the prompt it targets was written, since
//! an agent drops a cancel that reaches it first; how it ends the prompt depends on
//! [`CancelBehavior`] and `interruptPromptOnCancel`. Every cancel holds the dispatch lock, so a
//! next prompt cannot reach the agent ahead of it and take the cancel meant for the prompt
//! before. Upstream holds it only for a cancel that waits, as its interrupt and its cancel run
//! with no other fiber between them; here the interrupted caller may run on another thread.

use std::sync::Arc;

use serde_json::{Map, Value, json};
use tokio::sync::{oneshot, watch};
use tokio::task::JoinHandle;

use super::{AcpRuntime, CANCEL_TIMEOUT, CancelBehavior, Inner, updates};
use crate::rpc::AcpError;

/// The prompt the agent works on (`AcpActivePrompt`).
pub(crate) struct ActivePrompt {
    abort: tokio::task::AbortHandle,
    /// The call ended, and the runtime let go of it.
    completed: watch::Receiver<bool>,
    /// The prompt was written, or its call ended without that.
    queued: watch::Receiver<bool>,
    /// The call's answer, for a cancel that waits for it.
    outcome: watch::Receiver<Option<Result<Value, AcpError>>>,
}

/// What a caller may learn of its prompt as it goes.
#[derive(Default)]
pub struct PromptHooks {
    /// Hears once a cancel can target the prompt.
    pub dispatched: Option<oneshot::Sender<()>>,
    /// Lets the next prompt go out while this one's answer is still held; this call still
    /// returns the answer.
    pub released: Option<oneshot::Receiver<()>>,
    /// Asked when the prompt would go out, under the lock every cancel takes: a prompt whose
    /// turn was stopped meanwhile is not sent and reads as cancelled. Without it, a Stop before
    /// the prompt went out would send its cancel first and the prompt after it.
    pub stopped: Option<Box<dyn Fn() -> bool + Send + Sync>>,
}

impl AcpRuntime {
    /// `session/prompt` on the root session with `payload`'s fields.
    pub async fn prompt(
        &self,
        payload: Map<String, Value>,
        hooks: PromptHooks,
    ) -> Result<Value, AcpError> {
        let inner = self.inner().clone();
        if let Some(before_prompt) = &inner.options.hooks.before_prompt {
            before_prompt();
        }
        let serialization = inner.prompt_serialization.lock().await;
        let (task, completed_tx) = {
            let _dispatch = inner.prompt_dispatch.lock().await;
            let _permit = inner.notifications.lock().await;
            let started = self.started()?;
            if hooks.stopped.as_ref().is_some_and(|stopped| stopped()) {
                return Ok(json!({ "stopReason": "cancelled" }));
            }
            {
                let mut state = inner.lock();
                updates::close_assistant_segment(&mut state, &inner.events);
                state.assistant_updates_open = true;
            }
            let mut request = Map::new();
            request.insert("sessionId".into(), json!(started.session_id));
            request.extend(payload);
            let (queued_tx, queued) = watch::channel(false);
            let (completed_tx, completed) = watch::channel(false);
            let (outcome_tx, outcome) = watch::channel(None);
            let (written, written_rx) = oneshot::channel();
            let task: JoinHandle<Result<Value, AcpError>> = {
                let inner = inner.clone();
                let queued_tx = queued_tx.clone();
                tokio::spawn(async move {
                    tokio::spawn(async move {
                        let _ = written_rx.await;
                        queued_tx.send_replace(true);
                    });
                    let outcome = inner
                        .call("session/prompt", Value::Object(request), Some(written))
                        .await;
                    outcome_tx.send_replace(Some(outcome.clone()));
                    outcome
                })
            };
            // A call stopped before it was written never queues, so its end counts too.
            {
                let mut finished = outcome.clone();
                tokio::spawn(async move {
                    let _ = finished.wait_for(Option::is_some).await;
                    queued_tx.send_replace(true);
                });
            }
            inner.lock().active_prompt = Some(ActivePrompt {
                abort: task.abort_handle(),
                completed,
                queued,
                outcome,
            });
            if let Some(dispatched) = hooks.dispatched {
                let _ = dispatched.send(());
            }
            (task, completed_tx)
        };
        let mut task = task;
        let mut release = Release {
            inner: inner.clone(),
            abort: task.abort_handle(),
            completed: completed_tx,
            armed: true,
        };
        let released = match hooks.released {
            None => {
                let response = join(&inner, &mut task).await;
                close_segment(&inner);
                release.finish();
                drop(serialization);
                return response;
            }
            Some(released) => released,
        };
        tokio::select! {
            response = join(&inner, &mut task) => {
                close_segment(&inner);
                release.finish();
                drop(serialization);
                response
            }
            _ = released => {
                inner.lock().active_prompt = None;
                release.completed.send_replace(true);
                release.armed = false;
                drop(serialization);
                join(&inner, &mut task).await
            }
        }
    }

    /// `cancel`: `session/cancel` for the root session's prompt.
    pub async fn cancel(&self) -> Result<(), AcpError> {
        let inner = self.inner().clone();
        let _dispatch = inner.prompt_dispatch.clone().lock_owned().await;
        cancel(&inner).await
    }
}

async fn cancel(inner: &Arc<Inner>) -> Result<(), AcpError> {
    let started = AcpRuntime {
        inner: inner.clone(),
    }
    .started()?;
    let options = &inner.options;
    let mut payload = Map::new();
    payload.insert("sessionId".into(), json!(started.session_id));
    if let Some(meta) = &options.cancel_meta {
        payload.insert("_meta".into(), meta.clone());
    }
    let payload = Value::Object(payload);
    let (queued, completed, outcome, abort) = {
        let state = inner.lock();
        match &state.active_prompt {
            Some(prompt) => (
                Some(prompt.queued.clone()),
                Some(prompt.completed.clone()),
                Some(prompt.outcome.clone()),
                Some(prompt.abort.clone()),
            ),
            None => (None, None, None, None),
        }
    };
    let prompt_queued = || async {
        if let Some(mut queued) = queued.clone() {
            let _ = tokio::time::timeout(CANCEL_TIMEOUT, queued.wait_for(|queued| *queued)).await;
        }
    };
    if options.cancel_behavior != CancelBehavior::WaitForPrompt {
        if options.interrupt_prompt_on_cancel == Some(false) {
            prompt_queued().await;
            return inner.connection.notify("session/cancel", payload);
        }
        if let Some(abort) = abort {
            abort.abort();
        }
        // Written before a replacement prompt can reach the agent.
        let _ = inner.connection.notify("session/cancel", payload);
        return Ok(());
    }
    prompt_queued().await;
    inner.connection.notify("session/cancel", payload)?;
    let (Some(mut completed), Some(mut outcome)) = (completed, outcome) else {
        return Ok(());
    };
    let runtime = AcpRuntime {
        inner: inner.clone(),
    };
    let finished = tokio::time::timeout(CANCEL_TIMEOUT, async {
        let _ = outcome.wait_for(Option::is_some).await;
        let _ = completed.wait_for(|completed| *completed).await;
        if inner.lock().termination.is_none() {
            runtime.drain_events().await;
        }
        outcome.borrow().clone()
    })
    .await;
    match finished {
        Err(_) => {
            let error = AcpError::call(
                "session/cancel",
                "The ACP agent did not finish cancellation. Its process was stopped.",
            );
            runtime.retire(error.clone()).await;
            Err(error)
        }
        Ok(Some(Err(error))) => Err(error),
        Ok(_) => Ok(()),
    }
}

/// `joinPrompt`: an interrupted call reads as a cancelled prompt.
async fn join(
    inner: &Inner,
    task: &mut JoinHandle<Result<Value, AcpError>>,
) -> Result<Value, AcpError> {
    match task.await {
        Ok(outcome) => outcome,
        Err(_) if inner.options.cancel_behavior != CancelBehavior::WaitForPrompt => {
            Ok(json!({ "stopReason": "cancelled" }))
        }
        Err(_) => Err(AcpError::transport("The ACP prompt was interrupted")),
    }
}

fn close_segment(inner: &Inner) {
    let mut state = inner.lock();
    updates::close_assistant_segment(&mut state, &inner.events);
}

/// The prompt's release (upstream's `acquireUseRelease` release), which also runs when the
/// caller stops waiting: dropping the call's handle alone would leave it running on the agent
/// with no prompt a cancel can target.
struct Release {
    inner: Arc<Inner>,
    abort: tokio::task::AbortHandle,
    completed: watch::Sender<bool>,
    armed: bool,
}

impl Release {
    fn finish(&mut self) {
        self.armed = false;
        self.abort.abort();
        self.inner.lock().active_prompt = None;
        self.completed.send_replace(true);
    }
}

impl Drop for Release {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        self.finish();
        // A wait-for-prompt agent cannot be told the prompt is over, so it is stopped.
        if self.inner.options.cancel_behavior == CancelBehavior::WaitForPrompt
            && let Ok(handle) = tokio::runtime::Handle::try_current()
        {
            let runtime = AcpRuntime {
                inner: self.inner.clone(),
            };
            handle.spawn(async move {
                let error = AcpError::Transport {
                    operation: None,
                    method: Some("session/prompt".into()),
                    detail: Some(
                        "The ACP prompt stopped before the agent confirmed completion.".into(),
                    ),
                };
                runtime.retire(error).await;
            });
        }
    }
}
