//! What an adapter emits for a subagent the agent started itself (`subagentProjection.ts`): the
//! child thread's title and record, and the messages of its conversation.

use serde_json::{Map, Value, json};

/// `subagentThreadTitle`: the subagent's title or prompt, cut to 72 characters, else the
/// parent's title with the subagent's ordinal.
pub fn subagent_thread_title(
    parent_title: &str,
    title: Option<&str>,
    prompt: &str,
    ordinal: usize,
) -> String {
    let trimmed = |value: &str| {
        let value = crate::js::js_trim_start(crate::js::js_trim_end(value));
        (!value.is_empty()).then(|| value.to_owned())
    };
    let Some(detail) = title.and_then(trimmed).or_else(|| trimmed(prompt)) else {
        return format!("{parent_title} subagent {ordinal}");
    };
    let units: Vec<u16> = detail.encode_utf16().collect();
    if units.len() <= 72 {
        return detail;
    }
    let mut end = 69;
    // A cut between a surrogate pair keeps the pair whole.
    if (0xd800..=0xdbff).contains(&units[end - 1]) && (0xdc00..=0xdfff).contains(&units[end]) {
        end -= 1;
    }
    format!("{}...", String::from_utf16_lossy(&units[..end]))
}

/// `makeSubagentChildThread`'s input.
pub struct ChildThread<'a> {
    pub parent_thread: &'a Value,
    pub child_thread_id: &'a str,
    pub parent_node_id: &'a str,
    pub active_provider_thread_id: Option<&'a str>,
    pub provider_instance_id: &'a str,
    pub model_selection: Value,
    pub title: &'a str,
    pub now: &'a str,
    pub created_by: &'a str,
    pub creation_source: &'a str,
}

/// `makeSubagentChildThread`: the child thread, inheriting the parent's record but what is the
/// parent's alone.
pub fn subagent_child_thread(input: ChildThread<'_>) -> Map<String, Value> {
    let mut thread = input.parent_thread.as_object().cloned().unwrap_or_default();
    // The remote parent delegated the parent thread, not its subagents.
    thread.remove("delegatedFrom");
    // `historyOrigin: undefined` leaves the key out.
    thread.remove("historyOrigin");
    let parent = input.parent_thread;
    let fields = json!({
        "createdBy": input.created_by,
        "creationSource": input.creation_source,
        "id": input.child_thread_id,
        "title": input.title,
        "titleRegeneration": null,
        "titleRenamed": false,
        "linkedPullRequest": null,
        "pullRequests": [],
        "providerInstanceId": input.provider_instance_id,
        "modelSelection": input.model_selection,
        "activeProviderThreadId": input.active_provider_thread_id,
        "lineage": {
            "parentThreadId": parent["id"],
            "relationshipToParent": "subagent",
            "rootThreadId": parent["lineage"]["rootThreadId"],
        },
        "forkedFrom": { "type": "node", "nodeId": input.parent_node_id },
        "createdAt": input.now,
        "updatedAt": input.now,
        "archivedAt": null,
        "settledOverride": null,
        "settledAt": null,
        "snoozedUntil": null,
        "snoozedAt": null,
        "pinnedAt": null,
        "pinOrderKey": null,
        "autoSettleDisabledAt": null,
        // A guest link belongs to the thread it was made for.
        "guestShare": null,
        "lastVisitedAt": null,
        "deletedAt": null,
    });
    if let Value::Object(fields) = fields {
        thread.extend(fields);
    }
    thread
}

/// `makeSubagentConversationArtifacts`'s input.
pub struct ConversationArtifacts<'a> {
    pub message_id: &'a str,
    /// The parent thread, on a user message.
    pub sender_thread_id: Option<&'a str>,
    pub turn_item_id: &'a str,
    pub thread_id: &'a str,
    pub root_node_id: &'a str,
    pub provider_thread_id: Option<&'a str>,
    pub provider_turn_id: Option<&'a str>,
    pub native_item_ref: Value,
    /// `user` or `assistant`.
    pub role: &'a str,
    pub text: &'a str,
    /// On a user message, whether its prompt is a workflow's script; `None` leaves it out.
    pub workflow_script: Option<bool>,
    pub ordinal: i64,
    pub now: &'a str,
}

/// `makeSubagentConversationArtifacts`: one settled message of the child's conversation and
/// its turn item.
pub fn subagent_conversation_artifacts(
    input: ConversationArtifacts<'_>,
) -> (Map<String, Value>, Map<String, Value>) {
    let user = input.role == "user";
    let mut message = Map::new();
    message.insert("createdBy".into(), json!("agent"));
    message.insert("creationSource".into(), json!("provider"));
    // In `OrchestrationV2ConversationMessage`'s order, as the bridge encodes it.
    if user && let Some(sender) = input.sender_thread_id {
        message.insert("senderThreadId".into(), json!(sender));
    }
    if user && let Some(script) = input.workflow_script {
        message.insert("workflowScript".into(), json!(script));
    }
    message.insert("id".into(), json!(input.message_id));
    message.insert("threadId".into(), json!(input.thread_id));
    message.insert("runId".into(), Value::Null);
    message.insert("nodeId".into(), json!(input.root_node_id));
    message.insert("role".into(), json!(input.role));
    message.insert("text".into(), json!(input.text));
    message.insert("attachments".into(), json!([]));
    message.insert("streaming".into(), json!(false));
    message.insert("createdAt".into(), json!(input.now));
    message.insert("updatedAt".into(), json!(input.now));

    let mut item = Map::new();
    item.insert("id".into(), json!(input.turn_item_id));
    item.insert("threadId".into(), json!(input.thread_id));
    item.insert("runId".into(), Value::Null);
    item.insert("nodeId".into(), json!(input.root_node_id));
    item.insert("providerThreadId".into(), json!(input.provider_thread_id));
    item.insert("providerTurnId".into(), json!(input.provider_turn_id));
    item.insert("nativeItemRef".into(), input.native_item_ref);
    item.insert("parentItemId".into(), Value::Null);
    item.insert("ordinal".into(), json!(input.ordinal));
    item.insert("status".into(), json!("completed"));
    item.insert("title".into(), Value::Null);
    item.insert("startedAt".into(), json!(input.now));
    item.insert("completedAt".into(), json!(input.now));
    item.insert("updatedAt".into(), json!(input.now));
    item.insert("messageId".into(), json!(input.message_id));
    item.insert("text".into(), json!(input.text));
    if user {
        item.insert("createdBy".into(), json!("agent"));
        item.insert("creationSource".into(), json!("provider"));
        item.insert("type".into(), json!("user_message"));
        if let Some(sender) = input.sender_thread_id {
            item.insert("senderThreadId".into(), json!(sender));
        }
        if let Some(script) = input.workflow_script {
            item.insert("workflowScript".into(), json!(script));
        }
        item.insert("inputIntent".into(), json!("turn_start"));
        item.insert("attachments".into(), json!([]));
    } else {
        item.insert("type".into(), json!("assistant_message"));
        item.insert("streaming".into(), json!(false));
    }
    (message, item)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_subagent_thread_is_titled_by_its_title_or_prompt() {
        assert_eq!(
            subagent_thread_title("Parent", Some("  Review  "), "p", 1),
            "Review"
        );
        assert_eq!(
            subagent_thread_title("Parent", None, " Fix it ", 1),
            "Fix it"
        );
        assert_eq!(
            subagent_thread_title("Parent", Some(" "), "", 3),
            "Parent subagent 3"
        );
        let long = "a".repeat(80);
        assert_eq!(
            subagent_thread_title("Parent", None, &long, 1),
            format!("{}...", "a".repeat(69))
        );
        // A cut through a surrogate pair keeps the pair out.
        let emoji = format!("{}😀{}", "a".repeat(68), "b".repeat(10));
        assert_eq!(
            subagent_thread_title("Parent", None, &emoji, 1),
            format!("{}...", "a".repeat(68))
        );
    }

    #[test]
    fn a_child_thread_keeps_the_parents_record_but_its_own_links() {
        let parent = json!({
            "id": "t1",
            "projectId": "p1",
            "delegatedFrom": { "nodeId": "remote" },
            "historyOrigin": { "kind": "import" },
            "lineage": { "rootThreadId": "t0" },
            "linkedPullRequest": { "number": 1 },
            "pinnedAt": "2026-01-01T00:00:00.000Z",
        });
        let child = subagent_child_thread(ChildThread {
            parent_thread: &parent,
            child_thread_id: "t2",
            parent_node_id: "n1",
            active_provider_thread_id: None,
            provider_instance_id: "local",
            model_selection: json!({ "instanceId": "local", "model": "m" }),
            title: "Child",
            now: "2026-12-08T00:00:00.000Z",
            created_by: "agent",
            creation_source: "provider",
        });
        assert_eq!(child["projectId"], "p1");
        assert!(!child.contains_key("delegatedFrom"));
        assert!(!child.contains_key("historyOrigin"));
        assert_eq!(child["linkedPullRequest"], json!(null));
        assert_eq!(child["pinnedAt"], json!(null));
        assert_eq!(
            child["lineage"],
            json!({ "parentThreadId": "t1", "relationshipToParent": "subagent", "rootThreadId": "t0" })
        );
        assert_eq!(
            child["forkedFrom"],
            json!({ "type": "node", "nodeId": "n1" })
        );
    }
}
