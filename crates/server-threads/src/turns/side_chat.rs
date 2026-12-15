//! Side chats: the thread `/side` and `/btw` open beside another, a fork of it (`sideChat` in
//! its lineage) that shares its worktree. Its first message carries what the main thread did
//! since the side chat's starting point, ported from `ContextHandoffService.prepareSideChatContext`
//! and `makeSideChatContext` and the side chat part of `dispatchMessage` in `Orchestrator.ts`. The
//! context rides ahead of the provider prompt, never replayed as budgeted history
//! (`isSideChatContextHandoff`), and waits for a turn that sends a prompt.

use rusqlite::Transaction;
use serde_json::{Map, Value, json};
use tern_server_wire::schema::{is_js_whitespace, js_trim};

use super::fork::{covered_ordinals, inherited_items, run_items, visible_items};
use super::ids;
use super::rollback::records;

type Record = Map<String, Value>;

/// `SIDE_CHAT_CONTEXT_MAX_CHARS`, in UTF-16 code units as JavaScript counts them.
const CONTEXT_MAX_CHARS: usize = 8_000;

fn text<'a>(record: &'a Record, key: &str) -> Option<&'a str> {
    record.get(key).and_then(Value::as_str)
}

fn units(text: &str) -> usize {
    text.encode_utf16().count()
}

/// Whether the thread is a side chat.
pub fn is_side_chat(thread: &Record) -> bool {
    thread
        .get("lineage")
        .is_some_and(|lineage| lineage["sideChat"] == true)
}

/// `isSideChatContextHandoff`: a side chat's context, which rides ahead of its first prompt.
pub fn is_context_handoff(handoff: &Record) -> bool {
    text(handoff, "strategy") == Some("manual_context")
        && handoff.get("transferId").is_some_and(|id| !id.is_null())
}

/// `compactText`: whitespace runs as one space, at most `max` UTF-16 code units with an ellipsis,
/// never splitting a surrogate pair.
fn compact_text(text: &str, max: usize) -> String {
    let compacted = text
        .split(is_js_whitespace)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let compacted = js_trim(&compacted);
    let encoded: Vec<u16> = compacted.encode_utf16().collect();
    if encoded.len() <= max {
        return compacted.to_owned();
    }
    let mut end = max - 3;
    if (0xd800..=0xdbff).contains(&encoded[end - 1]) {
        end -= 1;
    }
    format!("{}...", String::from_utf16_lossy(&encoded[..end]))
}

/// `summarizeDeltaItem`: one line for an item the digest shows, `None` for the rest.
fn summarize(item: &Record) -> Option<String> {
    let compact = |text: &str| compact_text(text, 240);
    let field = |key: &str| text(item, key).unwrap_or_default();
    Some(match text(item, "type")? {
        "user_message" => format!("- User: {}", compact(field("text"))),
        "assistant_message" => format!("- Assistant: {}", compact(field("text"))),
        "command_execution" => format!("- Command: {}", compact(field("input"))),
        "file_change" => {
            let paths: Vec<&str> = item
                .get("changes")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .map(|change| change["path"].as_str().unwrap_or_default())
                .collect();
            let changed = if paths.is_empty() {
                field("fileName").to_owned()
            } else {
                paths.join(", ")
            };
            format!("- File change: {}", compact(&changed))
        }
        "checkpoint" => format!(
            "- Checkpoint: {} files",
            item.get("files")
                .and_then(Value::as_array)
                .map_or(0, Vec::len)
        ),
        "handoff" => {
            let summary = text(item, "summary").or_else(|| text(item, "strategy"));
            format!("- Handoff: {}", compact(summary.unwrap_or_default()))
        }
        _ => return None,
    })
}

/// `makeSideChatContext`: the framing note, the main thread's activity oldest first, as much of
/// the latest as fits the cap, and where to read the rest.
pub fn context(parent_thread_id: &str, digest: &[Record]) -> String {
    let framing = "You are in a side chat beside the main thread. The main thread may still be running in the same worktree. Answer the user's questions; do not continue or redo the main thread's task.";
    let header = "Main thread activity since this side chat's starting point:";
    let truncated = "- Earlier items truncated.";
    let footer = format!(
        "Use tern_thread_read on thread {parent_thread_id} to see the main thread's live state."
    );
    // The cap covers the whole block, so the fixed lines are reserved before any digest line.
    let fixed = [framing, "", header, truncated, "", &footer].join("\n");
    let mut remaining = CONTEXT_MAX_CHARS.saturating_sub(units(&fixed));
    let mut kept = Vec::new();
    let mut omitted = false;
    for item in digest.iter().rev() {
        let Some(line) = summarize(item) else {
            continue;
        };
        let length = units(&line) + 1;
        if length > remaining {
            omitted = true;
            break;
        }
        remaining -= length;
        kept.push(line);
    }
    kept.reverse();
    let mut lines = vec![framing.to_owned()];
    if !kept.is_empty() {
        lines.extend(["".to_owned(), header.to_owned()]);
        if omitted {
            lines.push(truncated.to_owned());
        }
        lines.extend(kept);
    }
    lines.extend(["".to_owned(), footer]);
    lines.join("\n")
}

/// What the side chat's first message hands its provider thread.
pub struct Prepare<'a> {
    pub thread_id: &'a str,
    /// The pending fork transfer the message resolves.
    pub transfer: &'a Record,
    pub target_run_id: &'a str,
    pub to_provider_thread_id: &'a str,
    pub to_provider_instance_id: &'a str,
    pub created_at: &'a str,
}

/// The side chat's context handoff (`prepareSideChatContext`): what the parent did after the
/// fork point, or its whole history when the side chat opened before the parent had a stable
/// run. The framing note goes in even when the parent did nothing since.
pub fn prepare(transaction: &Transaction<'_>, input: Prepare<'_>) -> rusqlite::Result<Value> {
    let parent_id = text(input.transfer, "sourceThreadId").unwrap_or_default();
    let source_run_id = input.transfer["sourcePoint"]["runId"].as_str();
    let runs = records(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_runs WHERE thread_id = ?1 \
         ORDER BY ordinal ASC",
        [parent_id],
    )?;
    let attempts = records(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_run_attempts WHERE thread_id = ?1 \
         ORDER BY run_id ASC, attempt_ordinal ASC",
        [parent_id],
    )?;
    let source_ordinal = source_run_id.and_then(|id| {
        runs.iter()
            .find(|run| text(run, "id") == Some(id))
            .and_then(|run| run["ordinal"].as_i64())
    });
    let without_source = source_ordinal.is_none();
    let imported = without_source
        && crate::threads::thread::read(transaction, parent_id)?
            .and_then(Result::ok)
            .is_some_and(|parent| parent.text("historyOrigin") == Some("v1_import"));
    // Queued messages have not reached the main thread yet.
    let after: Vec<&str> = runs
        .iter()
        .filter(|run| source_ordinal.is_none_or(|from| run["ordinal"].as_i64() > Some(from)))
        .filter(|run| text(run, "status") != Some("queued"))
        .filter_map(|run| text(run, "id"))
        .collect();
    // Without a source run the digest covers the parent's whole history: inherited fork rows
    // first, so the cap truncates them first, then imported and run items.
    let mut items = if without_source {
        inherited_items(transaction, parent_id)?
    } else {
        Vec::new()
    };
    if !after.is_empty() || imported {
        let own = run_items(transaction, parent_id, &after, imported)?;
        items.extend(visible_items(&runs, &attempts, own));
    }
    let (from, to) = covered_ordinals(&runs, &items);
    let from_instance =
        text(input.transfer, "sourceProviderInstanceId").unwrap_or(input.to_provider_instance_id);
    Ok(json!({
        "id": ids::allocate_context_handoff(
            input.thread_id,
            from_instance,
            input.to_provider_instance_id,
        ),
        "transferId": input.transfer["id"],
        "threadId": input.thread_id,
        "targetRunId": input.target_run_id,
        "fromProviderThreadIds": [],
        "toProviderThreadId": input.to_provider_thread_id,
        "coveredRunOrdinals": { "from": from, "to": to },
        "strategy": "manual_context",
        "status": "ready",
        "summaryMessageId": null,
        "summaryText": context(parent_id, &items),
        "createdByProviderInstanceId": null,
        "createdAt": input.created_at,
        "updatedAt": input.created_at,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(value: Value) -> Record {
        value.as_object().cloned().unwrap()
    }

    #[test]
    fn compacts_whitespace_and_cuts_long_text() {
        assert_eq!(compact_text("  a \n\t b  ", 240), "a b");
        let long = "x".repeat(300);
        let cut = compact_text(&long, 240);
        assert_eq!(cut.len(), 240);
        assert!(cut.ends_with("..."));
        // A surrogate pair at the cut is left out whole.
        let emoji = format!("{}😀tail", "y".repeat(236));
        assert_eq!(compact_text(&emoji, 240), format!("{}...", "y".repeat(236)));
    }

    #[test]
    fn the_context_frames_the_parent_activity_oldest_first() {
        let digest = [
            item(json!({ "type": "user_message", "text": "Fix the build" })),
            item(json!({ "type": "reasoning", "text": "hidden" })),
            item(
                json!({ "type": "file_change", "changes": [{ "path": "a.rs" }, { "path": "b.rs" }] }),
            ),
            item(json!({ "type": "checkpoint", "files": [1, 2, 3] })),
            item(json!({ "type": "assistant_message", "text": "Done" })),
        ];
        assert_eq!(
            context("thread-1", &digest),
            "You are in a side chat beside the main thread. The main thread may still be running in the same worktree. Answer the user's questions; do not continue or redo the main thread's task.\n\nMain thread activity since this side chat's starting point:\n- User: Fix the build\n- File change: a.rs, b.rs\n- Checkpoint: 3 files\n- Assistant: Done\n\nUse tern_thread_read on thread thread-1 to see the main thread's live state."
        );
    }

    #[test]
    fn a_parent_without_activity_still_gets_the_framing_note() {
        let note = context("thread-1", &[]);
        assert!(!note.contains("Main thread activity"));
        assert!(note.ends_with(
            "Use tern_thread_read on thread thread-1 to see the main thread's live state."
        ));
    }

    #[test]
    fn the_oldest_lines_give_way_to_the_cap() {
        let digest: Vec<Record> = (0..100)
            .map(|index| item(json!({ "type": "user_message", "text": format!("{index} {}", "z".repeat(200)) })))
            .collect();
        let note = context("thread-1", &digest);
        assert!(units(&note) <= CONTEXT_MAX_CHARS);
        assert!(note.contains("- Earlier items truncated.\n"));
        assert!(note.contains("- User: 99 "));
        assert!(!note.contains("- User: 0 "));
    }

    #[test]
    fn only_a_manual_context_with_a_transfer_is_a_side_chat_context() {
        assert!(is_context_handoff(&item(
            json!({ "strategy": "manual_context", "transferId": "t" })
        )));
        assert!(!is_context_handoff(&item(
            json!({ "strategy": "manual_context", "transferId": null })
        )));
        assert!(!is_context_handoff(&item(
            json!({ "strategy": "full_thread_summary", "transferId": "t" })
        )));
    }
}
