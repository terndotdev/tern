//! A thread's `/goal`, as Claude reports it (`nextClaudeGoal`): Claude Code confirms a goal
//! change as a reply of its own, and its goal Stop hook tells Claude what the last check found.

use serde_json::{Map, Value, json};

use super::result::text_from_content;

const GOAL_SET_PREFIX: &str = "Goal set: ";
const STOP_HOOK_PREFIX: &str = "Stop hook feedback:\n";

/// A reply Claude Code wrote itself, not the model, on the root conversation.
fn is_root_synthetic_reply(message: &Value) -> bool {
    message["type"] == "assistant"
        && message["parent_tool_use_id"].is_null()
        && message["message"]["model"] == "<synthetic>"
}

/// `CLAUDE_GOAL_ACTIVE`: `Goal active: <objective> (not yet evaluated)` or
/// `... (<n> turns)`, the objective as short as the rest allows.
fn active_goal(text: &str) -> Option<(&str, Option<u64>)> {
    let rest = text.strip_prefix("Goal active: ")?;
    let mut from = 0;
    while let Some(found) = rest[from..].find(" (") {
        let at = from + found;
        from = at + 1;
        if at == 0 {
            continue;
        }
        let tail = &rest[at + 2..];
        if tail.starts_with("not yet evaluated)") {
            return Some((&rest[..at], None));
        }
        let digits = tail.bytes().take_while(u8::is_ascii_digit).count();
        let unit = &tail[digits..];
        if digits > 0 && (unit.starts_with(" turn)") || unit.starts_with(" turns)")) {
            return Some((&rest[..at], tail[..digits].parse().ok()));
        }
    }
    None
}

/// A goal with its fields in the order the provider thread encodes them.
fn goal_value(
    objective: &str,
    status: &str,
    checks: Option<u64>,
    last_check: Option<&str>,
) -> Value {
    let mut goal = Map::new();
    goal.insert("objective".into(), json!(objective));
    goal.insert("status".into(), json!(status));
    if let Some(checks) = checks {
        goal.insert("checks".into(), json!(checks));
    }
    if let Some(last_check) = last_check {
        goal.insert("lastCheck".into(), json!(last_check));
    }
    Value::Object(goal)
}

/// `claudeStopHookFeedback`: what a blocking Stop hook told Claude when it continued the root
/// turn.
pub(crate) fn stop_hook_feedback(message: &Value) -> Option<String> {
    if message["type"] != "user"
        || !message["parent_tool_use_id"].is_null()
        || message["isSynthetic"] != true
    {
        return None;
    }
    let content = &message["message"]["content"];
    let text = match content {
        Value::String(text) => text.clone(),
        _ => content
            .as_array()
            .map(|parts| {
                parts
                    .iter()
                    .filter(|part| part["type"] == "text")
                    .filter_map(|part| part["text"].as_str())
                    .collect()
            })
            .unwrap_or_default(),
    };
    text.strip_prefix(STOP_HOOK_PREFIX).map(str::to_owned)
}

/// `isClaudeGoalAcknowledgement`: Claude Code's reply to a goal change, which the goal row shows
/// instead.
pub(crate) fn is_acknowledgement(message: &Value) -> bool {
    if !is_root_synthetic_reply(message) {
        return false;
    }
    let text = text_from_content(&message["message"]["content"]);
    let text = text.trim();
    text.starts_with(GOAL_SET_PREFIX) || text.starts_with("Goal cleared: ")
}

/// `nextClaudeGoal`: the goal after `message`, `Some(Null)` once cleared, or `None` when the
/// frame says nothing of it. `current` is the goal or `Null`.
pub(crate) fn next_goal(current: &Value, message: &Value) -> Option<Value> {
    // Claude Code drops a goal on a context-limit, auth or billing failure and says so only here.
    if message["type"] == "system"
        && message["subtype"] == "informational"
        && message["content"].as_str().is_some_and(|content| {
            content.starts_with("Goal cleared after an unrecoverable error (")
        })
    {
        return Some(Value::Null);
    }
    if message["type"] == "assistant" {
        if !is_root_synthetic_reply(message) {
            return None;
        }
        let text = text_from_content(&message["message"]["content"]);
        let text = text.trim();
        if let Some(objective) = text.strip_prefix(GOAL_SET_PREFIX) {
            let objective = objective.trim();
            return (!objective.is_empty()).then(|| goal_value(objective, "active", Some(0), None));
        }
        if text.starts_with("Goal cleared: ") || text.starts_with("No goal set") {
            return Some(Value::Null);
        }
        let (objective, checks) = active_goal(text)?;
        // The same goal keeps what it had; the report replaces its status and count.
        let mut next = match current {
            Value::Object(goal)
                if goal.get("objective").and_then(Value::as_str) == Some(objective) =>
            {
                goal.clone()
            }
            _ => Map::new(),
        };
        next.insert("objective".into(), json!(objective));
        next.insert("status".into(), json!("active"));
        next.insert("checks".into(), json!(checks.unwrap_or(0)));
        return Some(Value::Object(order(next)));
    }
    let objective = current["objective"].as_str()?;
    let feedback = stop_hook_feedback(message)?;
    let check = feedback.strip_prefix(&format!("[{objective}]: "))?;
    let mut next = current.as_object().cloned().unwrap_or_default();
    next.insert("status".into(), json!("active"));
    let checks = current["checks"].as_u64().unwrap_or(0) + 1;
    next.insert("checks".into(), json!(checks));
    next.insert("lastCheck".into(), json!(check.trim()));
    Some(Value::Object(order(next)))
}

/// `OrchestrationV2ProviderGoal`'s field order.
fn order(goal: Map<String, Value>) -> Map<String, Value> {
    tern_server_provider::schema::ordered(
        &goal,
        &[
            "objective",
            "status",
            "tokensUsed",
            "tokenBudget",
            "timeUsedSeconds",
            "checks",
            "lastCheck",
        ],
    )
}

/// The goal a completed turn met: Claude worked under it and nothing it waits on still runs.
pub(crate) fn completed(goal: &Value) -> Value {
    let objective = goal["objective"].as_str().unwrap_or_default();
    goal_value(objective, "complete", goal["checks"].as_u64(), None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synthetic(text: &str) -> Value {
        json!({
            "type": "assistant",
            "parent_tool_use_id": null,
            "message": { "model": "<synthetic>", "content": [{ "type": "text", "text": text }] },
        })
    }

    fn stop_hook(text: &str) -> Value {
        json!({
            "type": "user",
            "parent_tool_use_id": null,
            "isSynthetic": true,
            "message": { "content": format!("Stop hook feedback:\n{text}") },
        })
    }

    #[test]
    fn claude_code_reports_a_goal_set_checked_and_cleared() {
        let set = next_goal(&Value::Null, &synthetic("Goal set: ship the parser")).unwrap();
        assert_eq!(
            set,
            json!({ "objective": "ship the parser", "status": "active", "checks": 0 })
        );
        assert!(is_acknowledgement(&synthetic("Goal set: ship the parser")));

        let checked = next_goal(&set, &stop_hook("[ship the parser]: tests still fail ")).unwrap();
        assert_eq!(
            checked,
            json!({
                "objective": "ship the parser", "status": "active", "checks": 1,
                "lastCheck": "tests still fail",
            })
        );
        // Feedback from a hook that is not the goal's says nothing of it.
        assert_eq!(next_goal(&set, &stop_hook("lint failed")), None);

        let reported = next_goal(
            &checked,
            &synthetic("Goal active: ship the parser (3 turns)"),
        );
        assert_eq!(
            reported,
            Some(json!({
                "objective": "ship the parser", "status": "active", "checks": 3,
                "lastCheck": "tests still fail",
            }))
        );
        assert_eq!(
            next_goal(&set, &synthetic("Goal active: a (b) (not yet evaluated)")),
            Some(json!({ "objective": "a (b)", "status": "active", "checks": 0 }))
        );

        assert_eq!(
            next_goal(&set, &synthetic("Goal cleared: done")),
            Some(Value::Null)
        );
        let failure = json!({
            "type": "system", "subtype": "informational",
            "content": "Goal cleared after an unrecoverable error (billing)",
        });
        assert_eq!(next_goal(&set, &failure), Some(Value::Null));
    }

    #[test]
    fn the_models_own_replies_say_nothing_of_the_goal() {
        let mut reply = synthetic("Goal set: not really");
        reply["message"]["model"] = json!("claude-opus-5-5");
        assert_eq!(next_goal(&Value::Null, &reply), None);
        assert!(!is_acknowledgement(&reply));
        assert_eq!(next_goal(&Value::Null, &stop_hook("[x]: y")), None);
    }
}
