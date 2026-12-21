//! An idle logical session can outlive its managed or shadow app-server. Keep the
//! application session and MCP configuration, but resume the native thread
//! on the selected launch before submitting another turn.

use super::*;
use crate::adapter::Adapter;

pub(in crate::adapter) fn with_handoff(
    runtime: Arc<Runtime>,
    adapter: &Arc<Adapter>,
) -> Arc<dyn SessionRuntime> {
    if !runtime.shared.process.managed && runtime.shared.process.shadow.is_none() {
        return runtime;
    }
    Arc::new(RestartableSession {
        id: runtime.id().to_owned(),
        opened: runtime.opened.clone(),
        adapter: adapter.clone(),
        live: Arc::new(Mutex::new(Some(runtime))),
    })
}

struct RestartableSession {
    id: String,
    opened: Opened,
    adapter: Arc<Adapter>,
    live: Arc<Mutex<Option<Arc<Runtime>>>>,
}

impl SessionRuntime for RestartableSession {
    fn adapter(&self) -> &'static str {
        NAME
    }
    fn id(&self) -> &str {
        &self.id
    }
    fn opened(&self) -> &Opened {
        &self.opened
    }
    fn process_root(&self) -> Option<ProcessRoot> {
        self.live.try_lock().ok()?.as_ref()?.process_root()
    }

    fn supports(&self, op: Operation) -> bool {
        Runtime::supports_operation(op)
    }
    fn context_window(&self, _: Value) -> Answer {
        Box::pin(async { Ok(json!({"window":null,"reuse":false})) })
    }

    fn run(&self, op: Operation, input: Value) -> Answer {
        let live = self.live.clone();
        let adapter = self.adapter.clone();
        Box::pin(async move {
            let mut slot = live.lock().await;
            let mut runtime = slot.as_ref().ok_or(AdapterError::Closed)?.clone();
            let old = &runtime.shared;
            if let Some(binding) = &old.process.shadow {
                let state = old.state.lock().await;
                if state.closed {
                    if op == Operation::UnloadThread {
                        return Ok(Value::Null);
                    }
                    let resume = matches!(
                        op,
                        Operation::StartTurn | Operation::CompactThread | Operation::McpSignIn
                    );
                    if resume {
                        let native =
                            required(&input["providerThread"]["nativeThreadRef"], "nativeId")?;
                        if state.native_thread.as_deref() != Some(native) {
                            return Err(failure(
                                "The turn does not match the loaded Codex thread.",
                            ));
                        }
                    } else if !matches!(
                        op,
                        Operation::EnsureThread
                            | Operation::ResumeThread
                            | Operation::ForkThread
                            | Operation::ReadThreadSnapshot
                            | Operation::RollbackThread
                    ) {
                        return Err(AdapterError::Closed);
                    }
                    drop(state);
                    let process = adapter.shadow_process(&old.instance).await?;
                    if !process
                        .shadow
                        .as_ref()
                        .is_some_and(|next| next.home == binding.home)
                    {
                        return Err(AdapterError::Closed);
                    }
                    let next = Runtime::new(
                        old.id.clone(),
                        old.instance.clone(),
                        old.cwd.clone(),
                        process,
                        runtime.opened.clone(),
                        adapter.sink.clone(),
                        old.inputs.clone(),
                    );
                    if resume {
                        next.run(Operation::ResumeThread, input.clone()).await?;
                    }
                    *slot = Some(next.clone());
                    runtime = next;
                } else {
                    drop(state);
                }
                drop(slot);
                let result = runtime.run(op, input).await;
                if result.is_err()
                    || matches!(
                        op,
                        Operation::ReadThreadSnapshot
                            | Operation::RollbackThread
                            | Operation::UnloadThread
                    )
                {
                    runtime.release_idle_shadow().await;
                }
                return result;
            }
            if old
                .process
                .binding
                .as_ref()
                .is_some_and(|binding| binding.revoked())
            {
                return Err(AdapterError::Closed);
            }
            if matches!(
                op,
                Operation::EnsureThread
                    | Operation::ResumeThread
                    | Operation::StartTurn
                    | Operation::CompactThread
                    | Operation::ForkThread
            ) && old
                .process
                .binding
                .as_ref()
                .is_some_and(|b| !b.accepts_turns())
            {
                {
                    let state = old.state.lock().await;
                    if state.running.is_some() {
                        return Err(failure("The Codex thread is already running."));
                    }
                    if matches!(op, Operation::StartTurn | Operation::CompactThread) {
                        let native =
                            required(&input["providerThread"]["nativeThreadRef"], "nativeId")?;
                        if state.native_thread.as_deref() != Some(native) {
                            return Err(failure(
                                "The turn does not match the loaded Codex thread.",
                            ));
                        }
                    }
                }
                let process = adapter.process(&old.instance, &old.cwd).await?;
                if !process.managed {
                    return Err(AdapterError::Closed);
                }
                runtime.close().await?;
                let next = Runtime::new(
                    old.id.clone(),
                    old.instance.clone(),
                    old.cwd.clone(),
                    process,
                    runtime.opened.clone(),
                    adapter.sink.clone(),
                    old.inputs.clone(),
                );
                if matches!(op, Operation::StartTurn | Operation::CompactThread) {
                    next.run(Operation::ResumeThread, input.clone()).await?;
                }
                *slot = Some(next.clone());
                runtime = next;
            }
            drop(slot);
            runtime.run(op, input).await
        })
    }

    fn close(&self) -> Answer<()> {
        let live = self.live.clone();
        Box::pin(async move {
            let runtime = live.lock().await.take();
            if let Some(runtime) = runtime {
                runtime.close().await?;
            }
            Ok(())
        })
    }
}
