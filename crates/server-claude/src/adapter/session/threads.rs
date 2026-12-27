//! The thread operations that need no live query: `ensureThread`, `resumeThread` and
//! `readThreadSnapshot`, and what they read of Claude Code's transcripts.

use std::io::{BufRead, BufReader};

use serde_json::{Map, Value, json};
use tern_server_files::node;
use tern_server_provider::adapter_error::{self, Cause};
use tern_server_provider::event::ProviderEvent;
use tern_server_provider::{AdapterError, ids, schema};

use super::{Session, State, now};
use crate::adapter::instance::DRIVER;

/// A cause upstream gives as plain text.
pub(super) struct Text(pub String);

impl Cause for Text {
    fn encode(&self) -> Value {
        json!(self.0)
    }

    fn live(&self) -> Value {
        json!(self.0)
    }
}

/// `normalizeClaudeSessionTitle`.
pub(crate) fn normalize_title(title: Option<&str>) -> Value {
    match title.map(str::trim).filter(|title| !title.is_empty()) {
        Some(title) => json!(title),
        None => Value::Null,
    }
}

/// What Claude Code's transcripts hold of a session (`claudeTranscriptState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Transcript {
    /// A message in some copy, so Claude may resume it.
    Conversation,
    /// Every copy read holds metadata only.
    Empty,
    /// No copy, or one that could not be read.
    Missing,
}

/// Whether a transcript line is a message (`isClaudeConversationLine`).
fn is_conversation_line(line: &str) -> bool {
    serde_json::from_str::<Value>(line)
        .is_ok_and(|entry| matches!(entry["type"].as_str(), Some("user" | "assistant")))
}

/// `claudeTranscriptState` over `projects_dir`. Any message in any copy means Claude may still
/// resume it; a copy that cannot be read leaves the session `Missing`, which leaves the resume to
/// the CLI.
pub(crate) fn transcript_state(
    projects_dir: &str,
    native_thread_id: &str,
) -> std::io::Result<Transcript> {
    let mut found = false;
    let mut unreadable = false;
    for project in std::fs::read_dir(projects_dir)? {
        let project = project?;
        let path = node::join(&[
            &project.path().display().to_string(),
            &format!("{native_thread_id}.jsonl"),
        ]);
        // Stray files beside the project folders fail to hold one.
        if !std::fs::exists(&path).unwrap_or(false) {
            continue;
        }
        let Ok(file) = std::fs::File::open(&path) else {
            unreadable = true;
            continue;
        };
        match first_conversation_line(file) {
            Ok(true) => return Ok(Transcript::Conversation),
            Ok(false) => found = true,
            Err(_) => unreadable = true,
        }
    }
    Ok(if found && !unreadable {
        Transcript::Empty
    } else {
        Transcript::Missing
    })
}

/// Whether a transcript holds a message, read up to the first one.
fn first_conversation_line(file: std::fs::File) -> std::io::Result<bool> {
    for line in BufReader::new(file).lines() {
        if is_conversation_line(&line?) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `withAdapterNativeMetadata`: what the session keeps of a native session on its provider
/// thread: the app notes Claude holds, the attachment budget, and the title tern applied, or a
/// cleared one when a recorded title was not applied, so the next turn after a restart retries a
/// rename that failed.
pub(crate) fn with_native_metadata(
    state: &State,
    thread: &Map<String, Value>,
    native_thread_id: &str,
) -> Map<String, Value> {
    let budget = state.attachment_budgets.get(native_thread_id);
    let applied = state.applied_session_titles.get(native_thread_id);
    let delivered = state.delivered_app_context.get(native_thread_id);
    let recorded_metadata = thread.get("nativeMetadata").and_then(Value::as_object);
    let recorded_title = recorded_metadata.and_then(|metadata| metadata.get("title"));
    if budget.is_none() && applied.is_none() && recorded_title.is_none() && delivered.is_none() {
        return thread.clone();
    }
    let mut metadata = recorded_metadata.cloned().unwrap_or_default();
    if let Some(delivered) = delivered {
        metadata.remove("claudeDeliveredAppContext");
        if !delivered.is_empty() {
            metadata.insert(
                "claudeDeliveredAppContext".into(),
                Value::Object(delivered.clone()),
            );
        }
    }
    if let Some(budget) = budget {
        metadata.insert("claudeAttachmentBudget".into(), budget.recorded_value());
    }
    match applied {
        Some(title) => {
            metadata.insert("title".into(), normalize_title(Some(title)));
        }
        None if recorded_title.is_some() => {
            metadata.insert("title".into(), Value::Null);
        }
        None => {}
    }
    let mut thread = thread.clone();
    thread.insert("nativeMetadata".into(), Value::Object(metadata));
    thread
}

impl Session {
    /// Where Claude Code keeps its transcripts (`claudeProjectsDir`): `CLAUDE_CONFIG_DIR`, relative
    /// to the session's folder, or `~/.claude`.
    fn projects_dir(&self) -> String {
        let instance = self.instance();
        let configured = instance
            .environment
            .get("CLAUDE_CONFIG_DIR")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default();
        let root = if configured.is_empty() {
            node::join(&[&instance.home, ".claude"])
        } else {
            node::resolve(&[&self.cwd(), configured]).unwrap_or_else(|| configured.to_owned())
        };
        node::join(&[&root, "projects"])
    }

    /// `makeProviderThread`.
    pub(super) fn new_provider_thread(
        &self,
        app_thread_id: &str,
        native_thread_id: &str,
        title: Option<&str>,
    ) -> Map<String, Value> {
        let now = now();
        let mut thread = schema::object(json!({
            "id": ids::provider_thread(DRIVER, native_thread_id),
            "driver": DRIVER,
            "providerInstanceId": self.instance().instance_id,
            "providerSessionId": self.provider_session_id,
            "appThreadId": app_thread_id,
            "ownerNodeId": null,
            "nativeThreadRef": { "driver": DRIVER, "nativeId": native_thread_id, "strength": "strong" },
            "nativeConversationHeadRef": null,
            "status": "idle",
            "firstRunOrdinal": null,
            "lastRunOrdinal": null,
            "handoffIds": [],
            "forkedFrom": null,
        }));
        if let Some(title) = title {
            thread.insert(
                "nativeMetadata".into(),
                json!({ "title": normalize_title(Some(title)) }),
            );
        }
        thread.insert("createdAt".into(), json!(now));
        thread.insert("updatedAt".into(), json!(now));
        thread
    }

    /// `withAdapterNativeMetadata`.
    pub(crate) fn with_native_metadata(
        &self,
        thread: &Map<String, Value>,
        native_thread_id: &str,
    ) -> Map<String, Value> {
        with_native_metadata(&self.lock(), thread, native_thread_id)
    }

    /// `provider_thread.updated` as `emitProviderEvent` sends it: with what the session keeps of
    /// the native session, and on the session a start-up retry opened in its place.
    pub(crate) fn emit_provider_thread(
        &self,
        state: &State,
        thread: Map<String, Value>,
        pending_background_work: Option<bool>,
    ) {
        let native = thread
            .get("nativeThreadRef")
            .and_then(|reference| reference["nativeId"].as_str())
            .unwrap_or_default()
            .to_owned();
        let mut thread = with_native_metadata(state, &thread, &native);
        if let Some(cleared) = state.cleared_native_sessions.get(&native) {
            thread.insert(
                "nativeThreadRef".into(),
                json!({ "driver": DRIVER, "nativeId": cleared, "strength": "strong" }),
            );
            thread.insert("nativeConversationHeadRef".into(), Value::Null);
        }
        self.emit(ProviderEvent::ProviderThreadUpdated {
            driver: DRIVER.into(),
            provider_thread: schema::ordered(&thread, schema::PROVIDER_THREAD),
            pending_background_work,
            session_scoped: None,
            retained_native_turn_ids: None,
        });
    }

    /// `persistAttachmentBudget`: the provider thread again, with the budget as it stands.
    pub(crate) fn persist_attachment_budget(&self, native_thread_id: &str) {
        self.persist_budget(&self.lock(), native_thread_id);
    }

    /// [`Self::persist_attachment_budget`] under the lock.
    pub(crate) fn persist_budget(&self, state: &State, native_thread_id: &str) {
        let Some(mut thread) = state.last_provider_thread.get(native_thread_id).cloned() else {
            return;
        };
        if state
            .active_turn
            .as_ref()
            .is_some_and(|turn| turn.native_thread_id == native_thread_id)
        {
            thread.insert("status".into(), json!("active"));
        }
        thread.insert("updatedAt".into(), json!(now()));
        self.emit_provider_thread(state, thread, None);
    }

    /// `rememberProviderThread`.
    pub(super) fn remember_provider_thread(&self, thread: &Map<String, Value>) {
        let Some(native_thread_id) = thread
            .get("nativeThreadRef")
            .and_then(|reference| reference["nativeId"].as_str())
            .map(str::to_owned)
        else {
            return;
        };
        let enriched = self.with_native_metadata(thread, &native_thread_id);
        self.lock()
            .last_provider_thread
            .insert(native_thread_id, enriched);
    }

    /// `ensureThread`: a new native session id; Claude Code creates the session on its first
    /// turn.
    pub(crate) async fn ensure_thread(&self, input: Value) -> Result<Value, AdapterError> {
        let thread_id = input["threadId"].as_str().unwrap_or_default();
        let title = input["title"].as_str();
        let native_thread_id = uuid::Uuid::new_v4().to_string();
        if let Some(title) = title {
            self.lock()
                .applied_session_titles
                .insert(native_thread_id.clone(), title.to_owned());
        }
        let thread = self.new_provider_thread(thread_id, &native_thread_id, title);
        self.remember_provider_thread(&thread);
        Ok(Value::Object(schema::ordered(
            &thread,
            schema::PROVIDER_THREAD,
        )))
    }

    /// `resumeThread`: a session whose transcript holds no conversation fails, and so does one of
    /// a thread that broke or that a backup file brought from another computer, so the server
    /// starts a fresh one and hands the thread over.
    pub(crate) async fn resume_thread(&self, input: Value) -> Result<Value, AdapterError> {
        let provider_thread = &input["providerThread"];
        let native_thread_id = provider_thread["nativeThreadRef"]["nativeId"]
            .as_str()
            .map(str::to_owned);
        let resumed = match &native_thread_id {
            Some(native_thread_id) => self.check_resumable(provider_thread, native_thread_id),
            None => Ok(()),
        };
        if let Err(cause) = resumed {
            return Err(adapter_error::resume_thread(
                DRIVER,
                &self.provider_session_id,
                provider_thread["id"].as_str().unwrap_or_default(),
                &*cause,
            )
            .into_adapter_error());
        }
        let mut thread = schema::object(provider_thread.clone());
        thread.insert("providerSessionId".into(), json!(self.provider_session_id));
        thread.insert("status".into(), json!("idle"));
        let applied = native_thread_id
            .as_ref()
            .and_then(|id| self.lock().applied_session_titles.get(id).cloned());
        if let Some(applied) = applied {
            let mut metadata = thread
                .get("nativeMetadata")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            metadata.insert("title".into(), normalize_title(Some(&applied)));
            thread.insert("nativeMetadata".into(), Value::Object(metadata));
        }
        thread.insert("updatedAt".into(), json!(now()));
        self.remember_provider_thread(&thread);
        Ok(Value::Object(schema::ordered(
            &thread,
            schema::PROVIDER_THREAD,
        )))
    }

    /// What `resumeThread` checks of a native session before it resumes it.
    fn check_resumable(
        &self,
        provider_thread: &Value,
        native_thread_id: &str,
    ) -> Result<(), Box<adapter_error::Tagged>> {
        // Whatever its transcript says: Claude Code only finds a session from the folder it ran
        // in, so a transcript that came here from the other computer may still not open.
        if provider_thread["status"] == "error" {
            return Err(Box::new(adapter_error::protocol(
                DRIVER,
                "The native session history is unusable.",
            )));
        }
        if let Some(title) = provider_thread["nativeMetadata"]["title"].as_str() {
            self.lock()
                .applied_session_titles
                .insert(native_thread_id.to_owned(), title.to_owned());
        }
        {
            let state = self.lock();
            // A live process holds the conversation even before saving it.
            if state.live_native_thread.as_deref() == Some(native_thread_id) {
                return Ok(());
            }
            if state.missing_native_threads.contains(native_thread_id) {
                return Err(Box::new(adapter_error::protocol(
                    DRIVER,
                    format!("Claude Code has no conversation {native_thread_id} to resume."),
                )));
            }
        }
        let transcript =
            transcript_state(&self.projects_dir(), native_thread_id).unwrap_or(Transcript::Missing);
        if transcript == Transcript::Empty {
            return Err(Box::new(adapter_error::protocol(
                DRIVER,
                format!("Claude session {native_thread_id} has no conversation to resume."),
            )));
        }
        // A session imported from the terminal has history but no provider turns of tern's;
        // opening it with its id as a new session fails "already in use".
        if transcript == Transcript::Conversation {
            self.lock()
                .opened_native_threads
                .insert(native_thread_id.to_owned());
        }
        Ok(())
    }

    /// `readThreadSnapshot`: Claude's adapter keeps none.
    pub(crate) fn read_thread_snapshot(&self, input: &Value) -> AdapterError {
        adapter_error::read_snapshot(
            DRIVER,
            input["providerThread"]["id"].as_str().unwrap_or_default(),
            &Text("Claude V2 adapter does not implement snapshots.".into()),
        )
        .into_adapter_error()
    }

    /// `getModelContextWindow`: the catalog's window for the selection, else the one results
    /// reported for its model.
    pub(crate) fn context_window(&self, selection: &Value) -> Option<f64> {
        let Ok(selection) = serde_json::from_value(selection.clone()) else {
            return None;
        };
        let catalog = self.host.model_catalog(&self.instance().instance_id);
        catalog.context_window_tokens(Some(&selection)).or_else(|| {
            let model = crate::model::compile(&selection, &catalog).api_model_id;
            self.shared
                .lock()
                .reported_context_windows
                .get(&model)
                .copied()
        })
    }
}
