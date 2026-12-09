//! The operations on a thread beside its turns: a model or title change applied to the running
//! query, compaction, an MCP server's sign-in, rollback and fork.

use std::sync::Arc;
use std::time::Duration;

use serde_json::{Map, Value, json};
use tern_server_provider::adapter_error::{self, Cause};
use tern_server_provider::model_options::ModelSelection;
use tern_server_provider::{AdapterError, schema};

use super::threads::Text;
use super::{Session, now};
use crate::adapter::instance::DRIVER;
use crate::adapter::rewind;
use crate::model::{self, CompiledSelection};
use crate::pipe::{Control, HistoryCall, HistoryTarget, QueryControl, SdkError};
use crate::query::runner::RunnerError;

/// How long a rename may take before the next turn tries it again.
const RENAME_TIMEOUT: Duration = Duration::from_secs(10);

/// How long a rollback or fork waits for the live query to exit before it lets it go.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(10);

/// A provider thread's native session.
fn native_of(provider_thread: &Value) -> Option<&str> {
    provider_thread["nativeThreadRef"]["nativeId"].as_str()
}

/// `getNativeThreadId`: the native session, or the protocol error's detail.
fn native_thread_id(provider_thread: &Value) -> Result<String, String> {
    native_of(provider_thread)
        .map(str::to_owned)
        .ok_or_else(|| {
            format!(
                "Provider thread {} is missing a native Claude session id.",
                provider_thread["id"].as_str().unwrap_or_default()
            )
        })
}

/// `pastedUrl`: an address copied from an address bar, which can hide its `http://`.
pub(crate) fn pasted_url(value: &str) -> Option<String> {
    let pasted = value.trim();
    let has_scheme = pasted.split_once("://").is_some_and(|(scheme, _)| {
        let mut chars = scheme.chars();
        chars
            .next()
            .is_some_and(|first| first.is_ascii_alphabetic())
            && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'))
    });
    let address = if has_scheme {
        pasted.to_owned()
    } else {
        format!("http://{pasted}")
    };
    url::Url::parse(&address).ok().map(String::from)
}

impl Session {
    /// The running query's control for `provider_thread`, unless it is closing
    /// (`liveQueryForThread`). After `/clear` the thread carries the new session id while the
    /// query keeps the old one.
    fn live_control_for(&self, provider_thread: &Value) -> Option<Arc<dyn QueryControl>> {
        let native = native_of(provider_thread)?;
        let state = self.lock();
        let live = state.live.as_ref().filter(|live| !live.stopping)?;
        let cleared = state.cleared_native_sessions.get(&live.native_thread_id);
        (live.native_thread_id == native || cleared.is_some_and(|id| id == native))
            .then(|| live.control.clone())
    }

    /// `applySelectionLive`: the model and its settings change on the running query. A failed
    /// update clears what the query is known to run, so the next turn opens it again.
    pub(crate) async fn apply_selection_live(
        &self,
        number: u64,
        control: &Arc<dyn QueryControl>,
        selection: CompiledSelection,
    ) -> Result<(), SdkError> {
        // A model Claude's launcher picked stays unless the model changed or an update failed.
        let set_model = {
            let state = self.lock();
            state
                .live
                .as_ref()
                .filter(|live| live.number == number)
                .is_some_and(|live| {
                    live.query_identity.is_empty() || live.api_model_id != selection.api_model_id
                })
        };
        let mut applied = Ok(Value::Null);
        if set_model {
            applied = control
                .control(Control::SetModel(selection.api_model_id.clone()))
                .await;
        }
        if applied.is_ok() {
            applied = control
                .control(Control::ApplyFlagSettings(selection.flag_settings()))
                .await;
        }
        let mut state = self.lock();
        let Some(live) = state.live.as_mut().filter(|live| live.number == number) else {
            return applied.map(drop);
        };
        match applied {
            Ok(_) => {
                live.query_identity = selection.query_identity.clone();
                live.api_model_id = selection.api_model_id.clone();
                live.selection = Some(selection);
                Ok(())
            }
            Err(error) => {
                live.query_identity.clear();
                Err(error)
            }
        }
    }

    /// `applyModelSelection`: a model change applies to the running query when it can switch
    /// to it; otherwise it waits for the next turn, which checks it against the turn's mode.
    pub(crate) async fn apply_model_selection(&self, input: Value) -> Result<Value, AdapterError> {
        let Some(native) = native_of(&input["providerThread"]) else {
            return Ok(Value::Null);
        };
        let Ok(selection) =
            serde_json::from_value::<ModelSelection>(input["modelSelection"].clone())
        else {
            return Ok(Value::Null);
        };
        let catalog = self.host.model_catalog(&self.instance.instance_id);
        let next = model::compile(&selection, &catalog);
        let live = {
            let state = self.lock();
            state
                .live
                .as_ref()
                .filter(|live| !live.stopping && live.native_thread_id == native)
                .and_then(|live| {
                    let current = live.selection.as_ref()?;
                    (live.query_identity != next.query_identity
                        && current.api_model_id == next.api_model_id
                        && current.can_apply_live(&next))
                    .then(|| (live.number, live.control.clone()))
                })
        };
        if let Some((number, control)) = live
            && let Err(error) = self.apply_selection_live(number, &control, next).await
        {
            let error = error.to_string();
            tracing::warn!(error, "Claude did not take the model change");
        }
        Ok(Value::Null)
    }

    /// `applySessionTitle`: `claude --resume` shows the native title. A failed or slow rename
    /// forgets the applied title, so the next turn, even after a restart, sends it again.
    pub(crate) async fn apply_session_title(
        &self,
        control: &Arc<dyn QueryControl>,
        native_thread_id: &str,
        title: &str,
    ) {
        if self
            .lock()
            .applied_session_titles
            .get(native_thread_id)
            .is_some_and(|applied| applied == title)
        {
            return;
        }
        let rename = control.control(Control::Request(json!({
            "subtype": "rename_session",
            "title": title,
            "source": "host",
        })));
        let renamed = matches!(
            tokio::time::timeout(RENAME_TIMEOUT, rename).await,
            Ok(Ok(_))
        );
        let remembered = {
            let mut state = self.lock();
            if renamed {
                state
                    .applied_session_titles
                    .insert(native_thread_id.to_owned(), title.to_owned());
            } else {
                state.applied_session_titles.remove(native_thread_id);
            }
            state.last_provider_thread.get(native_thread_id).cloned()
        };
        if let Some(remembered) = remembered {
            self.remember_provider_thread(&remembered);
        }
    }

    /// `applyThreadTitle`: a renamed thread renames its running session.
    pub(crate) async fn apply_thread_title(&self, input: Value) -> Result<Value, AdapterError> {
        let Some(native) = native_of(&input["providerThread"]) else {
            return Ok(Value::Null);
        };
        let Some(title) = input["title"].as_str() else {
            return Ok(Value::Null);
        };
        let control = {
            let state = self.lock();
            state
                .live
                .as_ref()
                .filter(|live| !live.stopping && live.native_thread_id == native)
                .map(|live| live.control.clone())
        };
        if let Some(control) = control {
            self.apply_session_title(&control, native, title).await;
        }
        Ok(Value::Null)
    }

    /// `compactThread`: a turn that asks Claude to `/compact`.
    pub(crate) async fn compact_thread(&self, mut input: Value) -> Result<Value, AdapterError> {
        input["message"]["text"] = json!("/compact");
        self.start_turn(input).await
    }

    /// `mcpSignIn.start` and `.complete`, on the running query: Claude opens the sign-in and
    /// takes the address the browser went back to.
    pub(crate) async fn mcp_sign_in(&self, input: Value) -> Result<Value, AdapterError> {
        let server = input["server"].as_str().unwrap_or_default().to_owned();
        let fail =
            |detail: String| adapter_error::mcp_sign_in(&server, detail).into_adapter_error();
        let Some(control) = self.live_control_for(&input["providerThread"]) else {
            return Err(adapter_error::session_stopped(DRIVER).into_adapter_error());
        };
        if input["operation"] == "start" {
            let reply = control
                .control(Control::Request(json!({
                    "subtype": "mcp_authenticate",
                    "serverName": server,
                })))
                .await
                .ok()
                .filter(Value::is_object)
                .ok_or_else(|| fail(format!("Claude couldn't start the sign-in to {server}.")))?;
            let url = match (&reply["requiresUserAction"], reply["authUrl"].as_str()) {
                (Value::Bool(true), Some(url)) => json!(url),
                _ => Value::Null,
            };
            return Ok(json!({ "authorizationUrl": url }));
        }
        let statuses = control
            .control(Control::McpServerStatus)
            .await
            .map_err(|_| fail(format!("Claude couldn't finish the sign-in to {server}.")))?;
        // A browser on this machine may already have finished it on Claude's own page.
        let connected = statuses.as_array().is_some_and(|statuses| {
            statuses
                .iter()
                .find(|status| status["name"] == server.as_str())
                .is_some_and(|status| status["status"] == "connected")
        });
        if connected {
            return Ok(Value::Null);
        }
        let pasted =
            pasted_url(input["callbackUrl"].as_str().unwrap_or_default()).ok_or_else(|| {
                fail("That isn't an address. Paste the whole address from your browser.".into())
            })?;
        control
            .control(Control::Request(json!({
                "subtype": "mcp_oauth_callback_url",
                "serverName": server,
                "callbackUrl": pasted,
            })))
            .await
            .map_err(|_| {
                fail("Claude didn't accept that address. Paste the address your browser went to after you approved, or start again.".into())
            })?;
        // The CLI reconnects after its own callback page, but not after a pasted address.
        control
            .control(Control::ReconnectMcpServer(server.clone()))
            .await
            .map_err(|_| {
                fail(format!(
                    "Signed in, but {server} didn't reconnect. Restart the agent session to use it."
                ))
            })?;
        Ok(Value::Null)
    }

    /// A turn that still runs blocks a rollback or a fork: the protocol error's detail.
    fn refuse_while_running(&self, what: &str, provider_thread_id: &str) -> Result<(), String> {
        match self.lock().active_turn.as_ref() {
            Some(turn) => Err(format!(
                "Cannot {what} Claude provider thread {provider_thread_id} while provider turn {} is active.",
                turn.provider_turn_id
            )),
            None => Ok(()),
        }
    }

    /// `closeLiveQueryForNativeThread`: the live query on `native_thread_id` closes, so its
    /// session files stop changing. One that does not exit in time is let go as if it had.
    async fn close_live_query_for(&self, native_thread_id: &str) {
        let closing = {
            let mut state = self.lock();
            let cleared = state
                .live
                .as_ref()
                .and_then(|live| state.cleared_native_sessions.get(&live.native_thread_id))
                .cloned();
            state
                .live
                .as_mut()
                .filter(|live| {
                    live.native_thread_id == native_thread_id
                        || cleared.as_deref() == Some(native_thread_id)
                })
                .map(|live| {
                    live.stopping = true;
                    (live.number, live.control.clone(), live.closed.clone())
                })
        };
        let Some((number, control, mut closed)) = closing else {
            return;
        };
        let _ = control.close(false).await;
        if tokio::time::timeout(CLOSE_TIMEOUT, closed.wait_for(|closed| *closed))
            .await
            .is_ok()
        {
            return;
        }
        tracing::warn!(
            native_thread_id,
            "Claude's query did not exit before the rollback or fork"
        );
        self.query_ended(number, &crate::pipe::QueryEnd::default());
    }

    /// `rollbackThread`: the thread goes back to a turn. Claude's session resumes at that
    /// turn's message on the next turn; a rollback to the start opens a new session.
    pub(crate) async fn rollback_thread(&self, input: Value) -> Result<Value, AdapterError> {
        let _permit = self.transition.lock().await;
        let provider_thread = &input["providerThread"];
        let provider_thread_id = provider_thread["id"].as_str().unwrap_or_default();
        let fail = |cause: &dyn Cause| {
            adapter_error::rollback_thread(DRIVER, provider_thread_id, cause).into_adapter_error()
        };
        self.refuse_while_running("roll back", provider_thread_id)
            .map_err(|detail| fail(&adapter_error::protocol(DRIVER, detail)))?;
        let native = native_thread_id(provider_thread)
            .map_err(|detail| fail(&adapter_error::protocol(DRIVER, detail)))?;
        self.close_live_query_for(&native).await;
        let resume_at = rewind::rollback_resume_at(&input).map_err(|cause| {
            adapter_error::rollback_thread(DRIVER, provider_thread_id, &Text(cause))
                .into_adapter_error()
        })?;
        let now = now();
        let thread = if input["target"]["type"] == "thread_start" && resume_at.is_none() {
            let app_thread_id = provider_thread["appThreadId"].as_str().unwrap_or_default();
            let mut thread =
                self.new_provider_thread(app_thread_id, &uuid::Uuid::new_v4().to_string(), None);
            for key in ["ownerNodeId", "forkedFrom", "handoffIds"] {
                if let Some(value) = provider_thread.get(key).filter(|value| !value.is_null()) {
                    thread.insert(key.into(), value.clone());
                }
            }
            thread
        } else {
            let mut thread = schema::object(provider_thread.clone());
            // The rewound history may no longer hold the notes tern delivered.
            match thread.get_mut("nativeMetadata") {
                Some(Value::Object(metadata)) => {
                    metadata.remove("claudeDeliveredAppContext");
                }
                Some(Value::Null) => {}
                _ => {
                    thread.insert("nativeMetadata".into(), json!({}));
                }
            }
            thread.insert("providerSessionId".into(), json!(self.provider_session_id));
            thread.insert(
                "nativeConversationHeadRef".into(),
                match resume_at {
                    Some(at) => json!({ "driver": DRIVER, "nativeId": at, "strength": "weak" }),
                    None => Value::Null,
                },
            );
            thread.insert("status".into(), json!("idle"));
            thread.insert(
                "lastRunOrdinal".into(),
                input["target"]["appRunOrdinal"].clone(),
            );
            thread.insert("updatedAt".into(), json!(now));
            thread
        };
        Ok(json!({
            "providerThread": schema::ordered(&thread, schema::PROVIDER_THREAD),
            "messages": [],
            "runtimeRequests": [],
        }))
    }

    /// `forkThread`: Claude copies the session, up to the turn the fork starts from, into a
    /// new one for the target thread.
    pub(crate) async fn fork_thread(&self, input: Value) -> Result<Value, AdapterError> {
        let _permit = self.transition.lock().await;
        let source = &input["sourceProviderThread"];
        let source_id = source["id"].as_str().unwrap_or_default();
        let fail = |cause: &dyn Cause| {
            adapter_error::fork_thread(DRIVER, source_id, cause).into_adapter_error()
        };
        self.refuse_while_running("fork", source_id)
            .map_err(|detail| fail(&adapter_error::protocol(DRIVER, detail)))?;
        let native = native_thread_id(source)
            .map_err(|detail| fail(&adapter_error::protocol(DRIVER, detail)))?;
        self.close_live_query_for(&native).await;
        let up_to = rewind::fork_up_to(&input)
            .map_err(|cause| fail(&adapter_error::fork_thread(DRIVER, source_id, &Text(cause))))?;
        // A moved project still has its transcript under the old folder, so the SDK finds the
        // session by its id within this Claude home.
        let target = HistoryTarget {
            session_id: native,
            dir: None,
            config_dir: self
                .instance
                .environment
                .get("CLAUDE_CONFIG_DIR")
                .and_then(Value::as_str)
                .map(str::to_owned),
        };
        let forked = self
            .host
            .sdk()
            .history(
                HistoryCall::Fork {
                    up_to_message_id: up_to,
                },
                target,
            )
            .await
            .map_err(|error| fail(&RunnerError::sdk("forkSession", &error)))?;
        let Some(session_id) = forked["sessionId"].as_str() else {
            return Err(fail(&Text(
                "Claude's fork returned no session id.".to_owned(),
            )));
        };
        self.lock()
            .opened_native_threads
            .insert(session_id.to_owned());
        let target_thread_id = input["targetThreadId"].as_str().unwrap_or_default();
        let mut thread = self.new_provider_thread(target_thread_id, session_id, None);
        thread.insert(
            "ownerNodeId".into(),
            input.get("ownerNodeId").cloned().unwrap_or(Value::Null),
        );
        let mut forked_from = Map::new();
        forked_from.insert("providerThreadId".into(), json!(source_id));
        if let Some(turn_id) = input["providerTurnId"].as_str() {
            forked_from.insert("providerTurnId".into(), json!(turn_id));
        }
        thread.insert("forkedFrom".into(), Value::Object(forked_from));
        // A native fork keeps the documents and images, so it inherits their whole budget.
        let mut metadata = Map::new();
        if let Some(head) = forked["headMessageId"].as_str() {
            metadata.insert("forkHeadMessageId".into(), json!(head));
        }
        if let Some(budget) = source["nativeMetadata"].get("claudeAttachmentBudget") {
            metadata.insert("claudeAttachmentBudget".into(), budget.clone());
        }
        if !metadata.is_empty() {
            thread.insert("nativeMetadata".into(), Value::Object(metadata));
        }
        Ok(Value::Object(schema::ordered(
            &thread,
            schema::PROVIDER_THREAD,
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::pasted_url;

    #[test]
    fn a_pasted_address_may_leave_out_its_scheme() {
        assert_eq!(
            pasted_url("  localhost:3118/callback?code=1&state=2 ").as_deref(),
            Some("http://localhost:3118/callback?code=1&state=2")
        );
        assert_eq!(
            pasted_url("https://example.com/cb?code=1").as_deref(),
            Some("https://example.com/cb?code=1")
        );
        assert_eq!(pasted_url("not an address"), None);
    }
}
