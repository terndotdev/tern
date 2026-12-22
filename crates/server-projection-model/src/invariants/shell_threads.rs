//! The rows one read needs and the shells they become: each target once where it first came,
//! every fork source read once, and the shells split into active and archived ones.

use std::collections::{HashMap, HashSet};

use serde_json::{Value, json};

use super::{CASES, Draw, project};
use crate::shell::rows::{Cell, ThreadRow};
use crate::shell::thread::{Context, Unported, run};
use crate::shell::threads::{Archived, Rows, archived_answer};

const THREADS: usize = 7;

fn name(index: usize) -> String {
    format!("thread-{index}")
}

/// A thread's row, forked from `source`'s run when it names one.
fn row(draw: &mut Draw, id: &str, source: Option<&str>) -> ThreadRow {
    let archived = draw.below(3) == 0;
    let at = "2026-12-02T05:00:00.000Z";
    let payload = json!({
        "id": id,
        "createdBy": "user",
        "creationSource": "web",
        "projectId": "project-1",
        "title": format!("title-{}", draw.below(100)),
        "providerInstanceId": "codex",
        "modelSelection": { "instanceId": "codex", "model": "m" },
        "runtimeMode": "full-access",
        "interactionMode": "default",
        "branch": null,
        "worktreePath": null,
        "lineage": {
            "parentThreadId": source,
            "relationshipToParent": source.map(|_| "fork"),
            "rootThreadId": source.unwrap_or(id),
        },
        "forkedFrom": source.map(|source| json!({
            "type": "run", "threadId": source, "runId": "run-1",
        })),
        "activeProviderThreadId": null,
        "createdAt": at,
        "updatedAt": at,
        "archivedAt": archived.then_some(at),
        "deletedAt": null,
    });
    let active = draw.below(2) == 0;
    ThreadRow {
        thread_id: id.to_owned(),
        payload_json: payload.to_string(),
        fork_run_ids_json: Cell::Null,
        forked_from_run_source_thread_id: source
            .map_or(Cell::Null, |source| Cell::Text(source.to_owned())),
        worktree_path: Cell::Null,
        latest_run_id: Cell::Null,
        latest_run_status: Cell::Null,
        latest_run_requested_at: Cell::Null,
        latest_run_started_at: Cell::Null,
        latest_run_completed_at: Cell::Null,
        latest_run_stop_requested: Cell::Null,
        latest_run_background_wake: Cell::Null,
        active_run_id: if active {
            Cell::Text(format!("run-of-{id}"))
        } else {
            Cell::Null
        },
        active_run_status: if active {
            Cell::Text((*draw.pick(&["running", "waiting"])).to_owned())
        } else {
            Cell::Null
        },
        activity_run_status: Cell::Null,
        activity_run_started_at: Cell::Null,
        last_error: Cell::Null,
        terminal_failure_payload_json: Cell::Null,
        blocking_run_id: Cell::Null,
        blocking_run_requested_at: Cell::Null,
        blocking_run_started_at: Cell::Null,
        blocking_run_completed_at: Cell::Null,
        blocking_run_stop_requested: Cell::Null,
        blocking_run_background_wake: Cell::Null,
        blocking_failure_payload_json: Cell::Null,
        pending_request_payload_json: Cell::Null,
        pending_secret_request_payload_json: Cell::Null,
        pending_link_request_payload_json: Cell::Null,
        latest_user_message_at: Cell::Null,
        latest_user_authored_message_at: Cell::Null,
        has_actionable_proposed_plan: Cell::Null,
    }
}

/// The threads of a database, each forked from any of them or from one that is gone.
fn database(draw: &mut Draw) -> HashMap<String, ThreadRow> {
    (0..THREADS)
        .map(|index| {
            let source = (draw.below(2) == 0).then(|| name(draw.below(THREADS + 1)));
            (name(index), row(draw, &name(index), source.as_deref()))
        })
        .collect()
}

/// Reads the rows as the caller does, and the sources asked for on the way.
fn read(database: &HashMap<String, ThreadRow>, targets: &[ThreadRow]) -> (Rows, Vec<String>) {
    let mut rows = Rows::new(targets.to_vec());
    let mut asked = Vec::new();
    while let Some(source) = rows.next_source() {
        if let Some(row) = database.get(&source) {
            rows.add_source(source.clone(), row.clone());
        }
        asked.push(source);
        assert!(
            asked.len() <= 4 * THREADS,
            "the sources never end: {asked:?}"
        );
    }
    (rows, asked)
}

#[test]
fn invariant_a_read_holds_each_target_once_then_every_source_it_was_forked_from() {
    let mut draw = Draw::new(0x7d_01);
    for _ in 0..CASES {
        let database = database(&mut draw);
        let targets: Vec<ThreadRow> = (0..draw.below(5))
            .map(|_| database[&name(draw.below(THREADS))].clone())
            .collect();
        let (rows, asked) = read(&database, &targets);

        let mut first: Vec<&str> = Vec::new();
        for target in &targets {
            if !first.contains(&target.thread_id.as_str()) {
                first.push(&target.thread_id);
            }
        }
        assert_eq!(&rows.ids()[..first.len()], &first[..]);
        let ids: HashSet<&String> = rows.ids().iter().collect();
        assert_eq!(ids.len(), rows.ids().len(), "a row twice: {:?}", rows.ids());
        // Closed over the forks, and nothing beyond them.
        let mut reached: HashSet<String> = first.iter().map(|id| (*id).to_owned()).collect();
        let mut named: HashSet<String> = HashSet::new();
        loop {
            let sources: Vec<String> = reached
                .iter()
                .filter_map(|id| database[id].fork_source().map(str::to_owned))
                .collect();
            named.extend(sources.iter().cloned());
            let before = reached.len();
            reached.extend(sources.into_iter().filter(|id| database.contains_key(id)));
            if reached.len() == before {
                break;
            }
        }
        assert_eq!(ids, reached.iter().collect());
        // No source that has its row is asked for again.
        let present: Vec<&String> = asked
            .iter()
            .filter(|id| database.contains_key(*id))
            .collect();
        assert_eq!(present.len(), present.iter().collect::<HashSet<_>>().len());
        assert!(asked.iter().all(|id| !first.contains(&id.as_str())));

        let sources = rows.fork_sources();
        assert_eq!(
            sources.len(),
            sources.iter().collect::<HashSet<_>>().len(),
            "{sources:?}"
        );
        assert_eq!(sources.into_iter().collect::<HashSet<_>>(), named);
        let running: Vec<String> = rows
            .ids()
            .iter()
            .filter(|id| database[*id].active_run_status == Cell::Text("running".to_owned()))
            .map(|id| format!("run-of-{id}"))
            .collect();
        assert_eq!(rows.running(), running);
    }
}

#[test]
fn invariant_a_repeated_target_keeps_its_first_place_and_its_last_row() {
    let mut draw = Draw::new(0x7d_02);
    for _ in 0..CASES / 10 {
        let targets: Vec<ThreadRow> = (0..1 + draw.below(8))
            .map(|_| {
                let id = name(draw.below(3));
                row(&mut draw, &id, None)
            })
            .collect();
        let (active, archived) = Rows::new(targets.clone())
            .shells(&Context::default())
            .unwrap();
        for shell in active.iter().chain(&archived) {
            let last = targets
                .iter()
                .rfind(|row| shell["id"] == json!(row.thread_id))
                .unwrap();
            let payload: Value = serde_json::from_str(&last.payload_json).unwrap();
            assert_eq!(shell["title"], payload["title"]);
        }
    }
}

#[test]
fn invariant_only_the_targets_become_shells_archived_ones_apart() {
    let mut draw = Draw::new(0x7d_03);
    for _ in 0..CASES {
        let database = database(&mut draw);
        let targets: Vec<ThreadRow> = (0..draw.below(5))
            .map(|_| database[&name(draw.below(THREADS))].clone())
            .collect();
        let (rows, _) = read(&database, &targets);
        let mut context = Context::default();
        for id in rows.ids() {
            context
                .item_counts
                .insert(id.clone(), (draw.below(9) as i64, 0));
        }
        let (active, archived) = rows.shells(&context).unwrap();
        let mut expected: (Vec<&str>, Vec<&str>) = Default::default();
        for target in &targets {
            let payload: Value = serde_json::from_str(&target.payload_json).unwrap();
            let list = if payload["archivedAt"].is_null() {
                &mut expected.0
            } else {
                &mut expected.1
            };
            if !list.contains(&target.thread_id.as_str()) {
                list.push(&target.thread_id);
            }
        }
        let ids = |shells: &[Value]| -> Vec<String> {
            shells
                .iter()
                .map(|shell| shell["id"].as_str().unwrap().to_owned())
                .collect()
        };
        assert_eq!((ids(&active), ids(&archived)), {
            let owned = |ids: Vec<&str>| ids.into_iter().map(str::to_owned).collect::<Vec<_>>();
            (owned(expected.0), owned(expected.1))
        });
        // A fork counts a marker beside its own items for each fork it was read through, so its
        // sources were found though they are not sent.
        for shell in active.iter().chain(&archived) {
            let id = shell["id"].as_str().unwrap();
            let own = context.item_counts[id].0;
            assert_eq!(shell["itemCount"], json!(own));
            let mut markers = 0;
            let mut seen: HashSet<&str> = HashSet::new();
            let mut at = id;
            while seen.insert(at)
                && let Some(source) = database[at].fork_source()
                && database.contains_key(source)
            {
                markers += 1;
                at = source;
            }
            assert_eq!(shell["visibleItemCount"], json!(own + markers), "{id}");
        }
    }
}

#[test]
fn invariant_a_row_that_is_not_read_names_its_thread() {
    let mut draw = Draw::new(0x7d_04);
    for _ in 0..CASES / 10 {
        let mut targets: Vec<ThreadRow> = (0..1 + draw.below(5))
            .map(|index| row(&mut draw, &name(index), None))
            .collect();
        let broken = draw.below(targets.len());
        targets[broken].payload_json = "{}".to_owned();
        assert_eq!(
            Rows::new(targets.clone()).shells(&Context::default()),
            Err((name(broken), Unported::Invalid))
        );
        // A count the schema refuses, found only once a fork's inherited items are added up.
        targets[broken] = row(&mut draw, &name(broken), Some("source"));
        targets.push(row(&mut draw, "source", None));
        let mut context = Context::default();
        context.runs.insert(
            "source".to_owned(),
            HashMap::from([("run-1".to_owned(), run(1, None).unwrap())]),
        );
        context
            .run_item_counts
            .insert("source".to_owned(), vec![("run-1".to_owned(), -5)]);
        assert_eq!(
            Rows::new(targets).shells(&context),
            Err((name(broken), Unported::Invalid))
        );
    }
}

#[test]
fn invariant_the_archive_sends_each_project_with_its_own_identity() {
    let mut draw = Draw::new(0x7d_05);
    for sequence in 0..CASES as i64 / 10 {
        let projects: Vec<_> = (0..draw.below(4))
            .map(|id| crate::shell::project::project(&project::row(&mut draw, id)).unwrap())
            .collect();
        let identities: Vec<Value> = projects
            .iter()
            .map(|_| {
                draw.pick(&[Value::Null, json!({ "canonicalKey": "k" })])
                    .clone()
            })
            .collect();
        let archived = Archived {
            snapshot_sequence: sequence,
            projects: projects.clone(),
            threads: vec![json!({ "id": "thread-1" })],
        };
        let shells: Vec<Value> = projects
            .iter()
            .zip(&identities)
            .map(|(project, identity)| project.shell(identity))
            .collect();
        let expected = json!({
            "schemaVersion": crate::shell::SCHEMA_VERSION,
            "snapshotSequence": sequence,
            "projects": shells,
            "threads": [{ "id": "thread-1" }],
        });
        assert_eq!(
            archived_answer(&archived, &identities).to_string(),
            expected.to_string()
        );
    }
}
