//! Thread organization on the same decider as the desktop.
use serde_json::{Value, json};
use tern_server_projection::reads;

use super::{AgentTools, ToolResult, answer, check_limit, command_id, text};

impl AgentTools<'_> {
    pub(crate) async fn organize(&self, input: &Value) -> ToolResult {
        let caller = self.caller_shell(true).await?;
        let target = self.target(input).await?;
        let limit = self.caller.limit(&caller);
        check_limit(&limit, &target)?;
        let mut command = json!({"threadId": target["id"], "commandId": command_id()});
        let action = text(input, "action");
        command["type"] = json!(match action {
            "settle" => {
                command["byOwnAgent"] = json!(self.caller.thread_id() == target["id"].as_str());
                command["limit"] = json!({"runtimeMode": limit.runtime_mode, "interactionMode": limit.interaction_mode});
                return answer(self.threads.settle_thread(&command).await);
            }
            "snooze" => {
                if input["snoozedUntil"].is_null() {
                    return Err("snooze requires snoozedUntil.".to_owned());
                }
                command["snoozedUntil"] = input["snoozedUntil"].clone();
                "thread.snooze"
            }
            "unsnooze" | "unsettle" => {
                command["reason"] = json!("user");
                if action == "unsnooze" {
                    "thread.unsnooze"
                } else {
                    "thread.unsettle"
                }
            }
            "mark_unread" => "thread.mark-unread",
            "pin" => {
                let db = self.threads.db().clone();
                if let Some(order) = tokio::task::spawn_blocking(move || {
                    let index = reads::active_shell_index(&db).ok()?;
                    let first = index
                        .as_array()?
                        .iter()
                        .filter(|entry| !entry["pinnedAt"].is_null())
                        .filter_map(|entry| entry["pinOrderKey"].as_str())
                        .min();
                    top_key(first)
                })
                .await
                .ok()
                .flatten()
                {
                    command["orderKey"] = json!(order);
                }
                "thread.pin"
            }
            "unpin" => "thread.unpin",
            _ => return Err("Unknown thread organization action.".to_owned()),
        });
        let result = answer(self.threads.dispatch_with(&command, Some(limit)).await)?;
        Ok(json!({"sequence": result["sequence"]}))
    }
}

/// The fractional pin key before the first existing key, as when pinning from the sidebar.
fn top_key(first: Option<&str>) -> Option<String> {
    let Some(first) = first else {
        return Some("n".to_owned());
    };
    let (tier, digits) = first
        .strip_prefix('0')
        .map_or(("", first), |key| ("0", key));
    if digits.ends_with('a') || !digits.bytes().all(|digit| digit.is_ascii_lowercase()) {
        return None;
    }
    let split = digits.bytes().position(|digit| digit != b'a')?;
    let distance = digits.as_bytes()[split] - b'a';
    let digit = if distance == 1 && split + 1 < digits.len() {
        'b'
    } else if distance == 1 {
        return Some(format!("{tier}{}an", &digits[..split]));
    } else {
        char::from(b'a' + distance.div_ceil(2))
    };
    Some(format!("{tier}{}{digit}", &digits[..split]))
}
