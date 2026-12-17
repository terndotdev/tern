//! Translate app-server tool items and command output to provider events.

use serde_json::{Value, json};
use tern_server_provider::mcp_tool_presentation::mcp_tool_presentation;
use tern_server_provider::tool_activity::{
    COMPUTER_USE_TOOL_SOURCE, dynamic_tool_surface, dynamic_tool_title,
};
use tern_server_provider::tool_output::mcp_tool_result_output;
use tern_server_provider::{ProviderEvent, ids};

use super::{DRIVER, Turn, map};

impl Turn {
    pub(super) fn handle_tool(
        &mut self,
        method: &str,
        params: &Value,
        now: &str,
    ) -> Option<Vec<ProviderEvent>> {
        match method {
            "item/commandExecution/outputDelta" => {
                let id = params["itemId"].as_str()?;
                let chunk = params["delta"].as_str()?;
                if self.terminal && !self.items.get(id).is_some_and(|item| !item.complete) {
                    return Some(Vec::new());
                }
                return Some(vec![ProviderEvent::CommandOutputDelta {
                    driver: DRIVER.to_owned(),
                    thread_id: self.context.thread_id.clone(),
                    item_id: ids::provider_item(DRIVER, id),
                    chunk: chunk.to_owned(),
                }]);
            }
            "item/started" | "item/completed" => {}
            _ => return None,
        }
        let row = &params["item"];
        let ty = row["type"].as_str()?;
        let id = row["id"].as_str()?;
        let previously_started = self.items.contains_key(id);
        if self.terminal && (!previously_started || method == "item/started") {
            return Some(Vec::new());
        }
        let done = method == "item/completed";
        let (kind, fields) = match ty {
            "commandExecution" => ("command_execution", command(row)),
            "fileChange" if done => ("file_change", file_change(row)?),
            "mcpToolCall" | "dynamicToolCall" => ("dynamic_tool", dynamic_tool(row)),
            "webSearch" => ("web_search", web_search(row)),
            "imageGeneration" => ("dynamic_tool", image_generation(row, done)),
            _ => return None,
        };
        let status = match row["status"].as_str() {
            _ if ty == "imageGeneration" && !done => "running",
            _ if ty == "imageGeneration" && !row["failure"].is_null() => "failed",
            Some("declined" | "cancelled") => "cancelled",
            Some("failed") => "failed",
            Some("completed") => "completed",
            Some("inProgress") => "running",
            _ if done => "completed",
            _ => "running",
        };
        let item = self.item(id, now);
        if item.complete {
            return Some(Vec::new());
        }
        item.complete = status != "running";
        let item = item.clone();
        let mut node = self.node(id, id, "tool_call", &item, now);
        node["status"] = json!(status);
        let mut fields = map(fields);
        let mut projected = serde_json::Map::new();
        for key in ["toolSurface", "toolIcon", "toolSource"] {
            if let Some(field) = fields.shift_remove(key) {
                projected.insert(key.to_owned(), field);
            }
        }
        projected.extend(map(self.turn_item(id, id, kind, &item, now)));
        projected.extend(fields);
        projected.insert("status".to_owned(), json!(status));
        if row["status"] == "declined" && matches!(ty, "commandExecution" | "fileChange") {
            projected.insert("toolNonExecutionKind".to_owned(), json!("declined"));
        }
        Some(vec![
            ProviderEvent::NodeUpdated {
                driver: DRIVER.to_owned(),
                node: map(node),
            },
            ProviderEvent::TurnItemUpdated {
                driver: DRIVER.to_owned(),
                turn_item: projected,
                session_scoped: self.terminal.then_some(true),
            },
        ])
    }
}

fn command(row: &Value) -> Value {
    let mut projected = json!({"input": row["command"].as_str().unwrap_or("")});
    copy_present(&mut projected, "output", &row["aggregatedOutput"]);
    copy_present(&mut projected, "exitCode", &row["exitCode"]);
    projected
}

fn dynamic_tool(row: &Value) -> Value {
    let mcp = row["type"] == "mcpToolCall";
    let namespace = if mcp {
        &row["server"]
    } else {
        &row["namespace"]
    };
    let name = [namespace, &row["tool"]]
        .into_iter()
        .filter_map(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .collect::<Vec<_>>()
        .join(".");
    let presentation = if mcp {
        mcp_tool_presentation(&json!({"serverName": row["server"], "toolName": row["tool"]}))
    } else {
        json!({})
    };
    let tool_name = (!name.is_empty()).then_some(name.as_str());
    let title = dynamic_tool_title(
        tool_name,
        row.get("arguments"),
        presentation["title"].as_str(),
    );
    let mut projected = serde_json::Map::from_iter([
        ("toolName".into(), json!(tool_name)),
        ("input".into(), row["arguments"].clone()),
    ]);
    projected.extend(map(presentation));
    let mut projected = Value::Object(projected);
    if let Some(title) = title {
        projected["title"] = json!(title);
    }

    if let Some(surface) = dynamic_tool_surface(tool_name, row.get("arguments")) {
        projected["toolSurface"] = json!(surface);
        let source = COMPUTER_USE_TOOL_SOURCE;
        projected["toolSource"] =
            json!({"key": source.key, "name": source.name, "kind": source.kind});
    }
    if mcp {
        let result = &row["result"];
        let output = mcp_tool_result_output(result.get("content"), result.get("structuredContent"));
        if let Some(error) = row["error"]["message"].as_str() {
            projected["output"] = json!({"error": error});
            if let Some(output) = output {
                projected["output"]["result"] = output;
            }
        } else if let Some(output) = output {
            projected["output"] = output;
        }
    } else if let Some(items) = row["contentItems"].as_array() {
        projected["output"] = json!(items.iter().map(dynamic_content).collect::<Vec<_>>());
    } else if row["success"] == false {
        projected["output"] = json!({"success": false});
    }
    projected
}

fn dynamic_content(content: &Value) -> Value {
    if content["type"] == "inputText" {
        return json!({"text": content["text"], "type": "inputText"});
    }
    if content["type"] == "inputImage"
        && let Some((mime, data)) = content["imageUrl"]
            .as_str()
            .and_then(|url| url.strip_prefix("data:image/"))
            .and_then(|url| url.split_once(";base64,"))
        && !mime.is_empty()
        && !data.is_empty()
        && mime
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b".+-".contains(&byte))
        && data
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"+/=".contains(&byte))
    {
        return json!({"type": "image", "mimeType": format!("image/{}", mime.to_ascii_lowercase()), "data": data});
    }
    content.clone()
}

fn image_generation(row: &Value, done: bool) -> Value {
    let mut input = json!({});
    copy_present(&mut input, "prompt", &row["revisedPrompt"]);
    copy_present(
        &mut input,
        "transparent_background",
        &row["transparentBackground"],
    );
    let mut item =
        json!({"title": "Generate image", "toolName": "image_gen.imagegen", "input": input});
    if done {
        let mut outcome = json!({"status": row["status"]});
        copy_present(&mut outcome, "savedPath", &row["savedPath"]);
        copy_present(&mut outcome, "failure", &row["failure"]);
        item["output"] = outcome;
    }
    item
}

fn web_search(row: &Value) -> Value {
    let action = &row["action"];
    let mut values = Vec::new();
    if action["type"] == "search" {
        values.extend(action["queries"].as_array().into_iter().flatten());
        values.push(&action["query"]);
    }
    if action["type"] == "findInPage" {
        values.push(&action["pattern"]);
    }
    if matches!(action["type"].as_str(), Some("findInPage" | "openPage")) {
        values.push(&action["url"]);
    }
    values.push(&row["query"]);
    let mut patterns = Vec::new();
    for pattern in values.into_iter().filter_map(Value::as_str).map(str::trim) {
        if !pattern.is_empty() && !patterns.contains(&pattern) {
            patterns.push(pattern);
        }
    }
    if patterns.is_empty() {
        json!({})
    } else {
        json!({"patterns": patterns})
    }
}

fn file_change(row: &Value) -> Option<Value> {
    let changes = row["changes"].as_array()?;
    let first = changes.first()?;
    let file_name = first["path"].as_str()?;
    let mut files = Vec::new();
    let mut patch = String::new();
    for change in changes {
        let path = change["path"].as_str()?;
        let operation = change["kind"]["type"].as_str()?;
        let moved = (operation == "update")
            .then(|| change["kind"]["move_path"].as_str())
            .flatten();
        let mut file = json!({"operation": operation, "path": moved.unwrap_or(path)});
        if moved.is_some() {
            file["oldPath"] = json!(path);
        }
        files.push(file);
        if changes.len() > 1 {
            patch.push_str(&file_patch(
                path,
                moved.unwrap_or(path),
                operation,
                change["diff"].as_str()?,
            ));
            if !patch.ends_with('\n') {
                patch.push('\n');
            }
        }
    }
    let diff = if changes.len() > 1 {
        &patch
    } else {
        first["diff"].as_str()?
    };
    Some(json!({"fileName": file_name, "diffStr": diff, "changes": files}))
}

fn file_patch(old: &str, new: &str, operation: &str, diff: &str) -> String {
    let old = json!(format!("a/{old}"));
    let new = json!(format!("b/{new}"));
    let header = format!("diff --git {old} {new}\n");
    if operation == "update" {
        if diff.starts_with("diff --git ") {
            return diff.to_owned();
        }
        if diff.starts_with("--- ") {
            return format!("{header}{diff}");
        }
        return format!("{header}--- {old}\n+++ {new}\n{diff}");
    }
    let added = operation == "add";
    let (before, after, prefix) = if added {
        ("/dev/null".to_owned(), new.to_string(), '+')
    } else {
        (old.to_string(), "/dev/null".to_owned(), '-')
    };
    let lines = diff
        .strip_suffix('\n')
        .unwrap_or(diff)
        .split('\n')
        .collect::<Vec<_>>();
    let range = format!("1,{}", lines.len());
    let (removed, inserted) = if added {
        ("0,0", range.as_str())
    } else {
        (range.as_str(), "0,0")
    };
    let mut patch = format!("{header}--- {before}\n+++ {after}\n@@ -{removed} +{inserted} @@\n");
    for line in lines {
        patch.push(prefix);
        patch.push_str(line);
        patch.push('\n');
    }
    if !diff.ends_with('\n') {
        patch.push_str("\\ No newline at end of file\n");
    }
    patch
}

fn copy_present(fields: &mut Value, name: &str, value: &Value) {
    if !value.is_null() {
        fields[name] = value.clone();
    }
}
