//! One `/ws` socket in own mode: Effect RPC messages answered in Rust, with
//! no upstream behind them.
//!
//! As upstream's RPC server does, a stream sends each chunk and waits for
//! the client's `Ack` before the next, sending what queued meanwhile as one
//! chunk; an `Interrupt` ends a call with an interrupt exit; and a method it
//! does not have ends with the defect `Unknown request tag: <tag>`.
//!
//! The socket belongs to the session that opened it, and closes when that session is revoked
//! or expires, as upstream's `awaitInvalidation` closes it.

use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use jiff::Timestamp;
use serde_json::Value;
use serde_json::value::RawValue;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{Mutex, broadcast, mpsc};
use tokio::task::AbortHandle;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;

use super::{Outcome, Own, config, providers, reads, scopes, shell, terminals, threads};
use crate::auth::Verified;
use crate::envelope::{self, RequestKey};
use crate::orchestration::shell::stream;
use crate::reads::{Outcome as ReadOutcome, Read};

const QUEUE: usize = 64;

/// Numbers each socket, as upstream's RPC server numbers its clients (`RpcClientId`).
static NEXT_CLIENT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
const DRAIN: Duration = Duration::from_secs(5);

/// A call still running.
struct Call {
    task: AbortHandle,
    /// Where a stream learns of the client's acks.
    acks: Option<mpsc::UnboundedSender<()>>,
}

struct Socket {
    own: Arc<Own>,
    /// The scopes of the session that opened the socket, as upstream captures them at the
    /// upgrade.
    scopes: Vec<String>,
    /// The session and the socket, which provider sign-in flows and client activity leases are
    /// keyed by.
    caller: providers::Caller,
    out: mpsc::Sender<Message>,
    /// A call leaves this map in the same critical section that sends its
    /// exit, so an `Interrupt` finds it here or finds it already ended.
    calls: Mutex<HashMap<RequestKey, Call>>,
}

impl Socket {
    async fn send(&self, text: String) {
        let _ = self.out.send(Message::text(text)).await;
    }

    /// Ends call `id` with `outcome`, unless it was interrupted first.
    async fn finish(&self, id: &RequestKey, outcome: Outcome) {
        let mut calls = self.calls.lock().await;
        if calls.remove(id).is_none() {
            return;
        }
        let exit = match &outcome {
            Ok(value) => envelope::success_exit(id, value),
            Err(error) => envelope::failure_exit(id, error),
        };
        self.send(exit).await;
    }

    /// Ends call `id` as `answer` says.
    async fn finish_answer(&self, id: &RequestKey, answer: threads::Answer) {
        match answer {
            threads::Answer::Exit(outcome) => self.finish(id, outcome).await,
            threads::Answer::Defect(defect) => self.finish_defect(id, &defect).await,
        }
    }

    /// Ends call `id` with a defect, unless it was interrupted first.
    async fn finish_defect(&self, id: &RequestKey, defect: &str) {
        let mut calls = self.calls.lock().await;
        if calls.remove(id).is_none() {
            return;
        }
        self.send(envelope::defect_exit(id, defect)).await;
    }
}

pub async fn serve<S>(socket: WebSocketStream<S>, own: Arc<Own>, verified: Verified)
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let Verified {
        session_id: session,
        scopes,
    } = verified;
    let access = own.access.clone();
    {
        let (access, session) = (access.clone(), session.clone());
        let _ = tokio::task::spawn_blocking(move || {
            access.mark_connected(&session, jiff::Timestamp::now().as_millisecond());
        })
        .await;
    }
    let invalidated = access.clone().invalidated(session.clone());
    tokio::pin!(invalidated);
    let (mut sink, mut stream) = socket.split();
    let (out, mut queue) = mpsc::channel::<Message>(QUEUE);
    let mut writer = tokio::spawn(async move {
        while let Some(message) = queue.recv().await {
            if sink.send(message).await.is_err() {
                return;
            }
        }
        let _ = sink.close().await;
    });
    let caller = providers::Caller {
        auth_session_id: session.clone(),
        rpc_client_id: NEXT_CLIENT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
    };
    let socket = Arc::new(Socket {
        own,
        scopes,
        caller,
        out,
        calls: Mutex::default(),
    });
    loop {
        let message = tokio::select! {
            message = stream.next() => message,
            () = &mut invalidated => {
                tracing::debug!(%session, "the session ended; closing its socket");
                break;
            }
        };
        let Some(Ok(message)) = message else { break };
        match message {
            Message::Text(text) => {
                for message in envelope::read_frame(&text).unwrap_or_default() {
                    receive(&socket, &message).await;
                }
            }
            Message::Close(_) => break,
            _ => {}
        }
    }
    access.mark_disconnected(&session);
    socket.own.providers.client_gone(&socket.caller);
    for (_, call) in socket.calls.lock().await.drain() {
        call.task.abort();
    }
    drop(socket);
    if tokio::time::timeout(DRAIN, &mut writer).await.is_err() {
        writer.abort();
    }
}

async fn receive(socket: &Arc<Socket>, message: &envelope::Message<'_>) {
    if message.is("Ping") {
        socket.send(envelope::PONG.to_owned()).await;
        return;
    }
    let Some(id) = &message.id else { return };
    if message.is("Ack") {
        if let Some(acks) = socket
            .calls
            .lock()
            .await
            .get(id)
            .and_then(|call| call.acks.as_ref())
        {
            let _ = acks.send(());
        }
        return;
    }
    if message.is("Interrupt") {
        let mut calls = socket.calls.lock().await;
        if let Some(call) = calls.remove(id) {
            call.task.abort();
            socket.send(envelope::interrupt_exit(id)).await;
        }
        return;
    }
    if !message.is("Request") {
        return;
    }
    let tag = message.method.as_deref().unwrap_or_default();
    let payload: Option<Box<RawValue>> = message.payload.map(ToOwned::to_owned);
    let decoded: Option<Value> = payload
        .as_ref()
        .filter(|_| scopes::reads_payload(tag))
        .and_then(|payload| serde_json::from_str(payload.get()).ok());
    if let Some(scope) = scopes::missing(tag, decoded.as_ref(), &socket.scopes) {
        socket
            .send(envelope::failure_exit(id, &scopes::refusal(&scope)))
            .await;
        return;
    }
    match tag {
        "server.probe" => {
            let answer = probe(Timestamp::now());
            socket.send(envelope::success_exit(id, &answer)).await;
        }
        "server.updateSettings" => {
            let input: Value = payload
                .and_then(|payload| serde_json::from_str(payload.get()).ok())
                .unwrap_or(Value::Null);
            start(socket, id, None, |socket, id, _| async move {
                let settings = &socket.own.settings;
                let outcome = settings
                    .update(&input)
                    .await
                    .map(|updated| settings.for_client(&updated));
                socket.finish(&id, outcome).await;
            })
            .await;
        }
        "projects.mutate" => {
            let input: Value = payload
                .and_then(|payload| serde_json::from_str(payload.get()).ok())
                .unwrap_or(Value::Null);
            start(socket, id, None, |socket, id, _| async move {
                let outcome = socket.own.projects.mutate(&input).await;
                socket.finish(&id, outcome).await;
            })
            .await;
        }
        "orchestration.dispatchCommand" => {
            let input: Value = payload
                .and_then(|payload| serde_json::from_str(payload.get()).ok())
                .unwrap_or(Value::Null);
            start(socket, id, None, |socket, id, _| async move {
                match socket.own.threads.dispatch_from_client(&input).await {
                    threads::Answer::Exit(outcome) => socket.finish(&id, outcome).await,
                    threads::Answer::Defect(defect) => socket.finish_defect(&id, &defect).await,
                }
            })
            .await;
        }
        "orchestration.launchThread" => {
            let input: Value = payload
                .and_then(|payload| serde_json::from_str(payload.get()).ok())
                .unwrap_or(Value::Null);
            start(socket, id, None, |socket, id, _| async move {
                match socket.own.threads.launch(&input).await {
                    threads::Answer::Exit(outcome) => socket.finish(&id, outcome).await,
                    threads::Answer::Defect(defect) => socket.finish_defect(&id, &defect).await,
                }
            })
            .await;
        }
        "attachments.createUploadUrl" | "assets.createUrl" => {
            let input: Option<Value> =
                payload.and_then(|payload| serde_json::from_str(payload.get()).ok());
            let method = tag.to_owned();
            start(socket, id, None, |socket, id, _| async move {
                let assets = socket.own.assets.clone();
                let answer = tokio::task::spawn_blocking(move || {
                    if method == "assets.createUrl" {
                        assets.create_url(input.as_ref())
                    } else {
                        assets.create_upload_url(input.as_ref())
                    }
                })
                .await;
                match answer {
                    Ok(Ok(value)) => socket.finish(&id, Ok(value)).await,
                    Ok(Err(crate::own::assets::Failure::Error(error))) => {
                        socket.finish(&id, Err(error)).await;
                    }
                    Ok(Err(crate::own::assets::Failure::Defect(defect))) => {
                        socket.finish_defect(&id, &defect).await;
                    }
                    Err(_) => {}
                }
            })
            .await;
        }
        "orchestration.getTurnItem"
        | "orchestration.getArchivedShellSnapshot"
        | "orchestration.searchThreads" => {
            let input: Option<Value> =
                payload.and_then(|payload| serde_json::from_str(payload.get()).ok());
            let method = tag.to_owned();
            start(socket, id, None, |socket, id, _| async move {
                let shell = socket.own.shell.clone();
                let answer = tokio::task::spawn_blocking(move || {
                    let input = input.as_ref();
                    match method.as_str() {
                        "orchestration.getTurnItem" => shell.turn_item(input),
                        "orchestration.getArchivedShellSnapshot" => shell.archived(input),
                        _ => {
                            let now = Timestamp::now().as_millisecond() as f64;
                            shell.search(input, now)
                        }
                    }
                })
                .await;
                match answer {
                    Ok(threads::Answer::Exit(outcome)) => socket.finish(&id, outcome).await,
                    Ok(threads::Answer::Defect(defect)) => socket.finish_defect(&id, &defect).await,
                    Err(_) => {}
                }
            })
            .await;
        }
        "vcs.listRefs" | "vcs.refreshStatus" | "vcs.switchRef" | "vcs.createRef" => {
            let input: Option<Value> =
                payload.and_then(|payload| serde_json::from_str(payload.get()).ok());
            let method = tag.to_owned();
            start(socket, id, None, |socket, id, _| async move {
                let vcs = socket.own.vcs.clone();
                let answer = tokio::task::spawn_blocking(move || {
                    let input = input.as_ref();
                    match method.as_str() {
                        "vcs.listRefs" => vcs.list_refs(input),
                        "vcs.refreshStatus" => vcs.refresh_status(input),
                        "vcs.switchRef" => vcs.switch_ref(input),
                        _ => vcs.create_ref(input),
                    }
                })
                .await;
                match answer {
                    Ok(threads::Answer::Exit(outcome)) => socket.finish(&id, outcome).await,
                    Ok(threads::Answer::Defect(defect)) => socket.finish_defect(&id, &defect).await,
                    Err(_) => {}
                }
            })
            .await;
        }
        "server.getHostResources"
        | "filesystem.browse"
        | "filesystem.getMetadata"
        | "projects.readFile"
        | "projects.listEntries"
        | "projects.listIgnoredFiles"
        | "projects.searchEntries"
        | "projects.searchContents" => {
            let read = match tag {
                "server.getHostResources" => Read::HostResources,
                "filesystem.browse" => Read::Browse,
                "filesystem.getMetadata" => Read::Metadata,
                "projects.readFile" => Read::ReadFile,
                "projects.listEntries" => Read::ListEntries,
                "projects.listIgnoredFiles" => Read::ListIgnoredFiles,
                "projects.searchEntries" => Read::SearchEntries,
                _ => Read::SearchContents,
            };
            let method = tag.to_owned();
            start(socket, id, None, |socket, id, _| async move {
                let reads = socket.own.file_reads.clone();
                match crate::reads::answer(read, payload.as_deref(), &reads).await {
                    ReadOutcome::Value(value) => socket.finish(&id, Ok(value)).await,
                    ReadOutcome::Failure(error) => socket.finish(&id, Err(error)).await,
                    ReadOutcome::Unanswered => {
                        let defect = format!("tern-server does not answer this {method} yet");
                        socket.finish_defect(&id, &defect).await;
                    }
                }
            })
            .await;
        }
        "orchestration.getTurnDiff" | "orchestration.getFullThreadDiff" => {
            let input: Option<Value> =
                payload.and_then(|payload| serde_json::from_str(payload.get()).ok());
            let method = tag.to_owned();
            start(socket, id, None, |socket, id, _| async move {
                let own = socket.own.clone();
                match own.turns.turn_diff(&own.legacy, &method, input).await {
                    threads::Answer::Exit(outcome) => socket.finish(&id, outcome).await,
                    threads::Answer::Defect(defect) => socket.finish_defect(&id, &defect).await,
                }
            })
            .await;
        }
        "git.runStackedAction" => {
            let input: Option<Value> =
                payload.and_then(|payload| serde_json::from_str(payload.get()).ok());
            let (acks, received) = mpsc::unbounded_channel();
            start(
                socket,
                id,
                Some((acks, received)),
                |socket, id, acks| async move {
                    if let Some(refused) = socket.own.vcs.git_action_refusal(input.as_ref()) {
                        return socket.finish_answer(&id, refused).await;
                    }
                    let acks = acks.expect("a stream has acks");
                    stream_provider(&socket, &id, "git.runStackedAction", input, acks).await;
                },
            )
            .await;
        }
        "git.preparePullRequestThread" => {
            let input: Option<Value> =
                payload.and_then(|payload| serde_json::from_str(payload.get()).ok());
            start(socket, id, None, |socket, id, _| async move {
                let answer = socket.own.vcs.prepare_pull_request_thread(input).await;
                socket.finish_answer(&id, answer).await;
            })
            .await;
        }
        "pullRequests.checks" | "git.resolvePullRequest" => {
            let input: Option<Value> =
                payload.and_then(|payload| serde_json::from_str(payload.get()).ok());
            let method = tag.to_owned();
            start(socket, id, None, |socket, id, _| async move {
                let vcs = socket.own.vcs.clone();
                let answer = if method == "pullRequests.checks" {
                    vcs.checks(input).await
                } else {
                    vcs.resolve_pull_request(input).await
                };
                match answer {
                    threads::Answer::Exit(outcome) => socket.finish(&id, outcome).await,
                    threads::Answer::Defect(defect) => socket.finish_defect(&id, &defect).await,
                }
            })
            .await;
        }
        "orchestration.subscribeShell" => {
            let input: Option<Value> =
                payload.and_then(|payload| serde_json::from_str(payload.get()).ok());
            match shell::refused_stream(input.as_ref()) {
                Some(threads::Answer::Exit(outcome)) => {
                    let exit = match &outcome {
                        Ok(value) => envelope::success_exit(id, value),
                        Err(error) => envelope::failure_exit(id, error),
                    };
                    socket.send(exit).await;
                    return;
                }
                Some(threads::Answer::Defect(defect)) => {
                    socket.send(envelope::defect_exit(id, &defect)).await;
                    return;
                }
                None => {}
            }
            let input = input.expect("a stream the payload allows has a payload");
            let (acks, received) = mpsc::unbounded_channel();
            start(
                socket,
                id,
                Some((acks, received)),
                |socket, id, acks| async move {
                    let db = socket.own.db.clone();
                    let enrichment = socket.own.shell.enrichment.clone();
                    let link = ShellLink { socket, id };
                    let acks = acks.expect("a stream has acks");
                    stream::run(link, acks, db, enrichment, input).await;
                },
            )
            .await;
        }
        "orchestration.subscribeThread" => {
            let input = payload
                .and_then(|payload| serde_json::from_str::<Value>(payload.get()).ok())
                .as_ref()
                .and_then(reads::SubscribeInput::read);
            let Some(input) = input else {
                let defect = "orchestration.subscribeThread payload does not match its schema";
                socket.send(envelope::defect_exit(id, defect)).await;
                return;
            };
            let (acks, received) = mpsc::unbounded_channel();
            start(
                socket,
                id,
                Some((acks, received)),
                |socket, id, acks| async move {
                    stream_thread(&socket, &id, input, acks.expect("a stream has acks")).await;
                },
            )
            .await;
        }
        "orchestration.subscribeCommandOutput" => {
            let input = payload
                .and_then(|payload| serde_json::from_str::<Value>(payload.get()).ok())
                .and_then(|input| {
                    let id = |key: &str| {
                        let id = input.get(key)?.as_str()?;
                        let trimmed = crate::orchestration::schema::js_trim(id);
                        (!trimmed.is_empty() && trimmed.len() == id.len()).then(|| id.to_owned())
                    };
                    Some((id("threadId")?, id("itemId")?))
                });
            let Some((thread_id, item_id)) = input else {
                let defect =
                    "orchestration.subscribeCommandOutput payload does not match its schema";
                socket.send(envelope::defect_exit(id, defect)).await;
                return;
            };
            let (acks, received) = mpsc::unbounded_channel();
            start(
                socket,
                id,
                Some((acks, received)),
                |socket, id, acks| async move {
                    let acks = acks.expect("a stream has acks");
                    stream_command_output(&socket, &id, &thread_id, &item_id, acks).await;
                },
            )
            .await;
        }
        "orchestration.subscribePromptSuggestion" => {
            let thread_id = payload
                .and_then(|payload| serde_json::from_str::<Value>(payload.get()).ok())
                .and_then(|input| {
                    let id = input.get("threadId")?.as_str()?;
                    let trimmed = crate::orchestration::schema::js_trim(id);
                    (!trimmed.is_empty() && trimmed.len() == id.len()).then(|| id.to_owned())
                });
            let Some(thread_id) = thread_id else {
                let defect =
                    "orchestration.subscribePromptSuggestion payload does not match its schema";
                socket.send(envelope::defect_exit(id, defect)).await;
                return;
            };
            let (acks, received) = mpsc::unbounded_channel();
            start(
                socket,
                id,
                Some((acks, received)),
                |socket, id, acks| async move {
                    stream_suggestion(&socket, &id, &thread_id, acks.expect("a stream has acks"))
                        .await;
                },
            )
            .await;
        }
        "server.refreshProviders"
        | "server.reportClientActivity"
        | "provider.consumeResetCredit"
        | "provider.auth.start"
        | "provider.auth.respond"
        | "provider.auth.cancel"
        | "provider.auth.removeMethod"
        | "provider.auth.logout"
        | "provider.install.start"
        | "provider.install.cancel"
        | "provider.install.remove"
        | "device.configure"
        | "device.list"
        | "device.open"
        | "device.close"
        | "device.shutdown"
        | "device.detail"
        | "device.action" => {
            let input: Option<Value> =
                payload.and_then(|payload| serde_json::from_str(payload.get()).ok());
            let method = tag.to_owned();
            start(socket, id, None, |socket, id, _| async move {
                let answer = socket
                    .own
                    .providers
                    .call(&method, input, &socket.caller)
                    .await;
                socket.finish_answer(&id, answer).await;
            })
            .await;
        }
        "terminal.open" | "terminal.write" | "terminal.resize" | "terminal.clear"
        | "terminal.close" => {
            let input: Option<Value> =
                payload.and_then(|payload| serde_json::from_str(payload.get()).ok());
            let method = tag.to_owned();
            start(socket, id, None, |socket, id, _| async move {
                call_terminal(&socket, &id, &method, input).await;
            })
            .await;
        }
        "preview.stopLocalServer" => {
            let input: Option<Value> =
                payload.and_then(|payload| serde_json::from_str(payload.get()).ok());
            start(socket, id, None, |socket, id, _| async move {
                call_stop_local_server(&socket, &id, input).await;
            })
            .await;
        }
        "terminal.attach" => {
            let input: Option<Value> =
                payload.and_then(|payload| serde_json::from_str(payload.get()).ok());
            let (acks, received) = mpsc::unbounded_channel();
            start(
                socket,
                id,
                Some((acks, received)),
                |socket, id, acks| async move {
                    stream_terminal_attach(&socket, &id, input, acks.expect("a stream has acks"))
                        .await;
                },
            )
            .await;
        }
        "terminal.observe" => {
            let input: Option<Value> =
                payload.and_then(|payload| serde_json::from_str(payload.get()).ok());
            let (acks, received) = mpsc::unbounded_channel();
            start(
                socket,
                id,
                Some((acks, received)),
                |socket, id, acks| async move {
                    stream_terminal_observe(&socket, &id, input, acks.expect("a stream has acks"))
                        .await;
                },
            )
            .await;
        }
        "subscribeTerminalMetadata" => {
            let (acks, received) = mpsc::unbounded_channel();
            start(
                socket,
                id,
                Some((acks, received)),
                |socket, id, acks| async move {
                    stream_terminal_metadata(&socket, &id, acks.expect("a stream has acks")).await;
                },
            )
            .await;
        }
        "subscribeDiscoveredLocalServers" => {
            let input: Option<Value> =
                payload.and_then(|payload| serde_json::from_str(payload.get()).ok());
            let (acks, received) = mpsc::unbounded_channel();
            start(
                socket,
                id,
                Some((acks, received)),
                |socket, id, acks| async move {
                    stream_discovered_local_servers(
                        &socket,
                        &id,
                        input,
                        acks.expect("a stream has acks"),
                    )
                    .await;
                },
            )
            .await;
        }
        "provider.mcpSignIn.start" | "provider.mcpSignIn.complete" => {
            let input: Option<Value> =
                payload.and_then(|payload| serde_json::from_str(payload.get()).ok());
            let begin = tag == "provider.mcpSignIn.start";
            start(socket, id, None, |socket, id, _| async move {
                let own = &socket.own;
                let answer = providers::mcp_sign_in(&own.turns, input, begin).await;
                socket.finish_answer(&id, answer).await;
            })
            .await;
        }
        "provider.auth.subscribe" | "provider.install.subscribe" | "subscribeDeviceState" => {
            let input: Option<Value> =
                payload.and_then(|payload| serde_json::from_str(payload.get()).ok());
            let method = tag.to_owned();
            let (acks, received) = mpsc::unbounded_channel();
            start(
                socket,
                id,
                Some((acks, received)),
                |socket, id, acks| async move {
                    let acks = acks.expect("a stream has acks");
                    stream_provider(&socket, &id, &method, input, acks).await;
                },
            )
            .await;
        }
        "scheduledTasks.upsert"
        | "scheduledTasks.setEnabled"
        | "scheduledTasks.delete"
        | "scheduledTasks.runNow" => {
            let input: Value = payload
                .and_then(|payload| serde_json::from_str(payload.get()).ok())
                .unwrap_or(Value::Null);
            let method = tag.to_owned();
            start(socket, id, None, |socket, id, _| async move {
                let tasks = socket.own.scheduled_tasks.clone();
                let answer = match method.as_str() {
                    "scheduledTasks.upsert" => tasks.upsert(&input).await,
                    "scheduledTasks.setEnabled" => tasks.set_enabled(&input).await,
                    "scheduledTasks.delete" => tasks.delete(&input).await,
                    _ => tasks.run_now(&input).await,
                };
                socket.finish_answer(&id, answer).await;
            })
            .await;
        }
        "scheduledTasks.subscribe" => {
            let (acks, received) = mpsc::unbounded_channel();
            start(
                socket,
                id,
                Some((acks, received)),
                |socket, id, acks| async move {
                    stream_scheduled_tasks(&socket, &id, acks.expect("a stream has acks")).await;
                },
            )
            .await;
        }
        "subscribeServerConfig" => {
            let (acks, received) = mpsc::unbounded_channel();
            start(
                socket,
                id,
                Some((acks, received)),
                |socket, id, acks| async move {
                    stream_config(&socket, &id, acks.expect("a stream has acks")).await;
                },
            )
            .await;
        }
        other => {
            let defect = format!("Unknown request tag: {other}");
            socket.send(envelope::defect_exit(id, &defect)).await;
        }
    }
}

type Acks = (mpsc::UnboundedSender<()>, mpsc::UnboundedReceiver<()>);

/// A shell stream's way to the client, which ends a stream that stops with upstream's error for
/// the reason (`shell::stream_end`).
struct ShellLink {
    socket: Arc<Socket>,
    id: RequestKey,
}

impl stream::Link for ShellLink {
    async fn chunk(&self, values: Vec<Value>) {
        self.socket.send(envelope::chunk(&self.id, &values)).await;
    }

    async fn finish(&self) {
        self.socket.finish(&self.id, Ok(Value::Null)).await;
    }

    async fn stop(&self, why: stream::Stop, streaming: bool) {
        tracing::debug!(?why, id = %self.id, "shell stream ended");
        match shell::stream_end(why, streaming) {
            threads::Answer::Exit(outcome) => self.socket.finish(&self.id, outcome).await,
            threads::Answer::Defect(defect) => self.socket.finish_defect(&self.id, &defect).await,
        }
    }
}

async fn start<F, Fut>(socket: &Arc<Socket>, id: &RequestKey, acks: Option<Acks>, run: F)
where
    F: FnOnce(Arc<Socket>, RequestKey, Option<mpsc::UnboundedReceiver<()>>) -> Fut,
    Fut: Future<Output = ()> + Send + 'static,
{
    let (sender, receiver) = match acks {
        Some((sender, receiver)) => (Some(sender), Some(receiver)),
        None => (None, None),
    };
    let mut calls = socket.calls.lock().await;
    let task = tokio::spawn(run(socket.clone(), id.clone(), receiver));
    calls.insert(
        id.clone(),
        Call {
            task: task.abort_handle(),
            acks: sender,
        },
    );
}

/// A provider stream the bridge runs (`provider.auth.subscribe`, `provider.install.subscribe`):
/// its elements, one chunk per ack with what queued meanwhile, then its end.
async fn stream_provider(
    socket: &Arc<Socket>,
    id: &RequestKey,
    method: &str,
    input: Option<Value>,
    mut acks: mpsc::UnboundedReceiver<()>,
) {
    let mut subscription = match socket
        .own
        .providers
        .subscribe(method, input, &socket.caller)
        .await
    {
        Ok(subscription) => subscription,
        Err(answer) => return socket.finish_answer(id, answer).await,
    };
    loop {
        let Some(first) = subscription.events.recv().await else {
            return socket
                .finish_defect(id, "the provider bridge stopped the stream")
                .await;
        };
        let mut items = Vec::new();
        let mut end = None;
        let mut next = Some(first);
        while let Some(event) = next.take() {
            match event {
                providers::StreamEvent::Item(item) => items.push(item),
                providers::StreamEvent::End(answer) => {
                    end = Some(answer);
                    break;
                }
            }
            next = subscription.events.try_recv().ok();
        }
        if !items.is_empty() {
            socket.send(envelope::chunk(id, &items)).await;
            if acks.recv().await.is_none() {
                return;
            }
        }
        if let Some(answer) = end {
            return socket.finish_answer(id, answer).await;
        }
    }
}

/// `upstream`'s `PROVIDER_STATUS_DEBOUNCE_MS`: provider changes within it send one update.
const PROVIDER_STATUS_DEBOUNCE: Duration = Duration::from_millis(200);

/// The config snapshot, then each settings change and each change of the providers, one chunk
/// per ack, until interrupted. A provider list equal to the last one sent sends nothing.
async fn stream_config(socket: &Socket, id: &RequestKey, mut acks: mpsc::UnboundedReceiver<()>) {
    // Subscribed before the snapshot is read, so no change falls between.
    let mut changes = socket.own.settings.subscribe();
    let mut provider_changes = socket.own.providers.changes();
    provider_changes.borrow_and_update();
    let snapshot = config::snapshot(&socket.own);
    let mut last_providers = snapshot["config"]["providers"].clone();
    socket.send(envelope::chunk(id, &[snapshot])).await;
    let mut in_flight = true;
    let mut pending: Vec<Value> = Vec::new();
    let mut providers_due: Option<tokio::time::Instant> = None;
    loop {
        if !in_flight && !pending.is_empty() {
            socket.send(envelope::chunk(id, &pending)).await;
            pending.clear();
            in_flight = true;
        }
        tokio::select! {
            ack = acks.recv(), if in_flight => {
                if ack.is_none() {
                    return;
                }
                in_flight = false;
            }
            settings = next_change(&socket.own, &mut changes) => {
                let Some(settings) = settings else { return };
                let shown = socket.own.settings.for_client(&settings);
                pending.push(config::settings_updated(shown));
            }
            changed = provider_changes.changed(), if providers_due.is_none() => {
                if changed.is_ok() {
                    providers_due = Some(tokio::time::Instant::now() + PROVIDER_STATUS_DEBOUNCE);
                }
            }
            () = tokio::time::sleep_until(providers_due.unwrap_or_else(tokio::time::Instant::now)),
                if providers_due.is_some() =>
            {
                providers_due = None;
                provider_changes.borrow_and_update();
                let providers = socket.own.providers.current();
                if providers != last_providers {
                    last_providers = providers.clone();
                    pending.push(config::provider_statuses(providers));
                }
            }
        }
    }
}

async fn next_change(own: &Own, changes: &mut broadcast::Receiver<Value>) -> Option<Value> {
    match changes.recv().await {
        Ok(settings) => Some(settings),
        // Only the latest settings matter to a client that fell behind.
        Err(broadcast::error::RecvError::Lagged(_)) => Some(own.settings.current()),
        Err(broadcast::error::RecvError::Closed) => None,
    }
}

/// `scheduledTasks.subscribe`: the task list, then the list again whenever a write changed it,
/// one chunk per ack with only the latest. Webhook URLs start agents, so a session that may not
/// operate gets the tasks without them, as upstream's `withVisibleWebhookUrls` does.
async fn stream_scheduled_tasks(
    socket: &Socket,
    id: &RequestKey,
    mut acks: mpsc::UnboundedReceiver<()>,
) {
    let operates = socket
        .scopes
        .iter()
        .any(|scope| scope == "orchestration:operate");
    // Watched before the first read, so a write after it is not missed.
    let mut changes = socket.own.db.changes();
    changes.borrow_and_update();
    let read = || {
        let tasks = socket.own.scheduled_tasks.clone();
        async move {
            tokio::task::spawn_blocking(move || tasks.list())
                .await
                .unwrap_or_else(|error| {
                    Err(crate::own::scheduled_tasks::TaskError {
                        message: error.to_string(),
                        task_id: None,
                    })
                })
        }
    };
    let mut last: Option<Value> = None;
    loop {
        let mut list = match read().await {
            Ok(list) => list,
            Err(error) => return socket.finish(id, Err(error.to_json())).await,
        };
        if !operates && let Some(Value::Array(tasks)) = list.get_mut("tasks") {
            for task in tasks {
                if let Some(task) = task.as_object_mut() {
                    task.shift_remove("webhook");
                }
            }
        }
        if last.as_ref() != Some(&list) {
            socket
                .send(envelope::chunk(id, std::slice::from_ref(&list)))
                .await;
            last = Some(list);
            if acks.recv().await.is_none() {
                return;
            }
        }
        if changes.changed().await.is_err() {
            return;
        }
    }
}

/// `orchestration.subscribePromptSuggestion`: the thread's latest predicted next prompt, or
/// `null`, then each different one, one chunk per ack. A suggestion can outlive a deleted
/// thread, so it is sent only while the thread is not deleted.
async fn stream_suggestion(
    socket: &Socket,
    id: &RequestKey,
    thread_id: &str,
    mut acks: mpsc::UnboundedReceiver<()>,
) {
    let mut suggestions = socket.own.turns.suggestions();
    let mut last: Option<Value> = None;
    loop {
        let current = suggestions
            .borrow_and_update()
            .iter()
            .find(|(thread, _)| thread == thread_id)
            .map(|(_, suggestion)| suggestion.clone())
            .unwrap_or(Value::Null);
        let current = if current.is_null() {
            current
        } else {
            let db = socket.own.db.clone();
            let thread = thread_id.to_owned();
            let live = tokio::task::spawn_blocking(move || {
                db.read::<_, rusqlite::Error>(|connection| {
                    connection
                        .prepare_cached(
                            "SELECT deleted_at IS NULL FROM orchestration_v2_projection_threads \
                             WHERE thread_id = ?1",
                        )?
                        .query_row([&thread], |row| row.get::<_, bool>(0))
                })
            })
            .await;
            if matches!(live, Ok(Ok(true))) {
                current
            } else {
                Value::Null
            }
        };
        if last.as_ref() != Some(&current) {
            socket
                .send(envelope::chunk(id, std::slice::from_ref(&current)))
                .await;
            last = Some(current);
            if acks.recv().await.is_none() {
                return;
            }
        }
        if suggestions.changed().await.is_err() {
            return;
        }
    }
}

/// `orchestration.subscribeCommandOutput`: the command's stored output as a `replace` frame,
/// again whenever it changes, at most every 100 ms, and last once the command settled.
async fn stream_command_output(
    socket: &Socket,
    id: &RequestKey,
    thread_id: &str,
    item_id: &str,
    mut acks: mpsc::UnboundedReceiver<()>,
) {
    use crate::own::command_output::{self, FRAME_INTERVAL, Follow};
    let db = socket.own.db.clone();
    // Watched before the first read, so a change after it is not missed.
    let mut changes = db.changes();
    changes.borrow_and_update();
    let read = || {
        let (db, thread, item) = (db.clone(), thread_id.to_owned(), item_id.to_owned());
        async move {
            tokio::task::spawn_blocking(move || command_output::read_item(&db, &thread, &item))
                .await
                .unwrap_or_else(|error| Err(error.to_string()))
        }
    };
    let failed = |error: String| {
        command_output::error(thread_id, "Failed to read command output.", Some(error))
    };
    let item = match read().await {
        Ok(item) => item,
        Err(error) => return socket.finish(id, Err(failed(error))).await,
    };
    // Non-command rows would hold output subscriptions open forever.
    let kind = item.as_ref().and_then(|item| item.get("type")?.as_str());
    if kind != Some("command_execution") {
        let error = command_output::error(thread_id, "No such command.", None);
        return socket.finish(id, Err(error)).await;
    }
    let mut follow = Follow::default();
    follow.observe(item.as_ref());
    let mut last_frame: Option<tokio::time::Instant> = None;
    loop {
        if let Some(at) = last_frame
            && at.elapsed() < FRAME_INTERVAL
        {
            tokio::time::sleep(FRAME_INTERVAL - at.elapsed()).await;
        }
        last_frame = Some(tokio::time::Instant::now());
        socket.send(envelope::chunk(id, &[follow.frame()])).await;
        if follow.settled() {
            return socket.finish(id, Ok(Value::Null)).await;
        }
        if acks.recv().await.is_none() {
            return;
        }
        loop {
            if changes.changed().await.is_err() {
                return;
            }
            match read().await {
                Ok(item) if follow.observe(item.as_ref()) => break,
                Ok(_) => {}
                Err(error) => return socket.finish(id, Err(failed(error))).await,
            }
        }
    }
}

/// `orchestration.subscribeThread`: what the subscription opens with, the completion marker,
/// then the thread's events as they commit, one chunk per ack.
async fn stream_thread(
    socket: &Socket,
    id: &RequestKey,
    input: reads::SubscribeInput,
    mut acks: mpsc::UnboundedReceiver<()>,
) {
    let reads = socket.own.reads.clone();
    let _viewing = reads.viewers.view(&input.thread_id);
    // Watched before the first read, so a commit after it wakes the tail.
    let mut changes = reads.changes();
    changes.borrow_and_update();
    let opening = {
        let reads = reads.clone();
        let input = input.clone();
        tokio::task::spawn_blocking(move || reads.open(&input)).await
    };
    let opening = match opening {
        Ok(Ok(opening)) => opening,
        Ok(Err(error)) => {
            socket.finish(id, Err(error)).await;
            return;
        }
        Err(_) => return,
    };
    let mut cursor = opening.cursor;
    // What is not sent yet, and whether a chunk waits for its ack.
    let mut pending = opening.items;
    let mut in_flight = false;
    // The marker follows the opening items once the client has them.
    let mut marker_due = input.completion_marker && !pending.is_empty();
    if input.completion_marker && pending.is_empty() {
        pending.push(serde_json::json!({ "kind": "synchronized" }));
    }
    loop {
        if !in_flight && !pending.is_empty() {
            socket.send(envelope::chunk(id, &pending)).await;
            pending.clear();
            in_flight = true;
            continue;
        }
        tokio::select! {
            ack = acks.recv(), if in_flight => {
                if ack.is_none() {
                    return;
                }
                in_flight = false;
                if marker_due {
                    marker_due = false;
                    pending.insert(0, serde_json::json!({ "kind": "synchronized" }));
                }
            }
            // Each commit is read as it lands, so only what one commit wrote is coalesced, as
            // upstream coalesces within a short window; unacknowledged items wait in `pending`.
            changed = changes.changed() => {
                if changed.is_err() {
                    return;
                }
                changes.borrow_and_update();
                let read = {
                    let reads = reads.clone();
                    let thread_id = input.thread_id.clone();
                    tokio::task::spawn_blocking(move || reads.live(&thread_id, cursor)).await
                };
                match read {
                    Ok(Ok((events, next))) => {
                        cursor = next;
                        pending.extend(events);
                    }
                    Ok(Err(error)) => {
                        socket.finish(id, Err(error)).await;
                        return;
                    }
                    Err(_) => return,
                }
                if let Some(error) = reads::overflow(&input.thread_id, &pending) {
                    socket.finish(id, Err(error)).await;
                    return;
                }
            }
        }
    }
}

/// `server.probe`'s answer, with the time as JavaScript's `toISOString`
/// writes it: UTC with milliseconds, as upstream's `DateTime.formatIso`.
fn probe(now: Timestamp) -> Value {
    serde_json::json!({ "serverTime": now.strftime("%Y-%m-%dT%H:%M:%S%.3fZ").to_string() })
}

fn terminal_viewer_id(socket: &Socket) -> String {
    format!("own:{}", socket.caller.rpc_client_id)
}

async fn finish_terminal_error(
    socket: &Socket,
    id: &RequestKey,
    error: terminals::manager::TerminalError,
) {
    match error {
        terminals::manager::TerminalError::Defect(defect) => {
            socket.finish_defect(id, &defect).await;
        }
        other => socket.finish(id, Err(other.to_wire_json())).await,
    }
}

async fn prepare_terminal_worktree(
    own: &Own,
    thread_id: &str,
    cwd: Option<&str>,
    worktree_path: &mut Option<String>,
) {
    let db = own.db.clone();
    let thread = thread_id.to_owned();
    let Ok(Ok(Some(wt))) =
        tokio::task::spawn_blocking(move || super::thread_worktree(&db, &thread)).await
    else {
        return;
    };
    let candidate = cwd.unwrap_or(&wt);
    let resolved = if Path::new(candidate).is_absolute() {
        candidate.to_owned()
    } else {
        own.cwd.join(candidate).to_string_lossy().into_owned()
    };
    if tern_server_files::node::is_within_root(&resolved, &wt) {
        *worktree_path = Some(wt);
    }
}

async fn call_terminal(socket: &Socket, id: &RequestKey, method: &str, input: Option<Value>) {
    let viewer = terminal_viewer_id(socket);
    match method {
        "terminal.open" => match terminals::manager::decode_open_input(input.as_ref()) {
            Ok(mut open) => {
                prepare_terminal_worktree(
                    &socket.own,
                    &open.thread_id,
                    Some(&open.cwd),
                    &mut open.worktree_path,
                )
                .await;
                match socket.own.terminals.open(open).await {
                    Ok(snapshot) => socket.finish(id, Ok(snapshot)).await,
                    Err(error) => finish_terminal_error(socket, id, error).await,
                }
            }
            Err(error) => finish_terminal_error(socket, id, error).await,
        },
        "terminal.write" => match terminals::manager::decode_write_input(input.as_ref()) {
            Ok(write) => match socket.own.terminals.write(write, Some(&viewer)).await {
                Ok(()) => socket.finish(id, Ok(Value::Null)).await,
                Err(error) => finish_terminal_error(socket, id, error).await,
            },
            Err(error) => finish_terminal_error(socket, id, error).await,
        },
        "terminal.resize" => match terminals::manager::decode_resize_input(input.as_ref()) {
            Ok(resize) => match socket.own.terminals.resize(resize, Some(&viewer)).await {
                Ok(()) => socket.finish(id, Ok(Value::Null)).await,
                Err(error) => finish_terminal_error(socket, id, error).await,
            },
            Err(error) => finish_terminal_error(socket, id, error).await,
        },
        "terminal.clear" => match terminals::manager::decode_clear_input(input.as_ref()) {
            Ok(clear) => match socket.own.terminals.clear(clear).await {
                Ok(()) => socket.finish(id, Ok(Value::Null)).await,
                Err(error) => finish_terminal_error(socket, id, error).await,
            },
            Err(error) => finish_terminal_error(socket, id, error).await,
        },
        "terminal.close" => match terminals::manager::decode_close_input(input.as_ref()) {
            Ok(close) => match socket.own.terminals.close(close).await {
                Ok(()) => socket.finish(id, Ok(Value::Null)).await,
                Err(error) => finish_terminal_error(socket, id, error).await,
            },
            Err(error) => finish_terminal_error(socket, id, error).await,
        },
        _ => {}
    }
}

async fn call_stop_local_server(socket: &Socket, id: &RequestKey, input: Option<Value>) {
    let parsed = input.as_ref().and_then(|v| {
        let obj = v.as_object()?;
        let pid = obj.get("pid")?.as_u64()?;
        let port = obj.get("port")?.as_u64()?;
        let pid = u32::try_from(pid).ok().filter(|&p| p > 0)?;
        let port = u16::try_from(port).ok().filter(|&p| p > 0)?;
        Some((pid, port))
    });
    let Some((pid, port)) = parsed else {
        socket
            .finish_defect(
                id,
                "preview.stopLocalServer payload does not match its schema",
            )
            .await;
        return;
    };
    match socket.own.ports.stop_server(pid, port).await {
        Ok(()) => socket.finish(id, Ok(Value::Null)).await,
        Err(error) => socket.finish(id, Err(error.to_wire_json())).await,
    }
}

const TERMINAL_MAX_PENDING_CHUNKS: usize = 8;
const TERMINAL_MAX_PENDING_BYTES: usize = 64 * 1024;
const TERMINAL_MAX_QUEUED_BYTES: usize = 8 * 1024 * 1024;
const TERMINAL_EVENT_OVERHEAD: usize = 128;
const TERMINAL_OUTPUT_COALESCE: Duration = Duration::from_millis(2);

fn terminal_event_size(event: &Value) -> usize {
    let str_len = |key: &str| event.get(key).and_then(Value::as_str).map_or(0, str::len);
    let base = TERMINAL_EVENT_OVERHEAD + str_len("threadId") + str_len("terminalId");
    match event.get("type").and_then(Value::as_str) {
        Some("output") => base + str_len("data"),
        Some("error") => base + str_len("message"),
        Some("activity") => base + str_len("label"),
        Some("cleared") => base + str_len("pendingControlSequence"),
        _ => {
            if let Some(snap) = event.get("snapshot").and_then(Value::as_object) {
                let s = |key: &str| snap.get(key).and_then(Value::as_str).map_or(0, str::len);
                base + s("threadId")
                    + s("terminalId")
                    + s("history")
                    + s("cwd")
                    + s("worktreePath")
                    + s("label")
            } else {
                base
            }
        }
    }
}

fn terminal_window_full(in_flight: &VecDeque<usize>, in_flight_bytes: usize) -> bool {
    in_flight.len() >= TERMINAL_MAX_PENDING_CHUNKS || in_flight_bytes >= TERMINAL_MAX_PENDING_BYTES
}

async fn stream_terminal_attach(
    socket: &Socket,
    id: &RequestKey,
    input: Option<Value>,
    acks: mpsc::UnboundedReceiver<()>,
) {
    let mut attach = match terminals::manager::decode_attach_input(input.as_ref()) {
        Ok(attach) => attach,
        Err(error) => return finish_terminal_error(socket, id, error).await,
    };
    prepare_terminal_worktree(
        &socket.own,
        &attach.thread_id,
        attach.cwd.as_deref(),
        &mut attach.worktree_path,
    )
    .await;
    let thread_id = attach.thread_id.clone();
    let terminal_id = attach.terminal_id.clone();
    let supports_seq = attach.supports_snapshot_sequence_state;
    let viewer = terminal_viewer_id(socket);
    match socket.own.terminals.attach_stream(attach, &viewer).await {
        Ok(stream) => {
            pump_terminal_stream(
                socket,
                id,
                stream,
                acks,
                &thread_id,
                &terminal_id,
                supports_seq,
            )
            .await
        }
        Err(error) => finish_terminal_error(socket, id, error).await,
    }
}

async fn stream_terminal_observe(
    socket: &Socket,
    id: &RequestKey,
    input: Option<Value>,
    acks: mpsc::UnboundedReceiver<()>,
) {
    let observe = match terminals::manager::decode_observe_input(input.as_ref()) {
        Ok(observe) => observe,
        Err(error) => return finish_terminal_error(socket, id, error).await,
    };
    let thread_id = observe.thread_id.clone();
    let terminal_id = observe.terminal_id.clone();
    let supports_seq = observe.supports_snapshot_sequence_state;
    match socket.own.terminals.observe_stream(observe).await {
        Ok(stream) => {
            pump_terminal_stream(
                socket,
                id,
                stream,
                acks,
                &thread_id,
                &terminal_id,
                supports_seq,
            )
            .await
        }
        Err(error) => finish_terminal_error(socket, id, error).await,
    }
}

async fn pump_terminal_stream(
    socket: &Socket,
    id: &RequestKey,
    mut stream: terminals::manager::AttachStream,
    mut acks: mpsc::UnboundedReceiver<()>,
    thread_id: &str,
    terminal_id: &str,
    supports_seq: bool,
) {
    let mut in_flight: VecDeque<usize> = VecDeque::new();
    let mut in_flight_bytes: usize = 0;

    let initial = std::mem::replace(&mut stream.initial, Value::Null);
    let initial_size = TERMINAL_EVENT_OVERHEAD + terminal_event_size(&initial);
    socket.send(envelope::chunk(id, &[initial])).await;
    in_flight.push_back(initial_size);
    in_flight_bytes += initial_size;

    let mut pending: VecDeque<(Value, usize)> = VecDeque::new();
    let mut queued_bytes: usize = 0;
    let mut lifecycle_count: usize = 0;
    let mut stream_ended = false;
    let mut resync_floor: Option<u64> = None;
    let mut last_send = tokio::time::Instant::now() - TERMINAL_OUTPUT_COALESCE;

    loop {
        while let Ok(()) = acks.try_recv() {
            if let Some(sz) = in_flight.pop_front() {
                in_flight_bytes = in_flight_bytes.saturating_sub(sz);
            }
        }

        if stream_ended && pending.is_empty() {
            socket.finish(id, Ok(Value::Null)).await;
            return;
        }

        let urgent = lifecycle_count > 0 || queued_bytes >= TERMINAL_MAX_PENDING_BYTES;
        if !pending.is_empty() && !terminal_window_full(&in_flight, in_flight_bytes) {
            let now = tokio::time::Instant::now();
            if now.saturating_duration_since(last_send) >= TERMINAL_OUTPUT_COALESCE
                || urgent
                || stream_ended
            {
                let mut batch = Vec::new();
                let mut batch_bytes = TERMINAL_EVENT_OVERHEAD;
                if let Some((ev, sz)) = pending.pop_front() {
                    queued_bytes = queued_bytes.saturating_sub(sz);
                    if ev.get("type").and_then(Value::as_str) != Some("output") {
                        lifecycle_count = lifecycle_count.saturating_sub(1);
                    }
                    batch_bytes += sz;
                    batch.push(ev);
                }
                while let Some((_, next_sz)) = pending.front() {
                    if batch_bytes + *next_sz > TERMINAL_MAX_PENDING_BYTES {
                        break;
                    }
                    let (ev, sz) = pending.pop_front().expect("checked front");
                    queued_bytes = queued_bytes.saturating_sub(sz);
                    if ev.get("type").and_then(Value::as_str) != Some("output") {
                        lifecycle_count = lifecycle_count.saturating_sub(1);
                    }
                    batch_bytes += sz;
                    batch.push(ev);
                }
                socket.send(envelope::chunk(id, &batch)).await;
                in_flight.push_back(batch_bytes);
                in_flight_bytes += batch_bytes;
                last_send = tokio::time::Instant::now();
                continue;
            }
        }

        let wait_coalesce = !pending.is_empty()
            && !terminal_window_full(&in_flight, in_flight_bytes)
            && !urgent
            && !stream_ended;
        let deadline = last_send + TERMINAL_OUTPUT_COALESCE;

        tokio::select! {
            ack = acks.recv() => {
                let Some(()) = ack else {
                    return;
                };
                if let Some(sz) = in_flight.pop_front() {
                    in_flight_bytes = in_flight_bytes.saturating_sub(sz);
                }
            }
            _ = tokio::time::sleep_until(deadline), if wait_coalesce => {}
            ev = stream.receiver.recv(), if !stream_ended => {
                match ev {
                    Some(first) => {
                        let mut push_event = |event: Value| {
                            if !should_keep_after_resync(&mut resync_floor, &event) {
                                return;
                            }
                            let sz = terminal_event_size(&event);
                            if event.get("type").and_then(Value::as_str) != Some("output") {
                                lifecycle_count += 1;
                            }
                            queued_bytes += sz;
                            pending.push_back((event, sz));
                            let front_sz = pending.front().map_or(0, |(_, s)| *s);
                            if queued_bytes.saturating_sub(front_sz) > TERMINAL_MAX_QUEUED_BYTES {
                                pending.clear();
                                queued_bytes = 0;
                                lifecycle_count = 0;
                                let snap = socket.own.terminals.resync_snapshot(
                                    thread_id,
                                    terminal_id,
                                    supports_seq,
                                );
                                resync_floor = snap
                                    .get("snapshot")
                                    .and_then(|s| s.get("sequence"))
                                    .and_then(Value::as_u64);
                                let snap_sz = terminal_event_size(&snap);
                                lifecycle_count = 1;
                                queued_bytes = snap_sz;
                                pending.push_back((snap, snap_sz));
                            }
                        };
                        push_event(first);
                        while let Ok(next) = stream.receiver.try_recv() {
                            push_event(next);
                        }
                    }
                    None => {
                        stream_ended = true;
                    }
                }
            }
        }
    }
}

async fn stream_terminal_metadata(
    socket: &Socket,
    id: &RequestKey,
    mut acks: mpsc::UnboundedReceiver<()>,
) {
    let mut sub = socket.own.terminals.subscribe_metadata();
    let initial = std::mem::replace(&mut sub.initial, Value::Null);
    socket.send(envelope::chunk(id, &[initial])).await;
    if acks.recv().await.is_none() {
        return;
    }
    while let Some(first) = sub.receiver.recv().await {
        let mut items = vec![first];
        while let Ok(next) = sub.receiver.try_recv() {
            items.push(next);
        }
        socket.send(envelope::chunk(id, &items)).await;
        if acks.recv().await.is_none() {
            return;
        }
    }
    socket.finish(id, Ok(Value::Null)).await;
}

async fn stream_discovered_local_servers(
    socket: &Socket,
    id: &RequestKey,
    input: Option<Value>,
    mut acks: mpsc::UnboundedReceiver<()>,
) {
    let configured_urls = match input {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Object(map)) => match map.get("configuredUrls") {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Array(arr)) => {
                let mut urls = Vec::with_capacity(arr.len());
                for item in arr {
                    let Some(url) = item.as_str() else {
                        socket
                            .finish_defect(
                                id,
                                "subscribeDiscoveredLocalServers payload does not match its schema",
                            )
                            .await;
                        return;
                    };
                    urls.push(url.to_owned());
                }
                terminals::ports::normalize_configured_urls(&urls)
            }
            Some(_) => {
                socket
                    .finish_defect(
                        id,
                        "subscribeDiscoveredLocalServers payload does not match its schema",
                    )
                    .await;
                return;
            }
        },
        Some(_) => {
            socket
                .finish_defect(
                    id,
                    "subscribeDiscoveredLocalServers payload does not match its schema",
                )
                .await;
            return;
        }
    };

    let mut sub = socket.own.ports.subscribe(configured_urls).await;
    let initial = serde_json::to_value(&sub.initial).unwrap_or(Value::Null);
    socket.send(envelope::chunk(id, &[initial])).await;
    if acks.recv().await.is_none() {
        return;
    }
    while let Some(first) = sub.updates.recv().await {
        let mut latest = first;
        while let Ok(next) = sub.updates.try_recv() {
            latest = next;
        }
        let val = serde_json::to_value(&latest).unwrap_or(Value::Null);
        socket.send(envelope::chunk(id, &[val])).await;
        if acks.recv().await.is_none() {
            return;
        }
    }
    socket.finish(id, Ok(Value::Null)).await;
}

fn should_keep_after_resync(resync_floor: &mut Option<u64>, event: &Value) -> bool {
    let event_type = event.get("type").and_then(Value::as_str);
    if matches!(
        event_type,
        Some("snapshot" | "restarted" | "error" | "closed")
    ) {
        *resync_floor = None;
        return true;
    }
    if let Some(floor) = *resync_floor
        && let Some(seq) = event.get("sequence").and_then(Value::as_u64)
        && seq <= floor
    {
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_writes_the_time_as_upstream_does() {
        let at = |text: &str| probe(text.parse().unwrap())["serverTime"].clone();
        assert_eq!(at("2026-12-01T06:31:58.866Z"), "2026-12-01T06:31:58.866Z");
        assert_eq!(at("2026-12-01T06:31:58Z"), "2026-12-01T06:31:58.000Z");
        assert_eq!(at("2026-12-01T06:31:58.8669Z"), "2026-12-01T06:31:58.866Z");
        assert_eq!(at("2026-12-01T15:31:58+09:00"), "2026-12-01T06:31:58.000Z");
    }

    #[test]
    fn resync_floor_discards_covered_events_until_newer_or_reset() {
        let mut floor = Some(42);
        assert!(!should_keep_after_resync(
            &mut floor,
            &serde_json::json!({ "type": "output", "sequence": 41, "data": "dup" })
        ));
        assert!(!should_keep_after_resync(
            &mut floor,
            &serde_json::json!({ "type": "output", "sequence": 42, "data": "dup" })
        ));
        assert!(should_keep_after_resync(
            &mut floor,
            &serde_json::json!({ "type": "output", "sequence": 43, "data": "fresh" })
        ));
        assert!(should_keep_after_resync(
            &mut floor,
            &serde_json::json!({ "type": "restarted", "sequence": 1 })
        ));
        assert_eq!(floor, None);
    }
}
