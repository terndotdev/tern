//! Invariants for `turns::subagents`: ending a native subagent reads its node and item only once
//! it is one, ends only open work, writes each record at most once with the status and time it
//! ends with, visits each child thread of a tree once however the subagents point at each other,
//! and a single subagent's Stop goes only to a strong Claude task of its run through that run's
//! own session.

use std::collections::{HashMap, HashSet};
use std::convert::Infallible;

use serde_json::{Map, Value, json};

use super::{CASES, Draw};
use crate::threads::plan::Event;
use crate::turns::subagents::{
    Dying, Reads, end_orphaned, end_runless_root_turns, end_trees, owning_session, same_task,
    stoppable,
};

type Record = Map<String, Value>;

const NOW: &str = "2026-12-18T09:00:00.000Z";
const THREADS: &[&str] = &["parent", "c0", "c1", "c2", "c3"];
const STATUSES: &[&str] = &[
    "pending",
    "running",
    "waiting",
    "completed",
    "failed",
    "interrupted",
    "cancelled",
];
const OPEN: &[&str] = &["pending", "running", "waiting"];
const ENDINGS: &[&str] = &["completed", "cancelled", "interrupted", "failed"];
const ITEM_TYPES: &[&str] = &[
    "command_execution",
    "dynamic_tool",
    "reasoning",
    "assistant_message",
    "user_message",
    "subagent",
];

fn record(value: Value) -> Record {
    value.as_object().cloned().unwrap_or_default()
}

fn open(record: &Record) -> bool {
    record["status"]
        .as_str()
        .is_some_and(|status| OPEN.contains(&status))
}

/// What ending asked, in order.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Asked {
    Subagent(String),
    Node(String),
    SubagentItem(String, String),
    RootTurns(String),
    Items(String, String),
    ProviderTurns(String, String),
    Exists(String),
    SubagentItems(String),
    NativeSubagents(String),
}

/// A projection of a few threads, with subagents whose child threads may point anywhere,
/// themselves and each other included.
#[derive(Default)]
struct Store {
    threads: HashSet<String>,
    subagents: Vec<Record>,
    nodes: Vec<Record>,
    items: Vec<Record>,
    turns: Vec<Record>,
    asked: Vec<Asked>,
}

impl Store {
    fn draw(draw: &mut Draw) -> Self {
        let mut store = Store::default();
        for thread in THREADS {
            if draw.below(5) != 0 {
                store.threads.insert((*thread).to_owned());
            }
        }
        for index in 0..draw.below(6) {
            let id = format!("s{index}");
            let thread = *draw.pick(THREADS);
            let run = (draw.below(2) == 0).then_some("run");
            let mut subagent = record(json!({
                "id": id,
                "threadId": thread,
                "runId": run,
                "origin": *draw.pick(&["provider_native", "provider_native", "tern"]),
                "status": *draw.pick(STATUSES),
                "providerInstanceId": *draw.pick(&["claude", "codex"]),
                "driver": "claudeAgent",
                "startedAt": format!("2026-12-18T08:0{}:00.000Z", draw.below(3)),
            }));
            if draw.below(3) != 0 {
                subagent.insert("childThreadId".into(), json!(*draw.pick(THREADS)));
            }
            if draw.below(3) != 0 {
                store.nodes.push(record(json!({
                    "id": id,
                    "threadId": thread,
                    "kind": "subagent",
                    "status": *draw.pick(STATUSES),
                })));
            }
            for item in 0..draw.below(3) {
                store.items.push(record(json!({
                    "id": format!("{id}-item{item}"),
                    "threadId": thread,
                    "runId": run,
                    "nodeId": format!("{thread}-root0"),
                    "type": "subagent",
                    "subagentId": id,
                    "origin": subagent["origin"],
                    "childThreadId": subagent.get("childThreadId").cloned().unwrap_or(Value::Null),
                    "providerInstanceId": subagent["providerInstanceId"],
                    "status": *draw.pick(STATUSES),
                })));
            }
            store.subagents.push(subagent);
        }
        for thread in THREADS {
            for node in 0..draw.below(3) {
                let node_id = format!("{thread}-root{node}");
                store.nodes.push(record(json!({
                    "id": node_id,
                    "threadId": thread,
                    "kind": *draw.pick(&["root_turn", "root_turn", "tool"]),
                    "runId": (draw.below(4) == 0).then_some("run"),
                    "status": *draw.pick(STATUSES),
                })));
                for item in 0..draw.below(4) {
                    store.items.push(record(json!({
                        "id": format!("{node_id}-item{item}"),
                        "threadId": thread,
                        "nodeId": node_id,
                        "runId": (draw.below(4) == 0).then_some("run"),
                        "type": *draw.pick(ITEM_TYPES),
                        "status": *draw.pick(STATUSES),
                        "streaming": true,
                    })));
                }
                for turn in 0..draw.below(3) {
                    store.turns.push(record(json!({
                        "id": format!("{node_id}-turn{turn}"),
                        "threadId": thread,
                        "nodeId": node_id,
                        "runAttemptId": (draw.below(4) == 0).then_some("attempt"),
                        "status": *draw.pick(STATUSES),
                    })));
                }
            }
        }
        store
    }

    /// The stored record an event wrote over.
    fn source(&self, event: &Event) -> &Record {
        let id = &event.payload["id"];
        let rows = match event.kind {
            "subagent.updated" => &self.subagents,
            "node.updated" => &self.nodes,
            "turn-item.updated" => &self.items,
            "provider-turn.updated" => &self.turns,
            other => panic!("an unexpected event: {other}"),
        };
        rows.iter()
            .find(|row| &row["id"] == id)
            .unwrap_or_else(|| panic!("{} wrote a record that is not stored: {id}", event.kind))
    }
}

fn on(record: &Record, key: &str, value: &str) -> bool {
    record.get(key).is_some_and(|field| field == value)
}

impl Reads for Store {
    type Error = Infallible;

    fn subagent(&mut self, subagent_id: &str) -> Result<Option<Record>, Infallible> {
        self.asked.push(Asked::Subagent(subagent_id.to_owned()));
        Ok(self
            .subagents
            .iter()
            .find(|row| on(row, "id", subagent_id))
            .cloned())
    }

    fn node(&mut self, node_id: &str) -> Result<Option<Record>, Infallible> {
        self.asked.push(Asked::Node(node_id.to_owned()));
        Ok(self
            .nodes
            .iter()
            .find(|row| on(row, "id", node_id))
            .cloned())
    }

    fn open_subagent_item(
        &mut self,
        thread_id: &str,
        subagent_id: &str,
    ) -> Result<Option<Record>, Infallible> {
        self.asked.push(Asked::SubagentItem(
            thread_id.to_owned(),
            subagent_id.to_owned(),
        ));
        Ok(self
            .items
            .iter()
            .find(|row| {
                on(row, "threadId", thread_id)
                    && on(row, "type", "subagent")
                    && on(row, "subagentId", subagent_id)
                    && open(row)
            })
            .cloned())
    }

    fn open_runless_root_turns(&mut self, thread_id: &str) -> Result<Vec<Record>, Infallible> {
        self.asked.push(Asked::RootTurns(thread_id.to_owned()));
        Ok(self
            .nodes
            .iter()
            .filter(|row| {
                on(row, "threadId", thread_id)
                    && on(row, "kind", "root_turn")
                    && row["runId"].is_null()
                    && open(row)
            })
            .cloned()
            .collect())
    }

    fn open_runless_items(
        &mut self,
        thread_id: &str,
        node_id: &str,
    ) -> Result<Vec<Record>, Infallible> {
        self.asked
            .push(Asked::Items(thread_id.to_owned(), node_id.to_owned()));
        Ok(self
            .items
            .iter()
            .filter(|row| {
                on(row, "threadId", thread_id)
                    && on(row, "nodeId", node_id)
                    && row["runId"].is_null()
                    && open(row)
            })
            .cloned()
            .collect())
    }

    fn open_runless_provider_turns(
        &mut self,
        thread_id: &str,
        node_id: &str,
    ) -> Result<Vec<Record>, Infallible> {
        self.asked.push(Asked::ProviderTurns(
            thread_id.to_owned(),
            node_id.to_owned(),
        ));
        Ok(self
            .turns
            .iter()
            .filter(|row| {
                on(row, "threadId", thread_id)
                    && on(row, "nodeId", node_id)
                    && row["runAttemptId"].is_null()
                    && open(row)
            })
            .cloned()
            .collect())
    }

    fn thread_exists(&mut self, thread_id: &str) -> Result<bool, Infallible> {
        self.asked.push(Asked::Exists(thread_id.to_owned()));
        Ok(self.threads.contains(thread_id))
    }

    fn open_runless_subagent_items(&mut self, thread_id: &str) -> Result<Vec<Record>, Infallible> {
        self.asked.push(Asked::SubagentItems(thread_id.to_owned()));
        Ok(self
            .items
            .iter()
            .filter(|row| {
                on(row, "threadId", thread_id)
                    && on(row, "type", "subagent")
                    && row["runId"].is_null()
                    && open(row)
            })
            .cloned()
            .collect())
    }

    fn runless_native_subagents(&mut self, thread_id: &str) -> Result<Vec<Record>, Infallible> {
        self.asked
            .push(Asked::NativeSubagents(thread_id.to_owned()));
        let mut rows: Vec<Record> = self
            .subagents
            .iter()
            .filter(|row| {
                on(row, "threadId", thread_id)
                    && on(row, "origin", "provider_native")
                    && row["runId"].is_null()
            })
            .cloned()
            .collect();
        rows.sort_by(|a, b| {
            (a["startedAt"].as_str(), a["id"].as_str())
                .cmp(&(b["startedAt"].as_str(), b["id"].as_str()))
        });
        Ok(rows)
    }
}

fn never<T>(result: Result<T, Infallible>) -> T {
    match result {
        Ok(value) => value,
        Err(never) => match never {},
    }
}

/// Events an earlier step wrote, drawn from the records the store holds.
fn emitted(draw: &mut Draw, store: &Store) -> Vec<Event> {
    let mut events = Vec::new();
    for (kind, rows) in [
        ("subagent.updated", &store.subagents),
        ("node.updated", &store.nodes),
        ("turn-item.updated", &store.items),
        ("provider-turn.updated", &store.turns),
    ] {
        for row in rows {
            if draw.below(6) == 0 {
                events.push(Event {
                    kind,
                    thread_id: row["threadId"].as_str().unwrap_or_default().to_owned(),
                    payload: row.clone(),
                    ..Event::default()
                });
            }
        }
    }
    events
}

fn key(event: &Event) -> (&'static str, String) {
    (
        event.kind,
        event.payload["id"].as_str().unwrap_or_default().to_owned(),
    )
}

/// Each event ends an open record with `status`, at `now`, and changes nothing else of it; no
/// record is written twice, nor one `emitted` already wrote.
fn check_ended(store: &Store, emitted: &[Event], ended: &[Event], status: &str, case: &str) {
    let mut written: HashSet<_> = emitted.iter().map(key).collect();
    let before = written.len();
    for event in ended {
        assert!(
            written.insert(key(event)),
            "{case}: wrote {:?} twice",
            key(event)
        );
        let source = store.source(event);
        assert!(open(source), "{case}: ended {source:?}, which had ended");
        assert_eq!(
            event.thread_id,
            source["threadId"].as_str().unwrap_or_default(),
            "{case}"
        );
        let kind = source.get("type").and_then(Value::as_str);
        let expected = if event.kind == "turn-item.updated"
            && status == "completed"
            && matches!(kind, Some("command_execution" | "dynamic_tool"))
        {
            "failed"
        } else {
            status
        };
        let mut changed = source.clone();
        changed.insert("status".into(), json!(expected));
        changed.insert("completedAt".into(), json!(NOW));
        if matches!(event.kind, "subagent.updated" | "turn-item.updated") {
            changed.insert("updatedAt".into(), json!(NOW));
        }
        if event.kind == "turn-item.updated"
            && matches!(kind, Some("reasoning" | "assistant_message"))
        {
            changed.insert("streaming".into(), json!(false));
        }
        assert_eq!(event.payload, changed, "{case}");
        assert_eq!(event.occurred_at, NOW, "{case}");
        assert_eq!(
            event.driver.as_deref(),
            (event.kind == "subagent.updated")
                .then(|| source["driver"].as_str())
                .flatten(),
            "{case}"
        );
    }
    assert_eq!(written.len(), before + ended.len(), "{case}");
}

#[test]
fn invariant_an_orphaned_subagent_reads_its_node_and_item_only_once_it_is_a_native_one() {
    let mut draw = Draw::new(0x5AB_0001);
    for case in 0..CASES {
        let mut store = Store::draw(&mut draw);
        let id = format!("s{}", draw.below(7));
        let ended = never(end_orphaned(&mut store, &id, "cancelled", NOW, &[]));
        let subagent = store.subagents.iter().find(|row| row["id"] == id).cloned();
        let native = subagent
            .as_ref()
            .is_some_and(|row| row["origin"] == "provider_native");
        let mut expected = vec![Asked::Subagent(id.clone())];
        if let Some(subagent) = subagent.as_ref().filter(|_| native) {
            let thread = subagent["threadId"].as_str().unwrap().to_owned();
            expected.extend([
                Asked::Node(id.clone()),
                Asked::SubagentItem(thread, id.clone()),
            ]);
        }
        assert_eq!(store.asked, expected, "case {case}");
        if !native {
            assert!(ended.is_empty(), "case {case}: {:?}", subagent);
        }
        // Every event is scoped to the subagent: its thread, run and node.
        for event in &ended {
            let subagent = subagent.as_ref().unwrap();
            assert_eq!(event.node_id.as_deref(), Some(id.as_str()), "case {case}");
            assert_eq!(
                event.run_id.as_deref(),
                subagent["runId"].as_str(),
                "case {case}"
            );
            assert_eq!(
                event.provider_instance_id.as_deref(),
                subagent["providerInstanceId"].as_str(),
                "case {case}"
            );
        }
    }
}

#[test]
fn invariant_ending_writes_each_open_record_once_with_the_status_and_time_it_ends_with() {
    let mut draw = Draw::new(0x5AB_0002);
    for case in 0..CASES {
        let mut store = Store::draw(&mut draw);
        let emitted = emitted(&mut draw, &store);
        let status = *draw.pick(ENDINGS);
        let thread = *draw.pick(THREADS);
        let id = format!("s{}", draw.below(6));
        let case = format!("case {case}: {status} {thread} {id}");

        let orphaned = never(end_orphaned(&mut store, &id, status, NOW, &emitted));
        check_ended(&store, &emitted, &orphaned, status, &case);
        let runless = never(end_runless_root_turns(
            &mut store,
            thread,
            Some("claude"),
            status,
            NOW,
            &emitted,
        ));
        check_ended(&store, &emitted, &runless, status, &case);
        for event in &runless {
            assert_eq!(event.run_id, None, "{case}");
            assert_eq!(
                event.provider_instance_id.as_deref(),
                Some("claude"),
                "{case}"
            );
        }

        // What was written is not written again.
        let mut all = emitted.clone();
        all.extend(orphaned);
        all.extend(runless);
        assert!(
            never(end_orphaned(&mut store, &id, status, NOW, &all)).is_empty(),
            "{case}"
        );
        assert!(
            never(end_runless_root_turns(
                &mut store, thread, None, status, NOW, &all
            ))
            .is_empty(),
            "{case}"
        );
    }
}

#[test]
fn invariant_ending_a_tree_visits_each_child_thread_once_and_ends_its_runless_turns() {
    let mut draw = Draw::new(0x5AB_0003);
    for case in 0..CASES {
        let mut store = Store::draw(&mut draw);
        let dying: Vec<Dying> = store
            .subagents
            .iter()
            .filter(|_| draw.below(2) == 0)
            .map(Dying::of_record)
            .collect();
        let mut visited: HashSet<String> = THREADS
            .iter()
            .filter(|_| draw.below(5) == 0)
            .map(|thread| (*thread).to_owned())
            .collect();
        let already = visited.clone();
        let emitted = emitted(&mut draw, &store);
        let mut events = emitted.clone();
        never(end_trees(
            &mut store,
            dying.clone(),
            &mut visited,
            NOW,
            &mut events,
        ));
        let case = format!("case {case}: {dying:?}, {already:?}");

        check_ended(
            &store,
            &emitted,
            &events[emitted.len()..],
            "interrupted",
            &case,
        );
        // Each child thread is looked up once, never one visited before, and only through a
        // native subagent.
        let mut looked_up = HashMap::new();
        for asked in &store.asked {
            if let Asked::Exists(thread) = asked {
                *looked_up.entry(thread.clone()).or_insert(0) += 1;
                assert!(!already.contains(thread), "{case}");
                assert!(visited.contains(thread), "{case}");
            }
        }
        assert!(
            looked_up.values().all(|count| *count == 1),
            "{case}: {looked_up:?}"
        );
        // Nothing of a child thread is read before it is looked up, nor once it is not stored.
        for asked in &store.asked {
            if let Asked::RootTurns(thread)
            | Asked::SubagentItems(thread)
            | Asked::NativeSubagents(thread) = asked
            {
                assert!(looked_up.contains_key(thread), "{case}: {asked:?}");
                assert!(store.threads.contains(thread), "{case}: {asked:?}");
            }
        }
        // A stored child thread it visited is left without open runless root turns, items or
        // provider turns that nothing ended.
        let written: HashSet<_> = events.iter().map(key).collect();
        for thread in looked_up
            .keys()
            .filter(|thread| store.threads.contains(*thread))
        {
            for node in store.nodes.iter().filter(|row| {
                row["threadId"] == thread.as_str()
                    && row["kind"] == "root_turn"
                    && row["runId"].is_null()
                    && open(row)
            }) {
                let node_id = node["id"].as_str().unwrap().to_owned();
                assert!(
                    written.contains(&("node.updated", node_id.clone())),
                    "{case}"
                );
                for (kind, rows, run) in [
                    ("turn-item.updated", &store.items, "runId"),
                    ("provider-turn.updated", &store.turns, "runAttemptId"),
                ] {
                    for row in rows.iter().filter(|row| {
                        row["threadId"] == thread.as_str()
                            && row["nodeId"] == node_id.as_str()
                            && row[run].is_null()
                            && open(row)
                    }) {
                        let id = row["id"].as_str().unwrap().to_owned();
                        assert!(written.contains(&(kind, id)), "{case}");
                    }
                }
            }
        }
        // Every subagent it was handed was asked for, first and in order.
        let first: Vec<&Asked> = store
            .asked
            .iter()
            .filter(|asked| matches!(asked, Asked::Subagent(_)))
            .take(dying.len())
            .collect();
        let expected: Vec<Asked> = dying
            .iter()
            .map(|subagent| Asked::Subagent(subagent.subagent_id.clone()))
            .collect();
        assert_eq!(first, expected.iter().collect::<Vec<_>>(), "{case}");
    }
}

#[test]
fn invariant_stop_goes_only_to_a_strong_claude_task_of_its_run_through_its_own_session() {
    let mut draw = Draw::new(0x5AB_0004);
    let pick = |draw: &mut Draw, wanted: &str, other: &str| -> Value {
        match draw.below(4) {
            0 => json!(other),
            1 => Value::Null,
            _ => json!(wanted),
        }
    };
    for case in 0..CASES {
        let native_id = match draw.below(4) {
            0 => json!(""),
            1 => Value::Null,
            2 => json!(7),
            _ => json!("native"),
        };
        let task = record(json!({
            "threadId": pick(&mut draw, "parent", "other"),
            "runId": pick(&mut draw, "run", "old-run"),
            "origin": pick(&mut draw, "provider_native", "tern"),
            "driver": pick(&mut draw, "claudeAgent", "codex"),
            "providerInstanceId": pick(&mut draw, "claude", "claude-2"),
            "startedAt": pick(&mut draw, "08:00", "08:01"),
            "nativeTaskRef": { "strength": pick(&mut draw, "strong", "weak"), "nativeId": native_id },
        }));
        let allowed = task["threadId"] == "parent"
            && task["runId"] == "run"
            && task["origin"] == "provider_native"
            && task["driver"] == "claudeAgent"
            && task["nativeTaskRef"]["strength"] == "strong"
            && task["nativeTaskRef"]["nativeId"] == "native";
        assert_eq!(
            stoppable(&task, "parent", "run"),
            allowed,
            "case {case}: {task:?}"
        );

        let provider = record(json!({
            "appThreadId": pick(&mut draw, "parent", "other"),
            "driver": pick(&mut draw, "claudeAgent", "codex"),
            "providerInstanceId": pick(&mut draw, "claude", "claude-2"),
            "providerSessionId": pick(&mut draw, "session", "session-2"),
        }));
        let owns = provider["appThreadId"] == "parent"
            && provider["driver"] == "claudeAgent"
            && provider["providerInstanceId"] == task["providerInstanceId"];
        assert_eq!(
            owning_session(&provider, "parent", &task),
            provider["providerSessionId"].as_str().filter(|_| owns),
            "case {case}: {task:?} {provider:?}"
        );

        // A task is still the one a Stop went to until its start, run or native task changes.
        assert!(same_task(&task, &task), "case {case}");
        let mut changed = task.clone();
        let field = *draw.pick(&["startedAt", "runId", "nativeTaskRef", "status", "driver"]);
        changed.insert(field.into(), json!("changed"));
        assert_eq!(
            same_task(&changed, &task),
            !matches!(field, "startedAt" | "runId" | "nativeTaskRef"),
            "case {case}: {field}"
        );
    }
}
