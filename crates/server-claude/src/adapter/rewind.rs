//! Where a rollback resumes Claude's session and where a fork copies it up to
//! (`resolveClaudeRollbackResumeSessionAt` and `resolveClaudeForkUpToMessageId`): the assistant
//! message each turn recorded as its cursor, or the head a rollback pinned.

use serde_json::Value;

use crate::adapter::instance::DRIVER;

/// A turn id tern made up before Claude reported one (`isSyntheticClaudeTurnId`).
fn is_synthetic(native_turn_id: &str) -> bool {
    native_turn_id.starts_with("turn:")
}

/// The assistant message a turn recorded (`claudeTurnCursor`).
fn turn_cursor(turn: &Value) -> Option<&str> {
    let reference = &turn["nativeTurnRef"];
    if reference["driver"] != DRIVER {
        return None;
    }
    reference["nativeId"]
        .as_str()
        .filter(|native| !is_synthetic(native))
}

/// `isTerminalProviderTurn`.
fn is_terminal(turn: &Value) -> bool {
    matches!(
        turn["status"].as_str(),
        Some("completed" | "interrupted" | "failed" | "cancelled")
    )
}

/// `isCompactionCommandMessage`: a prompt that only asks Claude to compact.
fn is_compaction_command(message: &Value) -> bool {
    message["role"] == "user" && is_compaction_prompt(message)
}

/// A turn's message that only asks Claude to compact.
pub(crate) fn is_compaction_prompt(message: &Value) -> bool {
    message["text"]
        .as_str()
        .is_some_and(|text| text.trim().to_lowercase() == "/compact")
        && message["attachments"].as_array().is_none_or(Vec::is_empty)
}

fn ordinal(turn: &Value) -> i64 {
    turn["ordinal"].as_i64().unwrap_or_default()
}

/// The head a provider thread's rollback pinned (`getNativeConversationHeadId`).
pub(crate) fn conversation_head(provider_thread: &Value) -> Result<Option<String>, String> {
    let head = &provider_thread["nativeConversationHeadRef"];
    if head.is_null() {
        return Ok(None);
    }
    let id = provider_thread["id"].as_str().unwrap_or_default();
    if head["driver"] != DRIVER {
        return Err(format!(
            "Provider thread {id} has a non-Claude native conversation head reference."
        ));
    }
    match head["nativeId"].as_str() {
        Some(native) => Ok(Some(native.to_owned())),
        None => Err(format!(
            "Provider thread {id} has a Claude native conversation head reference without a native id."
        )),
    }
}

/// `resolveClaudeRollbackResumeSessionAt`: the message the rolled-back session resumes at, or
/// `None` to start over. Fails, saying why, when a turn kept no cursor and later turns ran.
pub(crate) fn rollback_resume_at(input: &Value) -> Result<Option<String>, String> {
    let provider_thread = &input["providerThread"];
    let thread_id = provider_thread["id"].as_str().unwrap_or_default();
    let target = &input["target"];
    if target["type"] == "thread_start" {
        return Ok(provider_thread["nativeMetadata"]["forkHeadMessageId"]
            .as_str()
            .map(str::to_owned));
    }
    let turn = &target["providerTurn"];
    let turn_id = turn["id"].as_str().unwrap_or_default();
    if turn["providerThreadId"] != provider_thread["id"] {
        return Err(format!(
            "Cannot roll back Claude thread {thread_id} to provider turn {turn_id}: target turn belongs to provider thread {}.",
            turn["providerThreadId"].as_str().unwrap_or_default()
        ));
    }
    if let Some(cursor) = turn_cursor(turn) {
        return Ok(Some(cursor.to_owned()));
    }
    let turns = input["providerThreadTurns"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let target_ordinal = ordinal(turn);
    if !turns
        .iter()
        .any(|later| ordinal(later) > target_ordinal && is_terminal(later))
    {
        return Ok(None);
    }
    // Only compaction can be left out without dropping a prompt the thread keeps.
    if target.get("message").is_some_and(is_compaction_command)
        && let Some(cursor) = turns
            .iter()
            .filter(|earlier| ordinal(earlier) < target_ordinal)
            .max_by_key(|earlier| ordinal(earlier))
            .and_then(turn_cursor)
    {
        return Ok(Some(cursor.to_owned()));
    }
    Err(format!(
        "Cannot roll back Claude thread {thread_id} to provider turn {turn_id}: no SDK assistant message cursor was recorded for that turn."
    ))
}

/// `resolveClaudeForkUpToMessageId`: the message the fork copies up to, or `None` for the
/// whole session.
pub(crate) fn fork_up_to(input: &Value) -> Result<Option<String>, String> {
    let (Some(turn_id), Some(turns)) = (
        input["providerTurnId"].as_str(),
        input["sourceProviderTurns"].as_array(),
    ) else {
        return Ok(None);
    };
    let source = &input["sourceProviderThread"];
    let source_id = source["id"].as_str().unwrap_or_default();
    let mut turns: Vec<&Value> = turns
        .iter()
        .filter(|turn| turn["providerThreadId"] == source["id"])
        .collect();
    turns.sort_by_key(|turn| ordinal(turn));
    let Some(boundary) = turns.iter().position(|turn| turn["id"] == turn_id) else {
        return Err(format!(
            "Cannot fork Claude thread from provider turn {turn_id}: source turn was not found in provider thread {source_id}."
        ));
    };
    if let Some(native) = turns[boundary]["nativeTurnRef"]["nativeId"]
        .as_str()
        .filter(|native| !is_synthetic(native))
    {
        return Ok(Some(native.to_owned()));
    }
    // The head marks this boundary only when no later turn, finished or running, wrote after it.
    if turns.len() == boundary + 1 {
        // Rollback pins the head but leaves the rolled-back turns in Claude's transcript.
        return conversation_head(source);
    }
    Err(format!(
        "Cannot fork Claude thread from prior provider turn {turn_id}: no SDK assistant message cursor was recorded for that turn."
    ))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn turn(id: &str, ordinal: i64, native: &str, status: &str) -> Value {
        json!({
            "id": id,
            "providerThreadId": "pt-1",
            "ordinal": ordinal,
            "status": status,
            "nativeTurnRef": { "driver": "claudeAgent", "nativeId": native },
        })
    }

    #[test]
    fn a_rollback_resumes_at_the_target_turns_message() {
        let turns = json!([
            turn("t1", 1, "msg-1", "completed"),
            turn("t2", 2, "turn:a2", "completed"),
            turn("t3", 3, "msg-3", "completed"),
        ]);
        let input = |target: Value, message: Value| {
            json!({
                "providerThread": { "id": "pt-1" },
                "providerThreadTurns": turns,
                "target": { "type": "provider_turn", "providerTurn": target, "message": message },
            })
        };
        assert_eq!(
            rollback_resume_at(&input(turns[0].clone(), Value::Null)),
            Ok(Some("msg-1".into()))
        );
        // A turn that kept no cursor, with later turns after it, cannot be told apart.
        assert!(
            rollback_resume_at(&input(
                turns[1].clone(),
                json!({ "role": "user", "text": "hi" })
            ))
            .is_err()
        );
        // A compaction is left out: the session resumes at the turn before it.
        assert_eq!(
            rollback_resume_at(&input(
                turns[1].clone(),
                json!({ "role": "user", "text": " /Compact " })
            )),
            Ok(Some("msg-1".into()))
        );
        // The last turn without a cursor needs nothing cut.
        let last = turn("t4", 4, "turn:a4", "running");
        assert_eq!(rollback_resume_at(&input(last, Value::Null)), Ok(None));
    }

    #[test]
    fn a_rollback_to_the_start_keeps_a_forks_head() {
        let input = json!({
            "providerThread": { "id": "pt-1", "nativeMetadata": { "forkHeadMessageId": "head-1" } },
            "target": { "type": "thread_start" },
        });
        assert_eq!(rollback_resume_at(&input), Ok(Some("head-1".into())));
        let fresh =
            json!({ "providerThread": { "id": "pt-1" }, "target": { "type": "thread_start" } });
        assert_eq!(rollback_resume_at(&fresh), Ok(None));
    }

    #[test]
    fn a_fork_copies_up_to_the_turns_message_or_the_pinned_head() {
        let source = json!({
            "id": "pt-1",
            "nativeConversationHeadRef": { "driver": "claudeAgent", "nativeId": "head-2" },
        });
        let turns = json!([
            turn("t1", 1, "msg-1", "completed"),
            turn("t2", 2, "turn:a2", "completed")
        ]);
        let input = |turn_id: &str| json!({ "sourceProviderThread": source, "sourceProviderTurns": turns, "providerTurnId": turn_id });
        assert_eq!(fork_up_to(&input("t1")), Ok(Some("msg-1".into())));
        assert_eq!(fork_up_to(&input("t2")), Ok(Some("head-2".into())));
        assert!(fork_up_to(&input("t9")).is_err());
        assert_eq!(
            fork_up_to(&json!({ "sourceProviderThread": source })),
            Ok(None)
        );
    }
}
