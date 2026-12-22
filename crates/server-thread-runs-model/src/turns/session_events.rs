//! What a provider session reports outside any turn: which events belong to the session rather
//! than to a run, and the thread each is ingested for (`scoped_thread`, `ingested_for`), and the
//! predicted next prompts kept of its threads (`suggestion`, `keep_suggestion`).
//! `tern-server-threads` routes every other event to the runs that subscribed.

use serde_json::{Value, json};

/// `MAX_PROMPT_SUGGESTIONS`: suggestions outlive their sessions, so only the most recently
/// updated threads keep one.
pub const MAX_PROMPT_SUGGESTIONS: usize = 256;

/// `sessionScopedArtifactThreadId`: the thread of an event that belongs to the session rather
/// than to a turn, which the session pump ingests itself.
pub fn scoped_thread(event: &Value) -> Option<String> {
    let thread = |value: &Value| value.as_str().map(str::to_owned);
    match event["type"].as_str()? {
        "provider_thread.updated" if event["sessionScoped"] == true => {
            thread(&event["providerThread"]["appThreadId"])
        }
        "runtime_request.updated" if event["runtimeRequest"]["providerTurnId"].is_null() => {
            thread(&event["threadId"])
        }
        "node.updated"
            if event["node"]["runId"].is_null() && !event["node"]["runtimeRequestId"].is_null() =>
        {
            thread(&event["node"]["threadId"])
        }
        "turn_item.updated" => {
            let item = &event["turnItem"];
            if item["type"] == "command_execution" {
                return (event["sessionScoped"] == true)
                    .then(|| thread(&item["threadId"]))
                    .flatten();
            }
            (item["runId"].is_null()
                && matches!(
                    item["type"].as_str(),
                    Some("approval_request" | "user_input_request")
                ))
            .then(|| thread(&item["threadId"]))
            .flatten()
        }
        _ => None,
    }
}

/// Whether an event of the session's own is ingested for `thread_id`, the thread it names: a
/// provider thread or a command only for the thread the session serves, `session_thread_id`,
/// and a question for any.
pub fn ingested_for(event: &Value, session_thread_id: &str, thread_id: &str) -> bool {
    let attached_only = event["type"] == "provider_thread.updated"
        || (event["type"] == "turn_item.updated"
            && event["turnItem"]["type"] == "command_execution");
    !attached_only || session_thread_id == thread_id
}

/// The thread a `prompt_suggestion.updated` names, with its predicted next prompt.
pub fn suggestion(event: &Value) -> Option<(String, Value)> {
    let thread_id = event["threadId"].as_str()?;
    Some((
        thread_id.to_owned(),
        json!({ "runId": event["runId"], "text": event["text"] }),
    ))
}

/// Keeps a thread's predicted next prompt last, replacing the one before.
pub fn keep_suggestion(suggestions: &mut Vec<(String, Value)>, suggestion: (String, Value)) {
    suggestions.retain(|(thread, _)| *thread != suggestion.0);
    suggestions.push(suggestion);
    let over = suggestions.len().saturating_sub(MAX_PROMPT_SUGGESTIONS);
    suggestions.drain(..over);
}
