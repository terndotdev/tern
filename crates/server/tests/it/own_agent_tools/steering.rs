//! Drive a real MCP send through a synthetic session that can decline a steer.
use super::delegated_wait::{delegate, turn};
use super::interrupt::wait_run;
use super::*;
use std::sync::Arc;
use tern_server::bridge::RpcError;
use tern_server_provider::Registry;
use tern_server_provider::adapter::{Answer, Opened, Operation, ProviderAdapter, SessionRuntime};
use tern_server_provider::error::{AdapterError, STEER_DECLINED};
use tokio::sync::mpsc;

struct Steering(fake_provider::FakeProvider, mpsc::UnboundedSender<Value>);

fn capabilities() -> Value {
    json!({"turns":{"supportsInterrupt":true,"supportsActiveSteering":true,
        "supportsSteeringByInterruptRestart":true,"supportsQueuedMessages":true}})
}

impl ProviderAdapter for Steering {
    fn name(&self) -> &'static str {
        self.0.name()
    }
    fn capabilities(&self, _: &str) -> Answer {
        Box::pin(async { Ok(capabilities()) })
    }
    fn plan_selection_transition(&self, id: &str, input: Value) -> Answer {
        self.0.plan_selection_transition(id, input)
    }
    fn open_session(&self, id: &str, input: Value) -> Answer<Arc<dyn SessionRuntime>> {
        let open = self.0.open_session(id, input);
        let seen = self.1.clone();
        Box::pin(async move {
            let inner = open.await?;
            let mut opened = inner.opened().clone();
            opened
                .provider_session
                .insert("capabilities".into(), capabilities());
            Ok(Arc::new(Session {
                inner,
                opened,
                seen,
            }) as Arc<dyn SessionRuntime>)
        })
    }
}

struct Session {
    inner: Arc<dyn SessionRuntime>,
    opened: Opened,
    seen: mpsc::UnboundedSender<Value>,
}

impl SessionRuntime for Session {
    fn adapter(&self) -> &'static str {
        self.inner.adapter()
    }
    fn id(&self) -> &str {
        self.inner.id()
    }
    fn opened(&self) -> &Opened {
        &self.opened
    }
    fn supports(&self, op: Operation) -> bool {
        matches!(op, Operation::SteerTurn) || self.inner.supports(op)
    }
    fn run(&self, op: Operation, input: Value) -> Answer {
        if !matches!(op, Operation::SteerTurn) {
            return self.inner.run(op, input);
        }
        let _ = self.seen.send(input.clone());
        Box::pin(async move {
            let mut error = RpcError::new(RpcError::INTERNAL, "synthetic steer failure");
            if input["message"]["text"]
                .as_str()
                .is_some_and(|text| text.contains("decline"))
            {
                error.data = Some(json!({"_tag":STEER_DECLINED}));
            }
            Err(AdapterError::Failed(error))
        })
    }
    fn context_window(&self, input: Value) -> Answer {
        self.inner.context_window(input)
    }
    fn close(&self) -> Answer<()> {
        self.inner.close()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn only_a_declined_steer_requeues_the_same_message_on_the_open_task() -> TestResult {
    let base = tempfile::tempdir()?;
    let (own, address) = start_own_with(base.path(), scratch_tools(base.path())).await?;
    let (events, received) = mpsc::channel(64);
    let (control, mut turns) = mpsc::unbounded_channel();
    let (seen, mut steers) = mpsc::unbounded_channel();
    let provider = Steering(
        fake_provider::FakeProvider::new(events, true, false, Some(control)),
        seen,
    );
    own.turns.attach(
        Arc::new(Registry::new().route("codex", Arc::new(provider))),
        received,
    );
    let mut socket = open(&address).await?;
    project(&mut socket, base.path(), "p-main", "Steering").await?;
    dispatch(&mut socket, thread("parent", "p-main", "Parent")).await?;
    dispatch(&mut socket, replay::message("parent", 1)).await?;
    let parent = turn(&mut turns, "parent").await?;
    let original = wait_run(&own, "parent", 1, "running").await?;
    let child = delegate(&own, &original, "steering").await?;
    let first = turn(&mut turns, &child).await?;
    wait_run(&own, &child, 1, "running").await?;
    let session = own.turns.mcp.session("parent").ok_or("missing parent")?;
    let token = session
        .authorization_header
        .strip_prefix("Bearer ")
        .ok_or("missing token")?;
    let mut client = McpClient::new(port(&address)?, token);
    client.open().await?;
    let task = tern_server_provider::ids::delegated_task_node("steering");
    for text in ["uncertain", "decline"] {
        let input = json!({"threadId":child,"message":text,"mode":"steer","clientRequestId":text});
        let sent = client
            .invoke("tern_thread_send", input.clone(), &[])
            .await?;
        let message = tokio::time::timeout(Duration::from_secs(5), steers.recv())
            .await?
            .ok_or("no steer")?;
        let id = &message["message"]["messageId"];
        assert_eq!(success(&sent)["messageId"], *id);
        replay::effects_done(own.db.path(), &child).await;
        let retry = client.invoke("tern_thread_send", input, &[]).await?;
        assert_eq!(success(&retry)["messageId"], *id);
        let records = own
            .threads
            .delegated_task("parent", &task)?
            .ok_or("missing task")?;
        assert_eq!(
            records["runs"].as_array().unwrap().len(),
            if text == "decline" { 2 } else { 1 }
        );
        if text == "decline" {
            let run = wait_run(&own, &child, 2, "queued").await?;
            assert_eq!(run["userMessageId"], *id);
        }
        assert!(steers.try_recv().is_err());
    }
    parent.finish("completed").await?;
    wait_run(&own, "parent", 1, "completed").await?;
    first.finish("completed").await?;
    let second = turn(&mut turns, &child).await?;
    second.finish("completed").await?;
    let wake = turn(&mut turns, "parent").await?;
    wake.finish("completed").await?;
    wait_run(&own, "parent", 2, "completed").await?;
    replay::effects_done(own.db.path(), "parent").await;
    Ok(())
}
