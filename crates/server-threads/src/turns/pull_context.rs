//! The visible thread history and model attribution used by the Git action's PR writer.

use std::collections::HashSet;

use serde_json::{Value, json};
use tern_server_projection::reads::{full_projection, thread_runs};
use tern_server_store::db::Database;

use super::handoff_budget::{historical_message, render_history, select_history};

pub fn pull_context(db: &Database, thread: &str, settings: &Value) -> Value {
    let Ok(projection) = full_projection(db, thread) else {
        return Value::Null;
    };
    let array = |key: &str| projection[key].as_array().map_or(&[][..], Vec::as_slice);
    let items: Vec<_> = array("visibleTurnItems")
        .iter()
        .map(|row| &row["item"])
        .collect();
    let run_ids: HashSet<_> = items
        .iter()
        .filter_map(|item| item["runId"].as_str())
        .collect();
    let messages: Vec<_> = items
        .iter()
        .filter_map(|item| {
            let mut fields = item.as_object()?.clone();
            if fields["type"] == "command_execution"
                && let Some(output) = fields["output"].as_str()
            {
                let mut reverse = output.char_indices().rev();
                if let Some((start, _)) = reverse.nth(1999)
                    && start > 0
                {
                    fields.insert(
                        "output".to_owned(),
                        json!(format!("[truncated]\n{}", &output[start..])),
                    );
                }
            }
            historical_message(&fields)
        })
        .collect();
    let selected = select_history(
        &messages,
        "Digest of the thread that made this change, oldest first.",
        0,
        &[],
        16_000,
    );
    let mut runs = array("runs").to_vec();
    let mut ancestors = HashSet::from([thread]);
    for ancestor in items
        .iter()
        .filter_map(|item| item["threadId"].as_str())
        .filter(|id| ancestors.insert(id))
    {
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
        credit(&mut producers, &projection["thread"]["modelSelection"]);
    }
    json!({
        "producedBy": producers,
        "threadContext": (!selected.messages.is_empty()).then(|| render_history(&selected.messages, &selected.context)),
    })
}
