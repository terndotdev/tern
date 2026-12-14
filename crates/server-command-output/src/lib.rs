//! `orchestration.subscribeCommandOutput` in own mode, ported from `CommandOutputHub.ts`
//! (`subscribe`, `persistedCommandOutput`) and `packages/shared/src/commandOutput.ts`
//! (`commandItemOutput`).
//!
//! An expanded command row follows its item: a `replace` frame with the output stored so far,
//! folded through upstream's terminal (`terminal`), again whenever the stored output changes,
//! and a last one with `running: false` once the command settles, which ends the stream.
//!
//! Upstream also folds `command_output.delta` events into live tails that never reach the
//! database, and sends them as `append` frames. The bridge's drivers send none (the ACP agents
//! store each command's output in its item), so own mode keeps no live tails; they come with the
//! drivers that send deltas, at the cutover.

#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod tables;
pub mod terminal;

use rusqlite::OptionalExtension;
use serde_json::{Map, Value, json};

use tern_server_store::db::Database;
use tern_server_wire::schema::{is_js_whitespace, js_trim};
use tern_server_wire::time::parse_millis;

/// `MAX_FINAL_SOURCE_CHARS`.
const MAX_FINAL_SOURCE_CHARS: usize = terminal::TAIL_CHARS * 4;
/// `COMMAND_OUTPUT_FRAME_INTERVAL_MS`: the fastest frames follow each other.
pub const FRAME_INTERVAL: std::time::Duration = std::time::Duration::from_millis(100);

/// `persistedCommandOutput`: the stored output folded to its tail, and whether any was cut.
pub fn persisted(output: Option<&str>) -> (String, bool) {
    let Some(output) = output else {
        return (String::new(), false);
    };
    let units: Vec<u16> = output.encode_utf16().collect();
    let mut source = &units[..];
    if units.len() > MAX_FINAL_SOURCE_CHARS {
        // Cut at a newline to avoid splitting escape sequences.
        source = &units[units.len() - MAX_FINAL_SOURCE_CHARS..];
        if let Some(newline) = source.iter().position(|&unit| unit == u16::from(b'\n'))
            && source.len() - (newline + 1) >= terminal::TAIL_CHARS
        {
            source = &source[newline + 1..];
        }
    }
    let folded = terminal::normalize(source, terminal::TAIL_CHARS);
    (
        folded.text(),
        folded.truncated() || source.len() != units.len(),
    )
}

/// `CLAUDE_RAW_BASH_RESULT_CUTOFF`: only nightlies before it stored Claude's raw Bash results.
const CLAUDE_RAW_BASH_RESULT_CUTOFF: &str = "2026-10-08T00:00:00.000Z";

/// `commandItemOutput`: the stored output, except early Claude rows' raw Bash envelopes.
pub fn item_output(item: &Map<String, Value>) -> Option<String> {
    let output = item.get("output")?.as_str()?;
    let started = item
        .get("startedAt")
        .and_then(Value::as_str)
        .or_else(|| item.get("updatedAt").and_then(Value::as_str))
        .and_then(parse_millis);
    let raw_claude = item
        .get("nativeItemRef")
        .and_then(|reference| reference.get("driver"))
        .and_then(Value::as_str)
        == Some("claudeAgent")
        && started.is_some_and(|started| {
            parse_millis(CLAUDE_RAW_BASH_RESULT_CUTOFF).is_some_and(|cutoff| started < cutoff)
        });
    if !raw_claude
        || !output
            .trim_start_matches(is_js_whitespace)
            .starts_with("{\"stdout\"")
    {
        return Some(output.to_owned());
    }
    let parsed = serde_json::from_str::<Value>(output).ok();
    let fields = parsed.as_ref().and_then(|parsed| {
        Some((
            parsed.get("stdout")?.as_str()?,
            parsed.get("stderr")?.as_str()?,
            parsed.get("interrupted")?.as_bool()?,
        ))
    });
    let Some((stdout, stderr, _)) = fields else {
        return Some(output.to_owned());
    };
    let out = if js_trim(stdout).is_empty() {
        ""
    } else {
        stdout
    };
    let err = if js_trim(stderr).is_empty() {
        ""
    } else {
        stderr
    };
    Some(
        if !out.is_empty() && !err.is_empty() && !out.ends_with('\n') {
            format!("{out}\n{err}")
        } else {
            format!("{out}{err}")
        },
    )
}

/// The item as `getTurnItem` reads it: its stored payload, or `None` when there is none.
pub fn read_item(
    db: &Database,
    thread_id: &str,
    item_id: &str,
) -> Result<Option<Map<String, Value>>, String> {
    let stored: Option<String> = db
        .read::<_, rusqlite::Error>(|connection| {
            connection
                .prepare_cached(
                    "SELECT payload_json FROM orchestration_v2_projection_turn_items \
                     WHERE turn_item_id = ?1 AND thread_id = ?2",
                )?
                .query_row([item_id, thread_id], |row| row.get(0))
                .optional()
        })
        .map_err(|error| error.to_string())?;
    Ok(stored.and_then(|stored| serde_json::from_str(&stored).ok()))
}

/// What a subscriber has seen of its command (`observe`).
#[derive(Debug, Default)]
pub struct Follow {
    snapshot_output: Option<String>,
    settled: Option<Map<String, Value>>,
}

impl Follow {
    /// Takes the item's latest state; whether it calls for a frame.
    pub fn observe(&mut self, item: Option<&Map<String, Value>>) -> bool {
        let Some(item) = item.filter(|item| item.get("type") == Some(&json!("command_execution")))
        else {
            return false;
        };
        let active = matches!(
            item.get("status").and_then(Value::as_str),
            Some("pending" | "running" | "waiting")
        );
        if !active {
            self.settled = Some(item.clone());
            return true;
        }
        match item.get("output").and_then(Value::as_str) {
            Some(output) if self.snapshot_output.as_deref() != Some(output) => {
                self.snapshot_output = Some(output.to_owned());
                true
            }
            _ => false,
        }
    }

    /// The frame to send now: the settled output, or the latest stored one while it runs.
    pub fn frame(&self) -> Value {
        let (output, running) = match &self.settled {
            Some(settled) => (item_output(settled), false),
            None => (self.snapshot_output.clone(), true),
        };
        let (text, truncated) = persisted(output.as_deref());
        json!({ "kind": "replace", "text": text, "truncated": truncated, "running": running })
    }

    pub fn settled(&self) -> bool {
        self.settled.is_some()
    }
}

/// `OrchestrationV2CommandOutputError`.
pub fn error(thread_id: &str, message: &str, cause: Option<String>) -> Value {
    let mut error = json!({
        "_tag": "OrchestrationV2CommandOutputError",
        "threadId": thread_id,
        "message": message,
    });
    if let Some(cause) = cause {
        error["cause"] = json!({ "name": "Error", "message": cause });
    }
    error
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_running_command_shows_its_stored_output_then_settles() {
        let mut follow = Follow::default();
        let running =
            json!({ "type": "command_execution", "status": "running", "output": "a\rb\n" });
        assert!(follow.observe(running.as_object()));
        assert!(
            !follow.observe(running.as_object()),
            "the same output again sends nothing"
        );
        assert_eq!(
            follow.frame(),
            json!({ "kind": "replace", "text": "b\n", "truncated": false, "running": true })
        );
        let done = json!({ "type": "command_execution", "status": "completed", "output": "\u{1b}[31mred\u{1b}[0m" });
        assert!(follow.observe(done.as_object()));
        assert!(follow.settled());
        assert_eq!(follow.frame()["text"], "\u{1b}[0;31mred\u{1b}[0m");
        assert!(!follow.observe(json!({ "type": "agent_message" }).as_object()));
    }

    #[test]
    fn early_claude_rows_show_their_raw_bash_results_as_output() {
        let item = json!({
            "nativeItemRef": { "driver": "claudeAgent" },
            "startedAt": "2026-10-04T00:00:00.000Z",
            "output": "{\"stdout\":\"out\",\"stderr\":\"err\",\"interrupted\":false}",
        });
        assert_eq!(
            item_output(item.as_object().unwrap()).as_deref(),
            Some("out\nerr")
        );
        let mut later = item.clone();
        later["startedAt"] = json!("2026-10-09T00:00:00.000Z");
        assert_eq!(
            item_output(later.as_object().unwrap()).as_deref(),
            item["output"].as_str()
        );
    }
}
