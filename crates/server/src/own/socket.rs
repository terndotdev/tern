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

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use jiff::Timestamp;
use serde_json::value::RawValue;
use serde_json::{Value, json};
use tern_protocol::backup::{
    DISCARD_BACKUP, EXPORT_BACKUP, IMPORT_BACKUP, INSPECT_BACKUP, LAST_BACKUP_IMPORT, SURVEY_BACKUP,
};
use tern_protocol::workflow;
use tern_server_auth::remote::{self, Reach};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{Mutex, broadcast, mpsc};
use tokio::task::AbortHandle;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;

use super::{
    Outcome, Own, access, compression, config, editors, providers, reads, scopes, shell,
    spawn_boxed, terminals, threads, turns,
};
use crate::auth::Verified;
use crate::envelope::{self, RequestKey};
use crate::orchestration::shell::stream;
use crate::reads::{Outcome as ReadOutcome, Read};
use tern_server_store::work::awaited;

mod backup;
mod coordination;
mod device;
mod mac_app;
mod preview;
mod terminal;
mod workflows;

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
    /// Whose session opened the socket, such as [`access::APP_SUBJECT`].
    subject: String,
    /// The scopes of the session that opened the socket, as upstream captures them at the
    /// upgrade.
    scopes: Vec<String>,
    reach: Reach,
    /// The session and the socket, which provider sign-in flows and client activity leases are
    /// keyed by.
    caller: providers::Caller,
    /// Whether the client reads compressed messages ([`compression::SOCKET_QUERY`]).
    compress: bool,
    out: mpsc::Sender<Message>,
    /// A call leaves this map in the same critical section that sends its
    /// exit, so an `Interrupt` finds it here or finds it already ended.
    calls: Mutex<HashMap<RequestKey, Call>>,
}

impl Socket {
    async fn send(&self, text: String) {
        let _ = self.out.send(Message::text(text)).await;
    }

    /// Sends what can be long and holds threads and projects alone, compressed when it is long and
    /// the client reads that. What carries a credential or a setting goes through
    /// [`Self::send`] (`compression`).
    async fn send_large(&self, text: String) {
        let _ = self.out.send(self.large(text).await).await;
    }

    async fn large(&self, text: String) -> Message {
        if self.compress {
            compression::message(text).await
        } else {
            Message::text(text)
        }
    }

    /// Ends call `id` with `outcome`, unless it was interrupted first.
    async fn finish(&self, id: &RequestKey, outcome: Outcome) {
        let mut calls = self.calls.lock().await;
        if calls.remove(id).is_none() {
            return;
        }
        self.send(exit(id, &outcome)).await;
    }

    /// The same for an answer as [`Self::send_large`] takes it.
    async fn finish_large(&self, id: &RequestKey, outcome: Outcome) {
        // Before the lock, which every other call of the socket needs to end.
        let message = self.large(exit(id, &outcome)).await;
        let mut calls = self.calls.lock().await;
        if calls.remove(id).is_some() {
            let _ = self.out.send(message).await;
        }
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

fn exit(id: &RequestKey, outcome: &Outcome) -> String {
    match outcome {
        Ok(value) => envelope::success_exit(id, value),
        Err(error) => envelope::failure_exit(id, error),
    }
}

pub async fn serve<S>(
    socket: WebSocketStream<S>,
    own: Arc<Own>,
    verified: Verified,
    reach: Reach,
    compress: bool,
) where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let Verified {
        session_id: session,
        subject,
        scopes,
    } = verified;
    let access = own.access.clone();
    {
        let (access, session) = (access.clone(), session.clone());
        let _ = tokio::task::spawn_blocking(move || {
            let now_ms = jiff::Timestamp::now().as_millisecond();
            awaited(|| access.mark_connected(&session, now_ms));
        })
        .await;
    }
    let invalidated = access.clone().invalidated(session.clone());
    tokio::pin!(invalidated);
    let (mut sink, mut stream) = socket.split();
    let (out, mut queue) = mpsc::channel::<Message>(QUEUE);
    let mut writer = spawn_boxed(Box::pin(async move {
        while let Some(message) = queue.recv().await {
            if sink.send(message).await.is_err() {
                return;
            }
        }
        let _ = sink.close().await;
    }));
    let caller = providers::Caller {
        auth_session_id: session.clone(),
        rpc_client_id: NEXT_CLIENT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
    };
    let socket = Arc::new(Socket {
        own,
        subject,
        scopes,
        reach,
        caller,
        compress,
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
    if socket.reach == Reach::Remote && remote::local_only(tag) {
        let error = json!({
            "_tag": "MacAppError",
            "message": "Only the tern app on the server's own computer can do this.",
        });
        socket.send(envelope::failure_exit(id, &error)).await;
        return;
    }
    match tag {
        "server.probe" => {
            let answer = probe(Timestamp::now());
            socket.send(envelope::success_exit(id, &answer)).await;
        }
        tern_protocol::server::GET_SETTINGS => {
            start_unary(socket, id, |socket, id| async move {
                let settings = socket.own.settings.clone();
                match tokio::task::spawn_blocking(move || settings.for_client(&settings.current()))
                    .await
                {
                    Ok(settings) => socket.finish(&id, Ok(settings)).await,
                    Err(error) => socket.finish_defect(&id, &error.to_string()).await,
                }
            })
            .await;
        }
        tern_protocol::server::UPDATE_SETTINGS => {
            start_unary(socket, id, |socket, id| async move {
                let settings = &socket.own.settings;
                let input = payload.as_deref().map_or("null", RawValue::get);
                let outcome = match super::providers::google_removal(input) {
                    Some((id, expected)) => socket.own.providers.remove_google(id, expected).await,
                    None => settings.update_rpc(input).await,
                }
                .map(|updated| settings.for_client(&updated));
                socket.finish(&id, outcome).await;
            })
            .await;
        }
        "server.discoverSourceControl"
        | "sourceControl.signInStart"
        | "sourceControl.signInWait"
        | "sourceControl.signInCancel"
        | "sourceControl.starred"
        | "sourceControl.star" => {
            let method = tag.to_owned();
            let input = payload
                .and_then(|payload| serde_json::from_str(payload.get()).ok())
                .unwrap_or(Value::Null);
            start_unary(socket, id, |socket, id| async move {
                let outcome = socket
                    .own
                    .source_control
                    .settings_call(&method, &input)
                    .await;
                socket.finish(&id, outcome).await;
            })
            .await;
        }
        "server.getUsageSummary" => {
            let input: Value = payload
                .and_then(|payload| serde_json::from_str(payload.get()).ok())
                .unwrap_or(Value::Null);
            start_unary(socket, id, |socket, id| async move {
                let outcome = crate::own::usage::summary(&socket.own, &input).await;
                socket.finish(&id, outcome).await;
            })
            .await;
        }
        "projects.mutate" => {
            let input: Value = payload
                .and_then(|payload| serde_json::from_str(payload.get()).ok())
                .unwrap_or(Value::Null);
            start_unary(socket, id, |socket, id| async move {
                let outcome = socket.own.projects.mutate(&input).await;
                socket.finish(&id, outcome).await;
            })
            .await;
        }
        tern_protocol::project::ENSURE_SCRATCH => {
            start_unary(socket, id, |socket, id| async move {
                let outcome = socket.own.projects.ensure_scratch().await;
                let outcome = outcome
                    .map(|project_id| json!({ "projectId": project_id }))
                    .map_err(|error| error.to_json());
                socket.finish(&id, outcome).await;
            })
            .await;
        }
        tern_protocol::project::CREATE_FROM_THREAD => {
            let input: Value = payload
                .and_then(|payload| serde_json::from_str(payload.get()).ok())
                .unwrap_or(Value::Null);
            start_unary(socket, id, |socket, id| async move {
                let outcome = socket.own.projects.create_from_thread(&input).await;
                let outcome = outcome
                    .map(|project_id| json!({ "projectId": project_id }))
                    .map_err(|error| error.to_json());
                socket.finish(&id, outcome).await;
            })
            .await;
        }
        "orchestration.dispatchCommand" => {
            let input: Value = payload
                .and_then(|payload| serde_json::from_str(payload.get()).ok())
                .unwrap_or(Value::Null);
            start_unary(socket, id, |socket, id| async move {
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
            start_unary(socket, id, |socket, id| async move {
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
            start_unary(socket, id, |socket, id| async move {
                let assets = socket.own.assets.clone();
                let shell = socket.own.shell.clone();
                // A device's URLs end with its session. The app's own session ends at its next
                // start, and the tabs it opened stay.
                let session = (socket.subject != access::APP_SUBJECT)
                    .then(|| socket.caller.auth_session_id.clone());
                let answer = tokio::task::spawn_blocking(move || {
                    let session = session.as_deref();
                    if method == "assets.createUrl" {
                        assets.create_url(input.as_ref(), session, |thread| {
                            shell.workspace_root(thread)
                        })
                    } else {
                        assets.create_upload_url(input.as_ref(), session)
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
                    // The launch panicked: say so rather than leave the
                    // request open.
                    Err(error) => {
                        let defect = format!("shell.openInEditor failed: {error}");
                        socket.finish_defect(&id, &defect).await;
                    }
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
            start_unary(socket, id, |socket, id| async move {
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
                    Ok(threads::Answer::Exit(outcome)) => socket.finish_large(&id, outcome).await,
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
            start_unary(socket, id, |socket, id| async move {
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
        "projects.writeFile" => {
            let input: Option<Value> =
                payload.and_then(|payload| serde_json::from_str(payload.get()).ok());
            start_unary(socket, id, |socket, id| async move {
                let own = socket.own.clone();
                let server = own.server_paths();
                let home = own.home();
                let projects = own.projects.clone();
                let answer = tokio::task::spawn_blocking(move || {
                    let input = input?;
                    let cwd = input.get("cwd")?.as_str()?.trim().to_owned();
                    let written = projects.write_file(&input, &server, &home)?;
                    Some((cwd, written))
                })
                .await;
                match answer {
                    Ok(Some((cwd, Ok(written)))) => {
                        // A new file joins the folder's index; an edit
                        // leaves its paths as they were.
                        if written.created {
                            own.file_reads.refresh(cwd);
                        }
                        socket.finish(&id, Ok(written.value)).await;
                    }
                    Ok(Some((_, Err(error)))) => socket.finish(&id, Err(error)).await,
                    Ok(None) => {
                        socket
                            .finish_defect(
                                &id,
                                "projects.writeFile payload does not match its schema",
                            )
                            .await;
                    }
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
            start_unary(socket, id, |socket, id| async move {
                let reads = socket.own.file_reads.clone();
                match crate::reads::answer(read, payload.as_deref(), &reads).await {
                    ReadOutcome::Value(value) => socket.finish(&id, Ok(value)).await,
                    ReadOutcome::Failure(error) => socket.finish(&id, Err(error)).await,
                    ReadOutcome::Defect(message) => socket.finish_defect(&id, message).await,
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
            start_unary(socket, id, |socket, id| async move {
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
            start_stream(socket, id, |socket, id, acks| async move {
                match input {
                    Some(input) => stream_git_action(&socket, &id, &input, acks).await,
                    None => {
                        socket
                            .finish_defect(
                                &id,
                                "git.runStackedAction payload does not match its schema",
                            )
                            .await
                    }
                }
            })
            .await;
        }
        "git.preparePullRequestThread" => {
            let input: Option<Value> =
                payload.and_then(|payload| serde_json::from_str(payload.get()).ok());
            start_unary(socket, id, |socket, id| async move {
                let project = match input.as_ref() {
                    Some(input) => git_action_project(&socket.own, input).await,
                    None => None,
                };
                let (answer, setup) = socket
                    .own
                    .vcs
                    .prepare_pull_request_thread(
                        input.clone(),
                        socket.own.threads.worktrees(),
                        project.as_deref(),
                    )
                    .await;
                if setup
                    && let (Some(input), threads::Answer::Exit(Ok(prepared))) = (input, &answer)
                    && let Err(error) = super::run_workspace_script(
                        &socket.own,
                        json!({
                            "threadId": input["threadId"],
                            "projectCwd": input["cwd"],
                            "worktreePath": prepared["worktreePath"],
                        }),
                    )
                    .await
                {
                    tracing::warn!(code = error.code, "pull request worktree setup failed");
                }
                socket.finish_answer(&id, answer).await;
            })
            .await;
        }
        "workBoard.issues" => {
            let input: Option<Value> =
                payload.and_then(|payload| serde_json::from_str(payload.get()).ok());
            start_unary(socket, id, |socket, id| async move {
                match socket.own.vcs.work_board_issues(input).await {
                    threads::Answer::Exit(outcome) => socket.finish(&id, outcome).await,
                    threads::Answer::Defect(defect) => socket.finish_defect(&id, &defect).await,
                }
            })
            .await;
        }
        "pullRequests.list"
        | "pullRequests.listStats"
        | "pullRequests.detail"
        | "issues.list"
        | "issues.detail" => {
            let input: Option<Value> =
                payload.and_then(|payload| serde_json::from_str(payload.get()).ok());
            let method = tag.to_owned();
            start_unary(socket, id, |socket, id| async move {
                let vcs = socket.own.vcs.clone();
                let answer = match method.as_str() {
                    "pullRequests.list" => vcs.pull_request_list(input).await,
                    "pullRequests.listStats" => vcs.pull_request_list_stats(input).await,
                    "pullRequests.detail" => vcs.pull_request_detail(input).await,
                    "issues.detail" => vcs.issue_detail(input).await,
                    _ => vcs.issue_list(input).await,
                };
                match answer {
                    threads::Answer::Exit(outcome) => socket.finish(&id, outcome).await,
                    threads::Answer::Defect(defect) => socket.finish_defect(&id, &defect).await,
                }
            })
            .await;
        }
        "pullRequests.checks" | "git.resolvePullRequest" => {
            let input: Option<Value> =
                payload.and_then(|payload| serde_json::from_str(payload.get()).ok());
            let method = tag.to_owned();
            start_unary(socket, id, |socket, id| async move {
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
            let Some(input) =
                payload.and_then(|payload| serde_json::from_str::<Value>(payload.get()).ok())
            else {
                let defect = "orchestration.subscribeShell payload does not match its schema";
                socket.send(envelope::defect_exit(id, defect)).await;
                return;
            };
            match shell::refused_stream(Some(&input)) {
                Some(threads::Answer::Exit(outcome)) => {
                    socket.send(exit(id, &outcome)).await;
                    return;
                }
                Some(threads::Answer::Defect(defect)) => {
                    socket.send(envelope::defect_exit(id, &defect)).await;
                    return;
                }
                None => {}
            }
            start_stream(socket, id, |socket, id, acks| async move {
                let db = socket.own.db.clone();
                let enrichment = socket.own.shell.enrichment.clone();
                let link = ShellLink { socket, id };
                stream::run(link, acks, db, enrichment, input).await;
            })
            .await;
        }
        tern_protocol::coordination::SUBSCRIBE => {
            start_stream(socket, id, |socket, id, acks| async move {
                coordination::stream(socket, id, acks).await;
            })
            .await;
        }
        tern_protocol::performance::SUBSCRIBE => {
            use tern_protocol::performance::Mode;
            let Some(mode) =
                payload.and_then(|value| serde_json::from_str::<Mode>(value.get()).ok())
            else {
                socket
                    .send(envelope::defect_exit(
                        id,
                        "Invalid performance subscription mode",
                    ))
                    .await;
                return;
            };
            start_stream(socket, id, |socket, id, acks| async move {
                let own = &socket.own;
                match mode {
                    Mode::Usage => {
                        let samples = own.resources.usage(&own.turns, &own.terminals);
                        performance_stream(&socket, &id, acks, samples, |sample| sample.clone())
                            .await;
                    }
                    Mode::Pressure => {
                        let samples = own.resources.pressure(&own.turns, &own.terminals);
                        performance_stream(&socket, &id, acks, samples, |sample| {
                            Some(sample.clone())
                        })
                        .await;
                    }
                }
                socket.finish(&id, Ok(Value::Null)).await;
            })
            .await;
        }
        tern_protocol::thread_resources::SUBSCRIBE => {
            let input = payload
                .and_then(|payload| {
                    serde_json::from_str::<tern_protocol::thread_resources::SubscribeInput>(
                        payload.get(),
                    )
                    .ok()
                })
                .filter(|input| {
                    let id = input.thread_id.as_str();
                    let trimmed = crate::orchestration::schema::js_trim(id);
                    !trimmed.is_empty() && trimmed.len() == id.len()
                });
            let Some(input) = input else {
                socket
                    .send(envelope::defect_exit(
                        id,
                        "tern.threadResources.subscribe payload does not match its schema",
                    ))
                    .await;
                return;
            };
            start_stream(socket, id, |socket, id, mut acks| async move {
                let own = &socket.own;
                let mut samples =
                    own.resources
                        .subscribe(input.thread_id.0, &own.turns, &own.terminals);
                while samples.changed().await.is_ok() {
                    let sample =
                        serde_json::to_value(&*samples.borrow_and_update()).unwrap_or_default();
                    socket.send(envelope::chunk(&id, &[sample])).await;
                    if acks.recv().await.is_none() {
                        break;
                    }
                }
                socket.finish(&id, Ok(Value::Null)).await;
            })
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
            start_stream(socket, id, |socket, id, acks| async move {
                stream_thread(&socket, &id, input, acks).await;
            })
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
            start_stream(socket, id, |socket, id, acks| async move {
                stream_command_output(&socket, &id, &thread_id, &item_id, acks).await;
            })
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
            start_stream(socket, id, |socket, id, acks| async move {
                stream_suggestion(&socket, &id, &thread_id, acks).await;
            })
            .await;
        }
        tern_protocol::provider_setup::CODEX_SHADOW_SUPPORT
        | tern_protocol::provider_setup::CODEX_CREATE_SHADOW => {
            let method = tag.to_owned();
            start_unary(socket, id, |socket, id| async move {
                let answer = providers::shadow::call(
                    &socket.own,
                    &socket.caller,
                    &method,
                    payload.as_deref(),
                )
                .await;
                socket.finish_answer(&id, answer).await;
            })
            .await;
        }
        "server.refreshProviders"
        | "server.reportClientActivity"
        | "server.checkClaudeAccount"
        | "provider.consumeResetCredit"
        | "provider.auth.start"
        | "provider.auth.respond"
        | "provider.auth.complete"
        | "provider.auth.cancel"
        | "provider.auth.removeMethod"
        | "provider.auth.selectAccount"
        | "provider.auth.logout"
        | "provider.install.start"
        | "provider.install.cancel"
        | "provider.install.remove"
        | tern_protocol::global_skills::LIST_GLOBAL_SKILLS
        | tern_protocol::global_skills::READ_GLOBAL_SKILL
        | tern_protocol::global_skills::CREATE_GLOBAL_SKILL
        | tern_protocol::global_skills::UPDATE_GLOBAL_SKILL
        | tern_protocol::global_skills::DELETE_GLOBAL_SKILL => {
            let input: Option<Value> =
                payload.and_then(|payload| serde_json::from_str(payload.get()).ok());
            let method = tag.to_owned();
            start_unary(socket, id, |socket, id| async move {
                let answer = socket
                    .own
                    .providers
                    .call(&method, input, &socket.caller)
                    .await;
                socket.finish_answer(&id, answer).await;
            })
            .await;
        }
        "device.configure" | "device.list" | "device.open" | "device.close" | "device.shutdown"
        | "device.detail" | "device.action" => {
            let input: Option<Value> =
                payload.and_then(|payload| serde_json::from_str(payload.get()).ok());
            let method = tag.to_owned();
            start_unary(socket, id, |socket, id| async move {
                device::call(&socket, &id, &method, input).await;
            })
            .await;
        }
        SURVEY_BACKUP | EXPORT_BACKUP | INSPECT_BACKUP | IMPORT_BACKUP | DISCARD_BACKUP
        | LAST_BACKUP_IMPORT => {
            let input: Option<Value> =
                payload.and_then(|payload| serde_json::from_str(payload.get()).ok());
            let method = tag.to_owned();
            start_unary(socket, id, |socket, id| async move {
                backup::call(&socket, &id, &method, input).await;
            })
            .await;
        }
        "macApp.status" | "macApp.control" | "macApp.share" | "macApp.respond" => {
            let input: Option<Value> =
                payload.and_then(|payload| serde_json::from_str(payload.get()).ok());
            let method = tag.to_owned();
            start_unary(socket, id, |socket, id| async move {
                mac_app::call(&socket, &id, &method, input).await;
            })
            .await;
        }
        "macApp.subscribeAgentRequests" => {
            let input: Option<Value> =
                payload.and_then(|payload| serde_json::from_str(payload.get()).ok());
            start_stream(socket, id, |socket, id, acks| async move {
                mac_app::stream(&socket, &id, input, acks).await;
            })
            .await;
        }
        "previewAutomation.report" | "previewAutomation.respond" => {
            let input: Option<Value> =
                payload.and_then(|payload| serde_json::from_str(payload.get()).ok());
            let method = tag.to_owned();
            start_unary(socket, id, |socket, id| async move {
                preview::call(&socket, &id, &method, input).await;
            })
            .await;
        }
        "previewAutomation.subscribeRequests" => {
            start_stream(socket, id, |socket, id, acks| async move {
                preview::stream(&socket, &id, acks).await;
            })
            .await;
        }
        "terminal.open"
        | "terminal.write"
        | "terminal.resize"
        | "terminal.clear"
        | "terminal.close"
        | "preview.stopLocalServer" => {
            let input: Option<Value> =
                payload.and_then(|payload| serde_json::from_str(payload.get()).ok());
            let method = tag.to_owned();
            start_unary(socket, id, |socket, id| async move {
                terminal::call(&socket, &id, &method, input).await;
            })
            .await;
        }
        "terminal.attach"
        | "terminal.observe"
        | "subscribeTerminalMetadata"
        | "subscribeDiscoveredLocalServers" => {
            let input: Option<Value> =
                payload.and_then(|payload| serde_json::from_str(payload.get()).ok());
            let method = tag.to_owned();
            start_stream(socket, id, |socket, id, acks| async move {
                terminal::stream(&socket, &id, &method, input, acks).await;
            })
            .await;
        }
        "provider.mcpSignIn.start" | "provider.mcpSignIn.complete" => {
            let input: Option<Value> =
                payload.and_then(|payload| serde_json::from_str(payload.get()).ok());
            let begin = tag == "provider.mcpSignIn.start";
            start_unary(socket, id, |socket, id| async move {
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
            start_stream(socket, id, |socket, id, acks| async move {
                if method == "subscribeDeviceState" {
                    device::stream(&socket, &id, input, acks).await;
                } else {
                    stream_provider(&socket, &id, &method, input, acks).await;
                }
            })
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
            start_unary(socket, id, |socket, id| async move {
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
            start_stream(socket, id, |socket, id, acks| async move {
                stream_scheduled_tasks(&socket, &id, acks).await;
            })
            .await;
        }
        workflow::WORKFLOW_HISTORY
        | workflow::PLAN_WORKFLOW
        | workflow::START_WORKFLOW
        | workflow::PAUSE_WORKFLOW_RUN
        | workflow::RESUME_WORKFLOW_RUN
        | workflow::SET_WORKFLOW_STEP_AGENTS
        | workflow::RETRY_WORKFLOW_STEPS
        | workflow::CANCEL_WORKFLOW_RUN
        | workflow::PIN_WORKFLOW_RUN
        | workflow::RENAME_WORKFLOW_RUN
        | workflow::DELETE_WORKFLOW_RUN
        | workflow::ANSWER_WORKFLOW_QUESTION
        | workflow::WITHDRAW_WORKFLOW_QUESTION
        | workflow::REMOVE_WORKFLOW_WORKTREE
        | workflow::SAVE_WORKFLOW_TRIGGER
        | workflow::SET_WORKFLOW_TRIGGER_ENABLED
        | workflow::DELETE_WORKFLOW_TRIGGER
        | workflow::READ_WORKFLOW_DEFINITION
        | workflow::SAVE_WORKFLOW_DRAFT
        | workflow::APPROVE_WORKFLOW_DEFINITION
        | workflow::REMOVE_WORKFLOW_DEFINITION => {
            let method = tag.to_owned();
            start_unary(socket, id, |socket, id| async move {
                workflows::call(&socket, &id, &method, payload.as_deref()).await;
            })
            .await;
        }
        workflow::SUBSCRIBE_WORKFLOWS => {
            start_stream(socket, id, |socket, id, acks| async move {
                workflows::runs(&socket, &id, acks).await;
            })
            .await;
        }
        workflow::SUBSCRIBE_WORKFLOW_TRIGGERS => {
            start_stream(socket, id, |socket, id, acks| async move {
                workflows::triggers(&socket, &id, acks).await;
            })
            .await;
        }
        workflow::SUBSCRIBE_WORKFLOW_DEFINITIONS => {
            start_stream(socket, id, |socket, id, acks| async move {
                workflows::definitions(&socket, &id, acks).await;
            })
            .await;
        }
        workflow::SUBSCRIBE_WORKFLOW_RUN => {
            start_stream(socket, id, |socket, id, acks| async move {
                workflows::run(&socket, &id, payload.as_deref(), acks).await;
            })
            .await;
        }
        "subscribeServerConfig" => {
            start_stream(socket, id, |socket, id, acks| async move {
                stream_config(&socket, &id, acks).await;
            })
            .await;
        }
        "shell.openInEditor" => {
            let host = editors::Host::current();
            let input = payload
                .as_deref()
                .and_then(|payload| editors::decode(payload.get(), &host));
            start_unary(socket, id, |socket, id| async move {
                let Some(input) = input else {
                    socket
                        .finish_defect(&id, "shell.openInEditor payload does not match its schema")
                        .await;
                    return;
                };
                // `open -R` is waited for, so the launch runs off the
                // socket's thread.
                let launched =
                    tokio::task::spawn_blocking(move || editors::launch(input, &host)).await;
                match launched {
                    Ok(Ok(())) => socket.finish(&id, Ok(Value::Null)).await,
                    Ok(Err(error)) => {
                        tracing::info!(error = %error.message(), "could not open an editor");
                        let error = serde_json::to_value(&error).unwrap_or(Value::Null);
                        socket.finish(&id, Err(error)).await;
                    }
                    Err(_) => {}
                }
            })
            .await;
        }
        other => {
            let defect = format!("Unknown request tag: {other}");
            socket.send(envelope::defect_exit(id, &defect)).await;
        }
    }
}

/// A shell stream's way to the client, which ends a stream that stops with upstream's error for
/// the reason (`shell::stream_end`).
struct ShellLink {
    socket: Arc<Socket>,
    id: RequestKey,
}

impl stream::Link for ShellLink {
    async fn chunk(&self, values: Vec<Value>) {
        let chunk = envelope::chunk(&self.id, &values);
        self.socket.send_large(chunk).await;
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

async fn start_unary<F, Fut>(socket: &Arc<Socket>, id: &RequestKey, run: F)
where
    F: FnOnce(Arc<Socket>, RequestKey) -> Fut,
    Fut: Future<Output = ()> + Send + 'static,
{
    start(socket, id, None, run(socket.clone(), id.clone())).await;
}

async fn performance_stream<T, U: serde::Serialize>(
    socket: &Socket,
    id: &RequestKey,
    mut acks: mpsc::UnboundedReceiver<()>,
    mut samples: tokio::sync::watch::Receiver<T>,
    value: impl Fn(&T) -> Option<U>,
) {
    while samples.changed().await.is_ok() {
        let sample = value(&*samples.borrow_and_update());
        if let Some(sample) = sample.and_then(|sample| serde_json::to_value(sample).ok()) {
            socket.send(envelope::chunk(id, &[sample])).await;
            if acks.recv().await.is_none() {
                break;
            }
        }
    }
}

async fn start_stream<F, Fut>(socket: &Arc<Socket>, id: &RequestKey, run: F)
where
    F: FnOnce(Arc<Socket>, RequestKey, mpsc::UnboundedReceiver<()>) -> Fut,
    Fut: Future<Output = ()> + Send + 'static,
{
    let (sender, receiver) = mpsc::unbounded_channel();
    start(
        socket,
        id,
        Some(sender),
        run(socket.clone(), id.clone(), receiver),
    )
    .await;
}

async fn start(
    socket: &Socket,
    id: &RequestKey,
    acks: Option<mpsc::UnboundedSender<()>>,
    task: impl Future<Output = ()> + Send + 'static,
) {
    // Register under the same lock as finish so even an immediate exit finds its call.
    let mut calls = socket.calls.lock().await;
    let task = spawn_boxed(Box::pin(task));
    calls.insert(
        id.clone(),
        Call {
            task: task.abort_handle(),
            acks,
        },
    );
}

async fn git_action_project(own: &Own, input: &Value) -> Option<String> {
    if own.settings.current()["projectSettingsOverrides"]
        .as_object()
        .is_none_or(|projects| projects.is_empty())
    {
        return None;
    }
    let db = own.db.clone();
    let field = |key: &str| {
        input[key]
            .as_str()
            .map(tern_server_files::wire::js_trim)
            .map(str::to_owned)
    };
    let cwd = field("cwd").unwrap_or_default();
    let project = field("projectId");
    let thread = field("threadId");
    tokio::task::spawn_blocking(move || {
        thread
            .as_deref()
            .and_then(|id| super::thread_project(&db, id).ok().flatten())
            .or(project)
            .or_else(|| super::project_at(&db, &cwd).ok().flatten())
    })
    .await
    .ok()
    .flatten()
}

async fn stream_git_action(
    socket: &Socket,
    id: &RequestKey,
    input: &Value,
    acks: mpsc::UnboundedReceiver<()>,
) {
    let (send, mut events) = mpsc::unbounded_channel();
    let run = async move {
        let own = &socket.own;
        let settings = own.settings.current();
        let pr_thread = matches!(
            input["action"].as_str(),
            Some("create_pr" | "commit_push_pr")
        )
        .then(|| {
            input["threadId"]
                .as_str()
                .map(tern_server_files::wire::js_trim)
        })
        .flatten();
        let project = git_action_project(own, input).await;
        let pull_context = if let Some(thread) = pr_thread {
            let (db, thread, settings) = (own.db.clone(), thread.to_owned(), settings.clone());
            tokio::task::spawn_blocking(move || turns::pull_context(&db, &thread, &settings))
                .await
                .unwrap_or_default()
        } else {
            Value::Null
        };
        let writer = tern_server_vcs::GitActionWriter {
            text: own.threads.text_generation(),
            settings: &settings,
            project_id: project.as_deref(),
            pull_context: &pull_context,
        };
        let mut pull_url = None;
        let answer = own
            .vcs
            .run_git_action(input, writer, |item| {
                if item["kind"] == "action_finished" {
                    pull_url = item["result"]["pr"]["url"].as_str().map(str::to_owned);
                }
                let _ = send.send(providers::StreamEvent::Item(item));
            })
            .await;
        if let (Some(thread), Some(url)) = (pr_thread, pull_url)
            && let Some((key, _)) =
                tern_server_vcs::pull_requests::shell::parse_pull_request_url(&url)
        {
            let command = json!({
                "type": "thread.pull-request.link",
                "commandId": format!("server:pr-created-link:{}", uuid::Uuid::new_v4()),
                "threadId": thread,
                "host": key.host,
                "repository": key.repository,
                "number": key.number,
                "url": url,
                "source": "created",
            });
            if let Err(error) = own.threads.link_pull_request(&command).await {
                tracing::warn!(thread, %error, "linking the pull request from a Git action failed");
            }
        }
        let _ = send.send(providers::StreamEvent::End(answer));
    };
    tokio::join!(run, stream_events(socket, id, &mut events, acks));
}

/// A provider stream the registry runs (`provider.auth.subscribe`, `provider.install.subscribe`):
/// its elements, one chunk per ack with what queued meanwhile, then its end.
async fn stream_provider(
    socket: &Arc<Socket>,
    id: &RequestKey,
    method: &str,
    input: Option<Value>,
    acks: mpsc::UnboundedReceiver<()>,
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
    stream_events(socket, id, &mut subscription.events, acks).await;
}

async fn stream_events(
    socket: &Socket,
    id: &RequestKey,
    events: &mut mpsc::UnboundedReceiver<providers::StreamEvent>,
    mut acks: mpsc::UnboundedReceiver<()>,
) {
    loop {
        let Some(first) = events.recv().await else {
            return socket
                .finish_defect(id, "the provider registry stopped the stream")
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
            next = events.try_recv().ok();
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
    let scratch = socket.own.projects.offered_scratch_root().await;
    // Subscribed before the snapshot is read, so no change falls between.
    let mut changes = socket.own.settings.subscribe();
    let mut provider_changes = socket.own.providers.changes();
    provider_changes.borrow_and_update();
    let snapshot = match config::snapshot(&socket.own, scratch.as_deref()) {
        Ok(snapshot) => snapshot,
        Err(error) => {
            tracing::error!(%error, "could not read the keybindings bundled with tern-server");
            socket
                .finish_defect(
                    id,
                    "Could not read the bundled keybindings. Reinstall tern-server and retry.",
                )
                .await;
            return;
        }
    };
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
        tokio::task::spawn_blocking(move || awaited(|| reads.open(&input))).await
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
            socket.send_large(envelope::chunk(id, &pending)).await;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn decoded_shell_requests_distinguish_missing_null_and_valid_payloads()
    -> Result<(), Box<dyn std::error::Error>> {
        let base = tempfile::tempdir()?;
        let own = Own::open(base.path(), base.path())?;
        let (out, mut replies) = mpsc::channel(1);
        let socket = Arc::new(Socket {
            subject: "client".to_owned(),
            own,
            scopes: vec!["orchestration:read".into()],
            reach: Reach::Local,
            caller: providers::Caller {
                auth_session_id: "fixture".into(),
                rpc_client_id: 1,
            },
            compress: false,
            out,
            calls: Mutex::default(),
        });
        for frame in [
            r#"{"_tag":"Request","id":1,"tag":"orchestration.subscribeShell"}"#,
            r#"{"_tag":"Request","id":1,"tag":"orchestration.subscribeShell","payload":null}"#,
        ] {
            let requests = envelope::read_frame(frame).ok_or("fixture frame did not decode")?;
            let request = requests.first().ok_or("fixture frame was empty")?;
            assert!(request.payload.is_none());

            receive(&socket, request).await;

            let reply: Value = serde_json::from_str(replies.try_recv()?.to_text()?)?;
            assert_eq!(reply["_tag"], "Exit");
            assert_eq!(reply["requestId"], 1);
            assert_eq!(reply["exit"]["_tag"], "Failure");
            assert_eq!(reply["exit"]["cause"][0]["_tag"], "Die");
            assert_eq!(
                reply["exit"]["cause"][0]["defect"],
                "orchestration.subscribeShell payload does not match its schema"
            );
            assert!(socket.calls.lock().await.is_empty());
        }

        let requests = envelope::read_frame(
            r#"{"_tag":"Request","id":2,"tag":"orchestration.subscribeShell","payload":{}}"#,
        )
        .ok_or("valid request did not decode")?;
        let request = requests.first().ok_or("valid frame was empty")?;
        assert!(request.payload.is_some());
        receive(&socket, request).await;
        let reply = tokio::time::timeout(crate::PATIENCE, replies.recv())
            .await?
            .ok_or("valid shell stream closed before its snapshot")?;
        let reply: Value = serde_json::from_str(reply.to_text()?)?;
        assert_eq!(reply["_tag"], "Chunk");
        assert_eq!(reply["requestId"], 2);
        assert_eq!(reply["values"][0]["kind"], "snapshot");
        let id = request.id.as_ref().ok_or("valid request had no id")?;
        let call = socket
            .calls
            .lock()
            .await
            .remove(id)
            .ok_or("shell stream was not registered")?;
        call.task.abort();
        Ok(())
    }

    #[test]
    fn probe_writes_the_time_as_upstream_does() {
        let at = |text: &str| probe(text.parse().unwrap())["serverTime"].clone();
        assert_eq!(at("2026-12-01T06:31:58.866Z"), "2026-12-01T06:31:58.866Z");
        assert_eq!(at("2026-12-01T06:31:58Z"), "2026-12-01T06:31:58.000Z");
        assert_eq!(at("2026-12-01T06:31:58.8669Z"), "2026-12-01T06:31:58.866Z");
        assert_eq!(at("2026-12-01T15:31:58+09:00"), "2026-12-01T06:31:58.000Z");
    }
}
