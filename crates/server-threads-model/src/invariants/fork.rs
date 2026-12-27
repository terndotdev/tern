//! Invariants for `turns::fork`: a fork reads the store in one order and only as far as its
//! decision reached, refuses a source run that is not finished, and copies its source less what
//! stays with it into a thread and a pending transfer; a source point names the run it reads; a
//! pending fork resolves only to the run it names on a provider thread that was read; a native
//! fork needs a finished source on a strong provider thread and every capability, reads its turns
//! only once its checks pass and hands over only the turns of that provider thread that were not
//! rolled back; and a fork's history keeps the inherited runs through its point and the items
//! since the latest fresh context.

use std::collections::HashSet;
use std::convert::Infallible;

use serde_json::{Map, Value, json};
use tern_server_projection_model::thread::{Thread, Unreadable};
use tern_server_wire::time::iso;

use super::{CASES, Draw};
use crate::threads::plan::{Plan, Refusal};
use crate::turns::boundary::{boundary_ordinal, is_fresh};
use crate::turns::fork::{
    Fork, Reads, Source, covered_ordinals, dispatch, fork_parent, forks_natively,
    handoff_unsupported, history_boundary, inherited_runs, is_forkable, native_fork, run_for_point,
    since_boundary, source, superseded,
};

type Record = Map<String, Value>;

const STORED: &str = r#"{"createdBy":"user","creationSource":"web","id":"s1","projectId":"p1","title":"Source","providerInstanceId":"codex","modelSelection":{"instanceId":"codex","model":"gpt-5.5"},"runtimeMode":"full-access","interactionMode":"default","branch":null,"worktreePath":null,"pullRequests":[],"activeProviderThreadId":"pt1","lineage":{"parentThreadId":null,"relationshipToParent":null,"rootThreadId":"s1"},"forkedFrom":null,"createdAt":"2026-12-02T07:56:46.080Z","updatedAt":"2026-12-02T07:56:46.080Z","archivedAt":null,"settledOverride":null,"settledAt":null,"snoozedUntil":null,"snoozedAt":null,"lastVisitedAt":null,"deletedAt":null}"#;
const SOURCE: &str = "s1";
const TARGET: &str = "t1";
const TRANSFER: &str = "transfer-1";
/// 2026-12-02T08:00:00.000Z.
const NOW: i64 = 1_796_198_400_000;
const STATUSES: &[&str] = &[
    "completed",
    "completed",
    "waiting",
    "failed",
    "interrupted",
    "cancelled",
    "rolled_back",
    "queued",
    "preparing",
    "starting",
    "running",
];
/// The reads `dispatch` asks for, in the order it asks.
const ORDER: &[&str] = &[
    "source",
    "runs",
    "target_exists",
    "checkpoint",
    "provider_thread",
    "provider_turn",
    "source_point",
];

fn record(value: Value) -> Record {
    value.as_object().cloned().unwrap_or_default()
}

fn text<'a>(record: &'a Record, key: &str) -> Option<&'a str> {
    record.get(key).and_then(Value::as_str)
}

fn ordinal(record: &Record) -> i64 {
    record["ordinal"].as_i64().unwrap_or(0)
}

/// A thread's runs in ordinal order, in every status, with the fields a fork reads.
fn runs(draw: &mut Draw) -> Vec<Record> {
    let mut at = 0;
    (0..draw.below(7))
        .map(|index| {
            at += 1 + draw.below(2) as i64;
            let mut run = record(json!({
                "id": format!("r{index}"),
                "ordinal": at,
                "status": *draw.pick(STATUSES),
                "activeAttemptId": format!("a{index}"),
            }));
            if draw.below(2) == 0 {
                run.insert("startedAt".into(), json!(iso(NOW - 1000 + at)));
            }
            if draw.below(3) != 0 {
                run.insert("checkpointId".into(), json!(format!("c{index}")));
            }
            match draw.below(4) {
                0 => {}
                1 => {
                    run.insert("providerThreadId".into(), Value::Null);
                }
                _ => {
                    run.insert(
                        "providerThreadId".into(),
                        json!(*draw.pick(&["pt1", "pt2"])),
                    );
                }
            }
            if draw.below(2) == 0 {
                run.insert(
                    "providerInstanceId".into(),
                    draw.pick(&[Value::Null, json!("codex"), json!("claude")])
                        .clone(),
                );
            }
            // `workspace_pending` indexes the key, so every drawn run carries it, as a run does
            // that was ever preparing.
            let preparation = match draw.below(4) {
                0 => json!({ "type": *draw.pick(&["worktree", "local"]) }),
                _ => Value::Null,
            };
            run.insert("workspacePreparation".into(), preparation);
            if draw.below(3) == 0 {
                run.insert("freshContext".into(), json!(draw.below(3) != 0));
            }
            run
        })
        .collect()
}

/// A source thread in the states a fork refuses or copies.
fn source_thread(draw: &mut Draw) -> Thread {
    let mut thread = Thread::decode(STORED).unwrap();
    if draw.below(8) == 0 {
        thread.set("deletedAt", json!(iso(NOW - 1)));
    }
    if draw.below(6) == 0 {
        thread.set("historyOrigin", json!(*draw.pick(&["v1_import", "claude"])));
    }
    if draw.below(2) == 0 {
        thread.set("worktreePath", json!("/work/tree"));
    }
    match draw.below(6) {
        0 => thread.set(
            "lineage",
            json!({ "parentThreadId": "p", "relationshipToParent": "fork", "rootThreadId": "p", "sideChat": true }),
        ),
        1 => thread.set(
            "lineage",
            json!({ "parentThreadId": "p", "relationshipToParent": "subagent", "rootThreadId": "p" }),
        ),
        2 => thread.set("delegatedFrom", json!({ "environmentId": "e1" })),
        _ => {}
    }
    if draw.below(4) == 0 {
        thread.set("workflowRun", json!({ "id": "w1" }));
    }
    match draw.below(3) {
        0 => thread.remove("pullRequests"),
        1 => thread.set(
            "pullRequests",
            json!([
                { "number": 1, "watch": { "startedAt": iso(NOW - 5) } },
                { "number": 2 },
            ]),
        ),
        _ => {}
    }
    thread
}

fn point(draw: &mut Draw, runs: &[Record]) -> Value {
    let run = || -> String {
        runs.first()
            .and_then(|run| text(run, "id"))
            .unwrap_or("r9")
            .to_owned()
    };
    match draw.below(4) {
        0 => json!({ "type": "latest_stable" }),
        1 => json!({ "type": "run", "runId": run() }),
        2 => json!({ "type": "checkpoint", "checkpointId": "c0" }),
        _ => json!({ "type": "run", "runId": format!("r{}", draw.below(8)) }),
    }
}

/// The store a fork reads, recording what was asked.
struct Store {
    source: Option<Result<Thread, Unreadable>>,
    runs: Vec<Record>,
    exists: bool,
    checkpoint: Option<Record>,
    provider_thread: Option<Record>,
    provider_turn: Option<Record>,
    asked: Vec<&'static str>,
}

impl Reads for Store {
    type Error = Infallible;

    fn source(&mut self) -> Result<Option<Result<Thread, Unreadable>>, Infallible> {
        self.asked.push("source");
        Ok(self.source.clone())
    }

    fn runs(&mut self) -> Result<Vec<Record>, Infallible> {
        self.asked.push("runs");
        Ok(self.runs.clone())
    }

    fn target_exists(&mut self) -> Result<bool, Infallible> {
        self.asked.push("target_exists");
        Ok(self.exists)
    }

    fn checkpoint(&mut self, checkpoint_id: &str) -> Result<Option<Record>, Infallible> {
        assert_eq!(checkpoint_id, "c0");
        self.asked.push("checkpoint");
        Ok(self.checkpoint.clone())
    }

    fn provider_thread(&mut self, _: &str) -> Result<Option<Record>, Infallible> {
        self.asked.push("provider_thread");
        Ok(self.provider_thread.clone())
    }

    fn provider_turn(&mut self, _: &Record) -> Result<Option<Record>, Infallible> {
        self.asked.push("provider_turn");
        Ok(self.provider_turn.clone())
    }

    fn source_point(&mut self, run: &Record) -> Result<Value, Infallible> {
        self.asked.push("source_point");
        Ok(json!({ "threadId": SOURCE, "runId": run["id"] }))
    }
}

struct Drawn {
    store: Store,
    fork: Fork,
}

fn drawn(draw: &mut Draw) -> Drawn {
    let runs = runs(draw);
    let source = match draw.below(10) {
        0 => None,
        1 => Some(Err(Unreadable)),
        _ => Some(Ok(source_thread(draw))),
    };
    let checkpoint = (draw.below(3) != 0)
        .then(|| record(json!({ "id": "c0", "runId": format!("r{}", draw.below(8)) })));
    let provider_thread = (draw.below(4) != 0).then(|| {
        record(json!({
            "id": "pt1",
            "nativeThreadRef": { "strength": *draw.pick(&["strong", "weak"]) },
        }))
    });
    let provider_turn = (draw.below(3) != 0).then(|| {
        record(json!({
            "id": "turn1",
            "tokenUsage": draw.pick(&[Value::Null, json!({ "input": 10 })]).clone(),
        }))
    });
    let fork = Fork {
        source_thread_id: SOURCE.to_owned(),
        source_point: point(draw, &runs),
        title: (draw.below(2) == 0).then(|| "Named".to_owned()),
        created_by: "user".to_owned(),
        creation_source: "web".to_owned(),
        side_chat: draw.below(3) == 0,
    };
    Drawn {
        store: Store {
            source,
            runs,
            exists: draw.below(8) == 0,
            checkpoint,
            provider_thread,
            provider_turn,
            asked: Vec::new(),
        },
        fork,
    }
}

fn decided(drawn: &mut Drawn) -> Result<Plan, Refusal> {
    match dispatch(
        &mut drawn.store,
        "cmd-1",
        TARGET,
        TRANSFER,
        &drawn.fork,
        NOW,
    ) {
        Ok(decided) => decided,
        Err(never) => match never {},
    }
}

#[test]
fn invariant_a_fork_reads_in_one_order_and_only_as_far_as_its_decision_reached() {
    let mut draw = Draw::new(0xF02C_0001);
    let mut planned = 0;
    for _ in 0..CASES {
        let mut drawn = drawn(&mut draw);
        let decided = decided(&mut drawn);
        let asked = drawn.store.asked.clone();
        let positions: Vec<usize> = asked
            .iter()
            .map(|read| ORDER.iter().position(|named| named == read).unwrap())
            .collect();
        assert!(
            positions.windows(2).all(|pair| pair[0] < pair[1]),
            "{asked:?}"
        );
        assert_eq!(asked.first(), Some(&"source"));
        let source = match &drawn.store.source {
            Some(Ok(source)) if !source.has("deletedAt") => source,
            _ => {
                assert_eq!(asked, ["source"]);
                assert!(decided.is_err());
                continue;
            }
        };
        assert_eq!(asked.get(1), Some(&"runs"), "{asked:?}");
        // The target's id is checked before anything about the source point is read.
        if asked.len() > 3 {
            assert_eq!(asked[2], "target_exists", "{asked:?}");
            assert!(!drawn.store.exists, "{asked:?}");
            assert!(
                source
                    .text("historyOrigin")
                    .is_none_or(|origin| origin == "v1_import")
            );
        }
        let is_checkpoint = drawn.fork.source_point["type"] == "checkpoint";
        if asked.contains(&"checkpoint") {
            assert!(is_checkpoint, "{asked:?}");
        }
        let Ok(plan) = decided else {
            continue;
        };
        planned += 1;
        assert!(asked.contains(&"target_exists"));
        assert_eq!(asked.contains(&"checkpoint"), is_checkpoint, "{asked:?}");
        let thread = &plan.events[0].payload;
        let run_id = thread["forkedFrom"]["runId"].as_str();
        let run = run_id.and_then(|id| {
            drawn
                .store
                .runs
                .iter()
                .find(|run| text(run, "id") == Some(id))
        });
        assert_eq!(run.is_some(), run_id.is_some());
        assert_eq!(asked.contains(&"source_point"), run.is_some(), "{asked:?}");
        let names_provider_thread = run.is_some_and(|run| text(run, "providerThreadId").is_some());
        assert_eq!(
            asked.contains(&"provider_thread"),
            names_provider_thread,
            "{asked:?}"
        );
        let strong = names_provider_thread
            && drawn
                .store
                .provider_thread
                .as_ref()
                .is_some_and(|thread| thread["nativeThreadRef"]["strength"] == "strong");
        let finished =
            run.is_some_and(|run| matches!(text(run, "status"), Some("completed" | "waiting")));
        assert_eq!(
            asked.contains(&"provider_turn"),
            strong && finished,
            "{asked:?}"
        );
    }
    // The draws reach a plan often enough to check it.
    assert!(planned > CASES / 10, "{planned}");
}

#[test]
fn invariant_a_fork_starts_only_from_a_finished_run_and_never_nests_side_chats() {
    let mut draw = Draw::new(0xF02C_0002);
    for _ in 0..CASES {
        let mut drawn = drawn(&mut draw);
        let decided = decided(&mut drawn);
        let Some(Ok(source)) = &drawn.store.source else {
            continue;
        };
        let Ok(plan) = decided else {
            continue;
        };
        assert!(!source.has("deletedAt"));
        assert!(!drawn.store.exists);
        let thread = &plan.events[0].payload;
        match thread["forkedFrom"]["runId"].as_str() {
            Some(id) => {
                let run = drawn
                    .store
                    .runs
                    .iter()
                    .find(|run| text(run, "id") == Some(id))
                    .unwrap();
                assert!(is_forkable(text(run, "status")), "{run:?}");
            }
            // Only a side chat opened from the latest stable point may start with no run.
            None => {
                assert!(drawn.fork.side_chat);
                assert_eq!(drawn.fork.source_point["type"], "latest_stable");
            }
        }
        if drawn.fork.side_chat {
            let lineage = source.get("lineage").cloned().unwrap_or_default();
            assert_ne!(lineage["sideChat"], true);
            assert_ne!(lineage["relationshipToParent"], "subagent");
            assert!(!source.has("delegatedFrom"));
        }
    }
}

#[test]
fn invariant_a_fork_copies_its_source_less_what_stays_with_it() {
    let mut draw = Draw::new(0xF02C_0003);
    for _ in 0..CASES {
        let mut drawn = drawn(&mut draw);
        let Ok(plan) = decided(&mut drawn) else {
            continue;
        };
        let Some(Ok(source)) = &drawn.store.source else {
            unreachable!("a fork needs its source");
        };
        assert_eq!(plan.events.len(), 2);
        assert!(plan.effects.is_empty() && plan.system.is_empty());
        let (created, transfer) = (&plan.events[0], &plan.events[1]);
        assert_eq!(created.kind, "thread.created");
        assert_eq!(transfer.kind, "context-transfer.created");
        assert!(created.thread_id == TARGET && transfer.thread_id == TARGET);
        assert_eq!(created.occurred_at, iso(NOW));
        let thread = &created.payload;
        assert_eq!(created.thread.as_ref(), Some(thread));
        assert_eq!(thread["id"], TARGET);
        assert!(!thread.contains_key("delegatedFrom") && !thread.contains_key("workflowRun"));
        let lineage = &thread["lineage"];
        assert_eq!(lineage["parentThreadId"], SOURCE);
        assert_eq!(lineage["relationshipToParent"], "fork");
        assert_eq!(
            lineage.get("sideChat").is_some(),
            drawn.fork.side_chat,
            "{lineage}"
        );
        let expected_title = drawn
            .fork
            .title
            .clone()
            .unwrap_or_else(|| format!("{} fork", source.text("title").unwrap_or_default()));
        assert_eq!(thread["title"], json!(expected_title));
        for key in [
            "activeProviderThreadId",
            "archivedAt",
            "settledAt",
            "deletedAt",
        ] {
            assert!(thread[key].is_null(), "{key}");
        }
        match source.get("pullRequests") {
            None => {
                assert!(!thread.contains_key("pullRequests"));
                assert_eq!(created.undefined, ["pullRequests"]);
            }
            Some(links) => {
                let copied = thread["pullRequests"].as_array().unwrap();
                assert_eq!(copied.len(), links.as_array().unwrap().len());
                assert!(copied.iter().all(|link| link.get("watch").is_none()));
                assert!(created.undefined.is_empty());
            }
        }
        let transfer = &transfer.payload;
        assert_eq!(transfer["id"], TRANSFER);
        assert_eq!(transfer["type"], "fork");
        assert_eq!(transfer["status"], "pending");
        assert_eq!(transfer["sourceThreadId"], SOURCE);
        assert_eq!(transfer["targetThreadId"], TARGET);
        let read_turn = drawn.store.asked.contains(&"provider_turn");
        let usage = drawn
            .store
            .provider_turn
            .as_ref()
            .map(|turn| turn["tokenUsage"].clone())
            .filter(|usage| !usage.is_null());
        assert_eq!(
            transfer.get("sourceTokenUsage"),
            usage.as_ref().filter(|_| read_turn)
        );
        // A strong source provider thread is what lets the provider fork natively later.
        let strong = drawn.store.asked.contains(&"provider_thread")
            && drawn
                .store
                .provider_thread
                .as_ref()
                .is_some_and(|thread| thread["nativeThreadRef"]["strength"] == "strong");
        assert_eq!(transfer["error"].is_null(), strong, "{transfer:?}");
    }
}

#[test]
fn invariant_a_source_point_names_the_run_it_reads() {
    let mut draw = Draw::new(0xF02C_0004);
    for _ in 0..CASES {
        let runs = runs(&mut draw);
        let point = point(&mut draw, &runs);
        let checkpoint =
            (draw.below(3) != 0).then(|| record(json!({ "runId": format!("r{}", draw.below(8)) })));
        let mut asked = false;
        let found = run_for_point(&runs, &point, |_| {
            asked = true;
            Ok::<_, Infallible>(checkpoint.clone())
        })
        .unwrap();
        assert_eq!(asked, point["type"] == "checkpoint");
        let named = match point["type"].as_str() {
            Some("latest_stable") => runs
                .iter()
                .filter(|run| {
                    run["status"] == "completed"
                        && run.get("checkpointId").is_some_and(|id| !id.is_null())
                })
                .map(ordinal)
                .max()
                .and_then(|at| runs.iter().find(|run| ordinal(run) == at)),
            Some("run") => runs.iter().find(|run| run["id"] == point["runId"]),
            _ => checkpoint
                .as_ref()
                .and_then(|checkpoint| runs.iter().find(|run| run["id"] == checkpoint["runId"])),
        };
        assert_eq!(found.as_ref(), named, "{point}");
    }
}

fn transfer(draw: &mut Draw, runs: &[Record]) -> Record {
    let run_id = match draw.below(4) {
        0 => Value::Null,
        1 => json!("r9"),
        _ => runs
            .get(draw.below(runs.len().max(1)))
            .map_or(Value::Null, |run| run["id"].clone()),
    };
    record(json!({
        "id": TRANSFER,
        "type": "fork",
        "sourceThreadId": SOURCE,
        "targetThreadId": TARGET,
        "sourcePoint": { "threadId": SOURCE, "runId": run_id },
        "sourceProviderInstanceId": draw.pick(&[Value::Null, json!("codex"), json!("claude")]).clone(),
        "targetRunId": draw.pick(&[Value::Null, json!("run-1"), json!("run-2")]).clone(),
        "resolution": draw.pick(&[Value::Null, Value::Null, json!({ "strategy": "native_fork" })]).clone(),
        "status": "pending",
    }))
}

fn provider_thread(draw: &mut Draw) -> Option<Record> {
    (draw.below(4) != 0).then(|| {
        record(json!({
            "id": "pt1",
            "nativeThreadRef": { "strength": *draw.pick(&["strong", "weak"]) },
            "status": *draw.pick(&["idle", "idle", "active", "error"]),
        }))
    })
}

fn resolved(
    transfer: &Record,
    runs: &[Record],
    provider: Option<Record>,
    asked: &mut Vec<&'static str>,
) -> Result<Source, String> {
    let asked = std::cell::RefCell::new(asked);
    let resolved = source(
        transfer,
        |thread| {
            assert_eq!(thread, SOURCE);
            asked.borrow_mut().push("runs");
            Ok::<_, Infallible>(runs.to_vec())
        },
        |thread, _| {
            assert_eq!(thread, SOURCE);
            asked.borrow_mut().push("provider_thread");
            Ok(provider.clone())
        },
    );
    match resolved {
        Ok(resolved) => resolved,
        Err(never) => match never {},
    }
}

#[test]
fn invariant_a_pending_fork_resolves_only_to_the_run_it_names_on_a_provider_thread_read() {
    let mut draw = Draw::new(0xF02C_0005);
    for _ in 0..CASES {
        let runs = runs(&mut draw);
        let transfer = transfer(&mut draw, &runs);
        let provider = provider_thread(&mut draw);
        let mut asked = Vec::new();
        let resolved = resolved(&transfer, &runs, provider.clone(), &mut asked);
        let named = runs
            .iter()
            .find(|run| run["id"] == transfer["sourcePoint"]["runId"]);
        let on_thread = named.is_some_and(|run| text(run, "providerThreadId").is_some());
        assert_eq!(asked.first(), Some(&"runs"));
        assert_eq!(asked.contains(&"provider_thread"), on_thread, "{asked:?}");
        let resolves =
            on_thread && provider.is_some() && !transfer["sourceProviderInstanceId"].is_null();
        assert_eq!(resolved.is_ok(), resolves, "{resolved:?}");
        if let Ok(resolved) = resolved {
            assert_eq!(Some(&resolved.run), named);
            assert_eq!(Some(resolved.provider_thread), provider);
            assert_eq!(resolved.runs, runs);
        }
    }
}

fn capabilities(draw: &mut Draw) -> Value {
    let flags: Vec<bool> = (0..8).map(|_| draw.below(5) != 0).collect();
    let identity = if flags[4] { "strong" } else { "weak" };
    json!({
        "threads": {
            "canForkThread": flags[0],
            "canForkFromTurn": flags[1],
            "canForkWhileSourceRunning": flags[2],
        },
        "turns": { "exposesNativeTurnId": flags[3] },
        "identity": { "nativeThreadIds": identity },
        "context": {
            "canConsumeHandoffSummaries": flags[5],
            "acceptsSyntheticUserContext": flags[6],
            "supportsFullThreadHandoff": flags[7],
        },
    })
}

#[test]
fn invariant_a_native_fork_needs_a_finished_source_on_a_strong_thread_and_every_capability() {
    let mut draw = Draw::new(0xF02C_0006);
    for _ in 0..CASES {
        let runs = runs(&mut draw);
        let Some(run) = runs.get(draw.below(runs.len().max(1))).cloned() else {
            continue;
        };
        let Some(provider) = provider_thread(&mut draw) else {
            continue;
        };
        let source = Source {
            run,
            provider_thread: provider,
            runs,
        };
        let transfer = transfer(&mut draw, &source.runs);
        let instance = *draw.pick(&["codex", "claude"]);
        let boundary = draw.below(2) == 0;
        let capabilities = capabilities(&mut draw);
        let native = forks_natively(&transfer, &source, instance, boundary, &capabilities);
        let threads = &capabilities["threads"];
        let required = matches!(text(&source.run, "status"), Some("completed" | "waiting"))
            && transfer["sourceProviderInstanceId"] == instance
            && source.provider_thread["nativeThreadRef"]["strength"] == "strong"
            // A broken one is gone, or on the computer a backup file was made on.
            && source.provider_thread["status"] != "error"
            && threads["canForkThread"] == true
            && threads["canForkFromTurn"] == true
            && capabilities["identity"]["nativeThreadIds"] == "strong";
        if native {
            assert!(required, "{capabilities}");
        }
        // A source with nothing running after its point needs nothing more.
        if required && !source.busy() {
            assert!(native, "{capabilities}");
        }
        // While it runs on, the provider must fork from a turn it can name.
        if source.busy() && native {
            assert_eq!(threads["canForkWhileSourceRunning"], true);
            assert!(boundary || capabilities["turns"]["exposesNativeTurnId"] != true);
        }
        let context = &capabilities["context"];
        let takes_handoff = context["canConsumeHandoffSummaries"] == true
            && context["acceptsSyntheticUserContext"] == true
            && context["supportsFullThreadHandoff"] == true;
        let unsupported = handoff_unsupported(instance, &capabilities);
        assert_eq!(unsupported.is_none(), takes_handoff, "{unsupported:?}");
        if let Some(unsupported) = unsupported {
            assert!(unsupported.starts_with(&format!("Provider instance {instance} ")));
        }
    }
}

#[test]
fn invariant_a_native_fork_reads_its_turns_only_once_its_checks_pass() {
    let mut draw = Draw::new(0xF02C_0007);
    let mut forked = 0;
    for _ in 0..CASES {
        let mut runs = runs(&mut draw);
        let mut pending = (draw.below(5) != 0).then(|| transfer(&mut draw, &runs));
        // Half the draws name a finished run on the source provider thread for this run, so the
        // checks after resolving it are reached often.
        if let Some(transfer) = pending.as_mut().filter(|_| draw.below(2) == 0) {
            transfer.insert("targetRunId".into(), json!("run-1"));
            transfer.insert("resolution".into(), Value::Null);
            transfer.insert("sourceProviderInstanceId".into(), json!("codex"));
            if let Some(run) = runs
                .iter_mut()
                .find(|run| run["id"] == transfer["sourcePoint"]["runId"])
            {
                run.insert(
                    "status".into(),
                    json!(*draw.pick(&["completed", "waiting"])),
                );
                run.insert("providerThreadId".into(), json!("pt1"));
            }
        }
        let provider = provider_thread(&mut draw);
        let boundary = (draw.below(3) != 0).then(|| {
            record(json!({
                "id": "turn1",
                "nativeTurnRef": draw.pick(&[Value::Null, json!("native-1")]).clone(),
            }))
        });
        let turns: Vec<Record> = (0..draw.below(5))
            .map(|index| {
                record(json!({
                    "id": format!("turn{index}"),
                    "providerThreadId": *draw.pick(&["pt1", "pt2"]),
                    "runAttemptId": format!("a{}", draw.below(8)),
                }))
            })
            .collect();
        let asked = std::cell::RefCell::new(Vec::new());
        let decided = native_fork(
            pending.clone(),
            "run-1",
            |transfer| {
                asked.borrow_mut().push("source");
                let mut inner = Vec::new();
                let resolved = resolved(transfer, &runs, provider.clone(), &mut inner);
                Ok::<_, Infallible>(resolved)
            },
            |thread, _| {
                assert_eq!(thread, SOURCE);
                asked.borrow_mut().push("boundary");
                Ok(boundary.clone())
            },
            |thread| {
                assert_eq!(thread, SOURCE);
                asked.borrow_mut().push("turns");
                Ok(turns.clone())
            },
        );
        let decided = match decided {
            Ok(decided) => decided,
            Err(never) => match never {},
        };
        let asked = asked.into_inner();
        let applies = pending.as_ref().is_some_and(|transfer| {
            transfer["targetRunId"] == "run-1" && transfer["resolution"].is_null()
        });
        assert_eq!(asked.contains(&"source"), applies, "{asked:?}");
        if !applies {
            assert_eq!(decided, Ok(None));
            continue;
        }
        assert_eq!(
            asked.contains(&"turns"),
            matches!(decided, Ok(Some(_))),
            "{asked:?} {decided:?}"
        );
        let Ok(Some(fork)) = decided else {
            continue;
        };
        forked += 1;
        assert_eq!(asked, ["source", "boundary", "turns"]);
        assert!(matches!(
            text(&fork.source.run, "status"),
            Some("completed" | "waiting")
        ));
        if fork.source.busy() {
            assert!(
                fork.boundary
                    .as_ref()
                    .is_some_and(|turn| !turn["nativeTurnRef"].is_null())
            );
        }
        let removed: HashSet<&str> = fork
            .source
            .runs
            .iter()
            .filter(|run| run["status"] == "rolled_back")
            .filter_map(|run| text(run, "activeAttemptId"))
            .collect();
        let kept: Vec<&Record> = turns
            .iter()
            .filter(|turn| {
                turn["providerThreadId"] == fork.source.provider_thread["id"]
                    && !text(turn, "runAttemptId").is_some_and(|id| removed.contains(id))
            })
            .collect();
        assert_eq!(fork.turns.iter().collect::<Vec<_>>(), kept);
        let input = fork.input(TARGET, &json!({ "model": "m" }), &json!({}));
        assert_eq!(input["targetThreadId"], TARGET);
        assert_eq!(
            input.get("providerTurnId"),
            fork.boundary.as_ref().map(|turn| &turn["id"])
        );
        let consumed = fork.consumed(&record(json!({ "nativeThreadRef": "ref" })), "now");
        assert_eq!(consumed["status"], "consumed");
        assert_eq!(consumed["resolution"]["strategy"], "native_fork");
        assert_eq!(consumed["id"], TRANSFER);
    }
    assert!(forked > CASES / 20, "{forked}");
}

#[test]
fn invariant_a_forks_history_keeps_its_inherited_runs_since_the_latest_fresh_context() {
    let mut draw = Draw::new(0xF02C_0008);
    for _ in 0..CASES {
        let runs = runs(&mut draw);
        let through = draw.below(14) as i64;
        let inherited: Option<HashSet<String>> = (draw.below(3) != 0).then(|| {
            runs.iter()
                .filter_map(|run| text(run, "id"))
                .filter(|_| draw.below(3) != 0)
                .map(str::to_owned)
                .collect()
        });
        let kept = inherited_runs(runs.clone(), through, inherited.as_ref());
        let expected: Vec<&Record> = runs
            .iter()
            .filter(|run| {
                ordinal(run) <= through
                    && inherited.as_ref().is_none_or(|inherited| {
                        text(run, "id").is_some_and(|id| inherited.contains(id))
                    })
            })
            .collect();
        assert_eq!(kept.len(), expected.len());
        for (run, original) in kept.iter().zip(&expected) {
            assert_eq!(run["id"], original["id"]);
            if inherited.is_some() && original["status"] == "rolled_back" {
                let started = original.get("startedAt").is_some_and(|at| !at.is_null());
                assert_eq!(
                    run["status"],
                    if started { "completed" } else { "cancelled" }
                );
            } else {
                assert_eq!(run, *original);
            }
        }

        let scheduled: HashSet<String> = kept
            .iter()
            .filter(|_| draw.below(4) == 0)
            .filter_map(|run| text(run, "id").map(str::to_owned))
            .collect();
        let mut asked = Vec::new();
        let boundary = history_boundary(&kept, |run| {
            assert!(is_fresh(run));
            asked.push(run["id"].clone());
            Ok::<_, Infallible>(scheduled.contains(text(run, "id").unwrap_or_default()))
        })
        .unwrap();
        let fresh: Vec<Record> = kept.iter().filter(|run| is_fresh(run)).cloned().collect();
        let mut again = Vec::new();
        let expected_boundary = boundary_ordinal(&fresh, |run| {
            again.push(run["id"].clone());
            Ok::<_, Infallible>(scheduled.contains(text(run, "id").unwrap_or_default()))
        })
        .unwrap();
        assert_eq!(boundary, expected_boundary);
        assert_eq!(asked, again);

        let items: Vec<Record> = (0..draw.below(8))
            .map(|index| {
                record(json!({
                    "id": format!("i{index}"),
                    "runId": format!("r{}", draw.below(8)),
                }))
            })
            .collect();
        let since = since_boundary(items.clone(), &kept, boundary);
        if boundary == 0 {
            assert_eq!(since, items);
        } else {
            let after: HashSet<&str> = kept
                .iter()
                .filter(|run| ordinal(run) >= boundary)
                .filter_map(|run| text(run, "id"))
                .collect();
            let expected: Vec<Record> = items
                .iter()
                .filter(|item| text(item, "runId").is_some_and(|run| after.contains(run)))
                .cloned()
                .collect();
            assert_eq!(since, expected);
        }

        let (from, to) = covered_ordinals(&kept, &since);
        let covered: Vec<i64> = since
            .iter()
            .filter_map(|item| kept.iter().find(|run| run["id"] == item["runId"]))
            .map(ordinal)
            .collect();
        match (covered.iter().min(), covered.iter().max()) {
            (Some(min), Some(max)) => assert_eq!((from, to), (*min, *max)),
            _ => assert_eq!((from, to), (1, 1)),
        }
    }
}

#[test]
fn invariant_a_side_chat_inherits_no_history_and_a_superseded_fork_changes_only_its_state() {
    let mut draw = Draw::new(0xF02C_0009);
    for _ in 0..CASES {
        let mut thread = Thread::decode(STORED).unwrap();
        let side_chat = draw.below(3) == 0;
        if side_chat {
            thread.set("lineage", json!({ "sideChat": true }));
        }
        let forked = match draw.below(4) {
            0 => Value::Null,
            1 => json!({ "type": "checkpoint", "threadId": "p", "runId": "r1" }),
            2 => json!({ "type": "run", "threadId": "p" }),
            _ => json!({ "type": "run", "threadId": "p", "runId": "r1" }),
        };
        thread.set("forkedFrom", forked.clone());
        let parent = fork_parent(&thread);
        let named = forked["type"] == "run" && forked["runId"].is_string();
        assert_eq!(parent.is_some(), named && !side_chat);
        if let Some(parent) = parent {
            assert_eq!(parent, ("p", "r1"));
        }

        let runs = runs(&mut draw);
        let pending = transfer(&mut draw, &runs);
        let dropped = superseded(&pending, "later");
        assert_eq!(dropped["status"], "superseded");
        assert_eq!(dropped["updatedAt"], "later");
        assert!(dropped["error"].is_string());
        for (key, value) in &pending {
            if !matches!(key.as_str(), "status" | "error" | "updatedAt") {
                assert_eq!(dropped.get(key), Some(value), "{key}");
            }
        }
    }
}
