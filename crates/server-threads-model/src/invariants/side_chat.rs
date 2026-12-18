//! Invariants for `turns::side_chat`: a side chat's context reads its parent only as far as it
//! needs, carries the parent's activity after the fork point (its whole history without one) and
//! never a queued run, stays within its cap keeping the latest lines, and names the transfer it
//! resolves and the runs it covers.

use std::convert::Infallible;

use serde_json::{Map, Value, json};

use super::{CASES, Draw};
use crate::turns::fork::covered_ordinals;
use crate::turns::side_chat::{
    CONTEXT_MAX_CHARS, Prepare, Reads, compact_text, context, from_instance, is_context_handoff,
    prepare, summarize,
};

type Record = Map<String, Value>;

const PARENT: &str = "main";
const STATUSES: &[&str] = &["completed", "failed", "interrupted", "queued", "running"];
const TYPES: &[&str] = &[
    "user_message",
    "assistant_message",
    "command_execution",
    "file_change",
    "checkpoint",
    "handoff",
    "reasoning",
];
const PIECES: &[&str] = &[
    "word", " ", "  ", "\n", "\t", "\u{3000}", "\u{a0}", "한글", "😀", "x", "...",
];

fn record(value: Value) -> Record {
    value.as_object().cloned().unwrap_or_default()
}

fn text(draw: &mut Draw, most: usize) -> String {
    (0..draw.below(most)).map(|_| *draw.pick(PIECES)).collect()
}

/// What preparing asked, in order.
#[derive(Debug, Clone, PartialEq)]
enum Asked {
    Runs,
    Attempts,
    Imported,
    Inherited,
    RunItems(Vec<String>, bool),
    Visible,
}

struct Store {
    runs: Vec<Record>,
    imported: bool,
    inherited: Vec<Record>,
    asked: Vec<Asked>,
}

impl Reads for Store {
    type Error = Infallible;

    fn runs(&mut self, thread_id: &str) -> Result<Vec<Record>, Infallible> {
        assert_eq!(thread_id, PARENT);
        self.asked.push(Asked::Runs);
        Ok(self.runs.clone())
    }

    fn attempts(&mut self, thread_id: &str) -> Result<Vec<Record>, Infallible> {
        assert_eq!(thread_id, PARENT);
        self.asked.push(Asked::Attempts);
        Ok(Vec::new())
    }

    fn imported(&mut self, thread_id: &str) -> Result<bool, Infallible> {
        assert_eq!(thread_id, PARENT);
        self.asked.push(Asked::Imported);
        Ok(self.imported)
    }

    fn inherited_items(&mut self, thread_id: &str) -> Result<Vec<Record>, Infallible> {
        assert_eq!(thread_id, PARENT);
        self.asked.push(Asked::Inherited);
        Ok(self.inherited.clone())
    }

    fn run_items(
        &mut self,
        thread_id: &str,
        run_ids: &[&str],
        imported: bool,
    ) -> Result<Vec<Record>, Infallible> {
        assert_eq!(thread_id, PARENT);
        self.asked.push(Asked::RunItems(
            run_ids.iter().map(|id| (*id).to_owned()).collect(),
            imported,
        ));
        let mut items: Vec<Record> = run_ids
            .iter()
            .map(|run| {
                record(json!({ "type": "user_message", "text": format!("in {run}"), "runId": run }))
            })
            .collect();
        if imported {
            items.push(record(
                json!({ "type": "assistant_message", "text": "imported" }),
            ));
        }
        Ok(items)
    }

    fn visible(&mut self, _: &[Record], _: &[Record], items: Vec<Record>) -> Vec<Record> {
        self.asked.push(Asked::Visible);
        items
    }
}

fn runs(draw: &mut Draw) -> Vec<Record> {
    (0..draw.below(6))
        .map(|index| {
            record(json!({
                "id": format!("r{index}"),
                "ordinal": index as i64 + 1,
                "status": *draw.pick(STATUSES),
            }))
        })
        .collect()
}

fn transfer(draw: &mut Draw) -> Record {
    let mut transfer = record(json!({
        "id": "transfer-1",
        "sourceThreadId": PARENT,
        "sourcePoint": { "type": "run", "runId": format!("r{}", draw.below(8)) },
    }));
    match draw.below(4) {
        0 => {
            transfer.insert("sourcePoint".into(), json!({ "type": "latest_stable" }));
        }
        1 => {
            transfer.insert("sourcePoint".into(), Value::Null);
        }
        _ => {}
    }
    if draw.below(2) == 0 {
        transfer.insert("sourceProviderInstanceId".into(), json!("claude"));
    }
    transfer
}

fn item(draw: &mut Draw) -> Record {
    let kind = *draw.pick(TYPES);
    let mut item = record(json!({ "type": kind }));
    match kind {
        "command_execution" => {
            item.insert("input".into(), json!(text(draw, 80)));
        }
        "file_change" => {
            let paths: Vec<Value> = (0..draw.below(3))
                .map(|_| json!({ "path": text(draw, 6) }))
                .collect();
            item.insert("changes".into(), json!(paths));
            item.insert("fileName".into(), json!(text(draw, 4)));
        }
        "checkpoint" => {
            item.insert("files".into(), json!(vec![1; draw.below(4)]));
        }
        "handoff" => {
            item.insert("summary".into(), json!(text(draw, 40)));
        }
        _ => {
            item.insert("text".into(), json!(text(draw, 120)));
        }
    }
    item
}

#[test]
fn invariant_a_side_chat_context_reads_its_parent_only_as_far_as_it_needs() {
    let mut draw = Draw::new(0x51DE_0001);
    for _ in 0..CASES {
        let transfer = transfer(&mut draw);
        let mut store = Store {
            runs: runs(&mut draw),
            imported: draw.below(3) == 0,
            inherited: (0..draw.below(3))
                .map(|index| {
                    record(json!({ "type": "user_message", "text": format!("inherited {index}") }))
                })
                .collect(),
            asked: Vec::new(),
        };
        let mut allocated = Vec::new();
        let handoff = match prepare(
            &mut store,
            Prepare {
                thread_id: "side",
                transfer: &transfer,
                target_run_id: "run-9",
                to_provider_thread_id: "pt9",
                to_provider_instance_id: "codex",
                created_at: "2026-12-02T08:00:00.000Z",
            },
            |from| {
                allocated.push(from.to_owned());
                "handoff-1".to_owned()
            },
        ) {
            Ok(handoff) => handoff,
            Err(never) => match never {},
        };
        let source = transfer["sourcePoint"]["runId"].as_str();
        let source_ordinal = store
            .runs
            .iter()
            .find(|run| source.is_some_and(|id| run["id"] == id))
            .and_then(|run| run["ordinal"].as_i64());
        // The runs after the fork point, or every run without one, that left the queue.
        let after: Vec<String> = store
            .runs
            .iter()
            .filter(|run| source_ordinal.is_none_or(|from| run["ordinal"].as_i64() > Some(from)))
            .filter(|run| run["status"] != "queued")
            .map(|run| run["id"].as_str().unwrap().to_owned())
            .collect();
        let imported = source_ordinal.is_none() && store.imported;
        let mut expected = vec![Asked::Runs, Asked::Attempts];
        if source_ordinal.is_none() {
            expected.extend([Asked::Imported, Asked::Inherited]);
        }
        if !after.is_empty() || imported {
            expected.extend([Asked::RunItems(after.clone(), imported), Asked::Visible]);
        }
        assert_eq!(store.asked, expected, "{transfer:?}");

        // The handoff resolves the transfer, names the instance its context comes from and
        // covers the runs it carries.
        let instance = from_instance(&transfer, "codex");
        assert_eq!(allocated, [instance]);
        assert_eq!(
            instance,
            transfer
                .get("sourceProviderInstanceId")
                .and_then(Value::as_str)
                .unwrap_or("codex")
        );
        let handoff = handoff.as_object().unwrap();
        assert_eq!(handoff["id"], "handoff-1");
        assert_eq!(handoff["transferId"], "transfer-1");
        assert_eq!(handoff["threadId"], "side");
        assert_eq!(handoff["targetRunId"], "run-9");
        assert_eq!(handoff["toProviderThreadId"], "pt9");
        assert_eq!(handoff["fromProviderThreadIds"], json!([]));
        assert_eq!(handoff["status"], "ready");
        assert!(is_context_handoff(handoff));
        let mut items = if source_ordinal.is_none() {
            store.inherited.clone()
        } else {
            Vec::new()
        };
        if !after.is_empty() || imported {
            let ids: Vec<&str> = after.iter().map(String::as_str).collect();
            items.extend(store.run_items(PARENT, &ids, imported).unwrap());
        }
        let (from, to) = covered_ordinals(&store.runs, &items);
        assert_eq!(
            handoff["coveredRunOrdinals"],
            json!({ "from": from, "to": to })
        );
        assert_eq!(handoff["summaryText"], context(PARENT, &items));
        // A queued run never reaches the side chat.
        let summary = handoff["summaryText"].as_str().unwrap();
        for run in store.runs.iter().filter(|run| run["status"] == "queued") {
            assert!(!summary.contains(&format!("in {}\n", run["id"].as_str().unwrap())));
        }
    }
}

#[test]
fn invariant_a_side_chat_context_fits_its_cap_and_keeps_the_latest_lines() {
    let mut draw = Draw::new(0x51DE_0002);
    let mut truncated = 0;
    for _ in 0..CASES {
        let digest: Vec<Record> = (0..draw.below(400)).map(|_| item(&mut draw)).collect();
        let note = context(PARENT, &digest);
        assert!(note.encode_utf16().count() <= CONTEXT_MAX_CHARS);
        let lines: Vec<String> = digest.iter().filter_map(summarize).collect();
        let shown: Vec<&str> = note
            .lines()
            .filter(|line| line.starts_with("- ") && *line != "- Earlier items truncated.")
            .collect();
        // The lines kept are the latest, in order, and the truncation note says when some
        // were left out.
        assert!(shown.len() <= lines.len());
        let latest: Vec<&str> = lines[lines.len() - shown.len()..]
            .iter()
            .map(String::as_str)
            .collect();
        assert_eq!(shown, latest);
        assert_eq!(
            note.contains("\n- Earlier items truncated.\n"),
            shown.len() < lines.len()
        );
        truncated += usize::from(shown.len() < lines.len());
        assert!(note.starts_with("You are in a side chat beside the main thread."));
        assert!(note.ends_with(&format!(
            "Use tern_thread_read on thread {PARENT} to see the main thread's live state."
        )));
    }
    assert!(truncated > CASES / 20, "{truncated}");
}

#[test]
fn invariant_compacted_text_fits_its_limit_on_one_line_without_splitting_a_character() {
    let mut draw = Draw::new(0x51DE_0003);
    for _ in 0..CASES {
        let original = text(&mut draw, 200);
        let max = 4 + draw.below(240);
        let compacted = compact_text(&original, max);
        assert!(compacted.encode_utf16().count() <= max, "{original:?}");
        assert!(!compacted.contains('\u{fffd}'), "{original:?}");
        assert!(
            !compacted.contains(['\n', '\t', '\u{3000}', '\u{a0}']),
            "{original:?}"
        );
        assert!(!compacted.contains("  "), "{original:?}");
        let whole: Vec<&str> = original
            .split(tern_server_wire::schema::is_js_whitespace)
            .filter(|part| !part.is_empty())
            .collect();
        let whole = whole.join(" ");
        if whole.encode_utf16().count() <= max {
            assert_eq!(compacted, whole);
        } else {
            let kept = compacted.strip_suffix("...").unwrap();
            assert!(whole.starts_with(kept), "{original:?}");
        }
    }
}
