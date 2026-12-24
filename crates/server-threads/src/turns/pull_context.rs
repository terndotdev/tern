//! The visible thread history and model attribution used by the Git action's PR writer.

use std::collections::HashSet;

use serde_json::{Map, Value, json};
use tern_server_projection::reads::{thread_runs, walk_timeline};
use tern_server_store::db::Database;

use super::handoff::{
    HistoricalMessage, historical_message, is_historical, render_history, select_history,
};

pub fn pull_context(db: &Database, thread: &str, settings: &Value) -> Value {
    // Only the messages the digest picks from are kept: a long thread's items, tool outputs
    // among them, take hundreds of megabytes together (#1391).
    let mut messages = Vec::new();
    let mut run_ids = HashSet::new();
    let mut ancestors = vec![thread.to_owned()];
    let Ok((record, runs)) = walk_timeline(db, thread, is_historical, |row, item| {
        if let Some(run) = &row.item.run_id
            && !run_ids.contains(run)
        {
            run_ids.insert(run.clone());
        }
        if !ancestors.iter().any(|known| **known == *row.thread_id) {
            ancestors.push(row.thread_id.to_string());
        }
        messages.extend(item.and_then(digested));
    }) else {
        return Value::Null;
    };
    let selected = select_history(
        &messages,
        "Digest of the thread that made this change, oldest first.",
        0,
        &[],
        16_000,
    );
    let mut runs: Vec<Value> = runs.into_iter().map(Value::Object).collect();
    for ancestor in &ancestors[1..] {
        if let Ok(Value::Array(ancestor_runs)) = thread_runs(db, ancestor) {
            runs.extend(ancestor_runs);
        }
    }
    let mut producers = Vec::new();
    let credit = |producers: &mut Vec<Value>, selection: &Value| {
        let Some(model) = selection["model"].as_str() else {
            return;
        };
        let instance = selection["instanceId"].as_str().unwrap_or_default();
        let driver = settings["providerInstances"][instance]["driver"]
            .as_str()
            .unwrap_or(instance);
        let harness = match driver {
            "antigravity" => Some("Antigravity"),
            "codex" => Some("Codex"),
            "claudeAgent" => Some("Claude"),
            "cursor" => Some("Cursor"),
            "grok" => Some("Grok"),
            "fx" => Some("fx"),
            "kiro" => Some("Kiro"),
            "museCode" => Some("Muse Code"),
            "acpRegistry" => Some("ACP Registry"),
            "pi" => Some("Pi"),
            "openCode" => Some("OpenCode"),
            _ => None,
        };
        let producer = json!({"model": model, "harness": harness});
        if !producers.contains(&producer) {
            producers.push(producer);
        }
    };
    for run in &runs {
        if !run["startedAt"].is_null() && run["id"].as_str().is_some_and(|id| run_ids.contains(id))
        {
            credit(&mut producers, &run["modelSelection"]);
        }
    }
    if producers.is_empty() {
        credit(
            &mut producers,
            record.get("modelSelection").unwrap_or(&Value::Null),
        );
    }
    json!({
        "producedBy": producers,
        "threadContext": (!selected.messages.is_empty()).then(|| render_history(&selected.messages, &selected.context)),
    })
}

/// An item's message in the digest, a command with the end of its output only.
fn digested(item: &Map<String, Value>) -> Option<HistoricalMessage> {
    let output = item
        .get("output")
        .and_then(Value::as_str)
        .filter(|_| item.get("type").and_then(Value::as_str) == Some("command_execution"));
    if let Some(output) = output
        && let Some((start, _)) = output.char_indices().rev().nth(1999)
        && start > 0
    {
        let mut item = item.clone();
        item.insert(
            "output".to_owned(),
            json!(format!("[truncated]\n{}", &output[start..])),
        );
        return historical_message(&item);
    }
    historical_message(item)
}

#[cfg(test)]
mod tests {
    use rusqlite::params;

    use super::*;

    const AT: &str = "2026-12-24T00:00:00.000Z";

    /// Writes thread `id` with one completed run of `model`, `{id}-run`, and its items.
    fn thread(db: &Database, id: &str, model: &str, forked_from: &Value, items: &[Value]) {
        let run_id = format!("{id}-run");
        let thread = json!({ "id": id, "forkedFrom": forked_from, "createdAt": AT });
        let run = json!({
            "id": run_id, "ordinal": 1, "status": "completed", "startedAt": AT,
            "modelSelection": { "instanceId": "codex", "model": model },
        });
        db.write::<_, rusqlite::Error>(|tx| {
            tx.execute(
                "INSERT INTO orchestration_v2_projection_threads (thread_id, project_id, title, \
                 default_provider, runtime_mode, interaction_mode, created_at, updated_at, \
                 payload_json) VALUES (?1, 'p', '', 'codex', 'auto', 'default', ?2, ?2, ?3)",
                params![id, AT, thread.to_string()],
            )?;
            tx.execute(
                "INSERT INTO orchestration_v2_projection_runs (run_id, thread_id, ordinal, \
                 provider, status, requested_at, payload_json) \
                 VALUES (?1, ?2, 1, 'codex', 'completed', ?3, ?4)",
                params![run_id, id, AT, run.to_string()],
            )?;
            for (ordinal, item) in (1_i64..).zip(items) {
                let mut item = item.clone();
                item["id"] = json!(format!("{id}-{ordinal}"));
                item["threadId"] = json!(id);
                item["runId"] = json!(run_id);
                item["status"] = json!("completed");
                tx.execute(
                    "INSERT INTO orchestration_v2_projection_turn_items (turn_item_id, \
                     thread_id, run_id, ordinal, type, status, updated_at, payload_json) \
                     VALUES (?1, ?2, ?3, ?4, ?5, 'completed', ?6, ?7)",
                    params![
                        item["id"].as_str(),
                        id,
                        run_id,
                        ordinal,
                        item["type"].as_str(),
                        AT,
                        item.to_string()
                    ],
                )?;
            }
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn a_forks_context_tells_its_sources_history_and_models() {
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(dir.path()).unwrap();
        let output = format!("cut off{}the end", "é".repeat(1_993));
        thread(
            &db,
            "source",
            "gpt-first",
            &Value::Null,
            &[
                json!({ "type": "user_message", "text": "Fix the leak." }),
                json!({ "type": "reasoning", "text": "Thinking it over." }),
                json!({ "type": "command_execution", "input": "make", "output": output }),
            ],
        );
        let forked = json!({ "type": "run", "threadId": "source", "runId": "source-run" });
        let answer = json!({ "type": "assistant_message", "text": "Fixed." });
        thread(&db, "fork", "gpt-second", &forked, &[answer]);

        let context = pull_context(&db, "fork", &json!({}));
        let producer = |model: &str| json!({ "model": model, "harness": "Codex" });
        assert_eq!(
            context["producedBy"],
            json!([producer("gpt-second"), producer("gpt-first")])
        );
        let digest = context["threadContext"].as_str().unwrap();
        let told = [
            "Fix the leak.",
            &format!(
                "make\nExit code: unknown\n[truncated]\n{}the end",
                "é".repeat(1_993)
            ),
            "Fixed.",
        ];
        let places: Vec<_> = told.iter().map(|text| digest.find(text)).collect();
        assert!(
            places.is_sorted() && places[0].is_some(),
            "{places:?} in {digest}"
        );
        assert!(!digest.contains("Thinking it over."), "{digest}");

        assert_eq!(pull_context(&db, "missing", &json!({})), Value::Null);
    }
}
