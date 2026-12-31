//! Rust's answers to `orchestration.getArchivedShellSnapshot` and `orchestration.subscribeShell`,
//! checked byte for byte against the frames a scratch upstream sent for the same rows
//! (`fixtures/record-shell.ts`), on a database built from the schema recorded at the baseline,
//! and the cases Rust does not answer.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use crate::fixture_db::{self, Fixture, Live, Reader};
use rusqlite::Connection;
use serde_json::{Map, Value, json};
use tern_server_projection::enrich::{Available, Enrichment, Resolve};
use tern_server_projection::identity::{Identity, Root};
use tern_server_projection::shell::rows::{Filter, Location};
use tern_server_projection::shell::{self, stream};
use tern_server_store::{Snapshot, Source};
use tern_server_wire::envelope;

const ROWS: &str = include_str!("../fixtures/shell-rows.json");

/// Tables whose rows the projection's triggers write; the recorded rows replace what the
/// triggers wrote while the others went in.
const COUNTS: &[&str] = &[
    "orchestration_v2_projection_turn_item_counts",
    "orchestration_v2_projection_thread_item_counts",
];

/// The recorded rows in a scratch database, the connection that writes it, and the feed shell
/// streams follow it by.
struct Upstream {
    _dir: tempfile::TempDir,
    reader: Reader,
    live: Live,
    writer: Connection,
}

impl Upstream {
    fn new() -> Fixture<Self> {
        let dir = tempfile::tempdir()?;
        let (reader, writer) = fixture_db::create(dir.path())?;
        let rows: Value = serde_json::from_str(ROWS)?;
        let tables = rows["tables"]
            .as_object()
            .ok_or("expected fixture tables")?;
        for (table, rows) in tables {
            if !COUNTS.contains(&table.as_str()) {
                fixture_db::insert(&writer, table, rows)?;
            }
        }
        for table in COUNTS {
            writer.execute(&format!("DELETE FROM {table}"), [])?;
            fixture_db::insert(
                &writer,
                table,
                tables.get(*table).ok_or("missing counts table")?,
            )?;
        }
        let live = Live::new(reader.0.clone());
        Ok(Self {
            _dir: dir,
            reader,
            live,
            writer,
        })
    }

    fn store(&self) -> &Reader {
        &self.reader
    }

    fn edit_thread(&self, id: &str, edit: impl FnOnce(&mut Map<String, Value>)) -> Fixture<()> {
        let payload: String = self.writer.query_row(
            "SELECT payload_json FROM orchestration_v2_projection_threads WHERE thread_id = ?1",
            [id],
            |row| row.get(0),
        )?;
        let mut payload: Value = serde_json::from_str(&payload)?;
        edit(payload.as_object_mut().ok_or("expected thread object")?);
        self.writer.execute(
            "UPDATE orchestration_v2_projection_threads SET payload_json = ?1 WHERE thread_id = ?2",
            (payload.to_string(), id),
        )?;
        Ok(())
    }
}

#[test]
fn duplicate_thread_rows_keep_the_first_position_and_last_contents() -> Fixture<()> {
    let upstream = Upstream::new()?;
    let transaction = upstream.writer.unchecked_transaction().unwrap();
    // Shadow the primary-key table on this connection to supply duplicate rows to the read.
    transaction
        .execute_batch(
            "CREATE TEMP TABLE orchestration_v2_projection_threads AS
                SELECT * FROM main.orchestration_v2_projection_threads WHERE thread_id = 't-plain';
             UPDATE temp.orchestration_v2_projection_threads
                SET updated_at = '2099-01-01T00:00:00.000Z',
                    payload_json = json_set(payload_json, '$.title', 'Latest title');
             INSERT INTO temp.orchestration_v2_projection_threads
                SELECT * FROM main.orchestration_v2_projection_threads
                WHERE thread_id IN ('t-plain', 't-options');",
        )
        .unwrap();
    let threads = shell::threads(
        &Snapshot::owned(&transaction),
        &Filter {
            thread_id: None,
            location: Location::Archive,
            thread_ids: None,
            include_deleted: false,
        },
    )
    .unwrap()
    .unwrap();
    let shells: Vec<_> = threads
        .archived_threads
        .iter()
        .map(|shell| {
            (
                shell["id"].as_str().unwrap(),
                shell["title"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        shells,
        [
            ("t-plain", "Latest title"),
            ("t-options", "Options and a worktree")
        ]
    );
    Ok(())
}

/// The recorded call: its request and the frame upstream answered it with.
fn recorded() -> Fixture<(String, String)> {
    let path: PathBuf = [
        env!("CARGO_MANIFEST_DIR"),
        "../protocol/tests/fixtures/shadow-archived-shell.jsonl",
    ]
    .iter()
    .collect();
    let frames: Vec<String> = std::fs::read_to_string(path)?
        .lines()
        .map(|line| -> Fixture<_> {
            let line: Value = serde_json::from_str(line)?;
            Ok(line["frame"].as_str().ok_or("missing frame")?.to_owned())
        })
        .collect::<Fixture<_>>()?;
    let [request, exit] = frames
        .try_into()
        .map_err(|_| "expected one archived shell call")?;
    Ok((request, exit))
}

fn recorded_value(exit: &str) -> Fixture<Value> {
    let exit: Value = serde_json::from_str(exit)?;
    Ok(exit["exit"]["value"].clone())
}

/// Stands in for Git: the identities upstream resolved, by workspace root.
struct Recorded(HashMap<String, Identity>);

impl Recorded {
    fn from(answer: &Value) -> Fixture<Self> {
        Ok(Self(
            answer["projects"]
                .as_array()
                .ok_or("missing projects")?
                .iter()
                .map(|project| {
                    let identity = match &project["repositoryIdentity"] {
                        Value::Object(map) => Identity::Found(map.clone()),
                        _ => Identity::None,
                    };
                    Ok((
                        project["workspaceRoot"]
                            .as_str()
                            .ok_or("missing root")?
                            .to_owned(),
                        identity,
                    ))
                })
                .collect::<Fixture<_>>()?,
        ))
    }
}

impl Resolve for Recorded {
    fn root(&self, cwd: &str) -> Option<Root> {
        Some(Root {
            path: cwd.to_owned(),
            bare: false,
        })
    }

    fn identity(&self, root: &Root) -> Identity {
        self.0.get(&root.path).cloned().unwrap_or(Identity::None)
    }
}

/// Asks for every root and waits until each lookup finished, as upstream's had.
fn warm(enrichment: &Enrichment, roots: &[String]) -> Fixture<()> {
    let mut changes = enrichment.changes();
    let mut waiting = roots.len();
    for root in roots {
        assert!(matches!(
            enrichment.get_available(root),
            Available::Known {
                resolved: false,
                ..
            }
        ));
    }
    while waiting > 0 {
        changes.blocking_recv()?;
        waiting -= 1;
    }
    Ok(())
}

fn roots(answer: &Value) -> Fixture<Vec<String>> {
    answer["projects"]
        .as_array()
        .ok_or("missing projects")?
        .iter()
        .map(|project| {
            Ok(project["workspaceRoot"]
                .as_str()
                .ok_or("missing root")?
                .to_owned())
        })
        .collect()
}

/// Why Rust does not answer the archived shell.
#[derive(Debug, PartialEq)]
enum Unanswered {
    Store,
    /// A row it does not port.
    Row,
    /// An identity upstream's providers could refine.
    Enrichment,
}

/// The archived shell, with each project's identity as `enrichProjectShells` adds it.
fn answer(store: &Reader, enrichment: &Enrichment) -> Result<Value, Unanswered> {
    let archived = store
        .view(shell::archived)
        .map_err(|_| Unanswered::Store)?
        .map_err(|_| Unanswered::Row)?;
    let identities = archived
        .projects
        .iter()
        .map(
            |project| match enrichment.get_available(&project.workspace_root) {
                Available::Known { identity, .. } => Ok(identity),
                Available::Unsure => Err(Unanswered::Enrichment),
            },
        )
        .collect::<Result<Vec<_>, _>>()?;
    Ok(shell::archived_answer(&archived, &identities))
}

#[test]
fn answers_the_archived_shell_as_upstream_sent_it() -> Fixture<()> {
    let upstream = Upstream::new()?;
    let store = upstream.store();
    let (request, exit) = recorded()?;
    let recorded = recorded_value(&exit)?;
    let enrichment = Enrichment::new(Recorded::from(&recorded)?)?;
    warm(&enrichment, &roots(&recorded)?)?;
    let messages = envelope::read_frame(&request).unwrap();
    let id = messages[0].id.clone().unwrap();
    let value = answer(store, &enrichment).unwrap();
    assert_eq!(envelope::success_exit(&id, &value), exit);
    Ok(())
}

#[test]
fn before_any_lookup_finishes_every_identity_is_null() -> Fixture<()> {
    let upstream = Upstream::new()?;
    let store = upstream.store();
    let mut expected = recorded_value(&recorded()?.1)?;
    let enrichment = Enrichment::new(Recorded::from(&expected)?)?;
    for project in expected["projects"].as_array_mut().unwrap() {
        project["repositoryIdentity"] = Value::Null;
    }
    assert_eq!(answer(store, &enrichment).unwrap(), expected);
    Ok(())
}

struct Unsure;

impl Resolve for Unsure {
    fn root(&self, cwd: &str) -> Option<Root> {
        Some(Root {
            path: cwd.to_owned(),
            bare: false,
        })
    }

    fn identity(&self, _: &Root) -> Identity {
        Identity::Unsure
    }
}

#[test]
fn an_identity_upstream_could_refine_is_not_answered() -> Fixture<()> {
    let upstream = Upstream::new()?;
    let store = upstream.store();
    let recorded = recorded_value(&recorded()?.1)?;
    let enrichment = Enrichment::new(Unsure)?;
    warm(&enrichment, &roots(&recorded)?)?;
    assert_eq!(answer(store, &enrichment), Err(Unanswered::Enrichment));
    Ok(())
}

#[test]
fn rows_rust_does_not_port_are_not_answered() {
    type Edit = fn(&Upstream);
    let cases: &[(&str, Edit)] = &[
        ("a pending runtime request", |upstream| {
            upstream
                .writer
                .execute(
                    "INSERT INTO orchestration_v2_projection_runtime_requests \
                     (runtime_request_id, thread_id, node_id, kind, status, created_at, payload_json) \
                     VALUES ('rq', 't-plain', 'n', 'approval', 'pending', '', '{}')",
                    [],
                )
                .unwrap();
        }),
        ("an issue upstream would refuse", |upstream| {
            upstream
                .edit_thread("t-plain", |thread| {
                    thread.insert("issues".to_owned(), serde_json::json!([{ "id": "1" }]));
                })
                .unwrap();
        }),
        ("a workflow run", |upstream| {
            upstream
                .edit_thread("t-plain", |thread| {
                    thread.insert("workflowRun".to_owned(), serde_json::json!({}));
                })
                .unwrap();
        }),
        ("a time not written by toISOString", |upstream| {
            upstream
                .edit_thread("t-plain", |thread| {
                    thread.insert(
                        "createdAt".to_owned(),
                        Value::String("2026-12-02T06:53:43Z".to_owned()),
                    );
                })
                .unwrap();
        }),
        ("a model upstream would refuse", |upstream| {
            upstream
                .edit_thread("t-plain", |thread| {
                    thread.insert(
                        "modelSelection".to_owned(),
                        serde_json::json!({ "instanceId": "codex", "model": "  " }),
                    );
                })
                .unwrap();
        }),
    ];
    for (case, edit) in cases {
        let upstream = Upstream::new().unwrap();
        edit(&upstream);
        let store = upstream.store();
        let enrichment = Enrichment::new(Unsure).unwrap();
        assert_eq!(answer(store, &enrichment), Err(Unanswered::Row), "{case}");
    }
}

/// The archived shells Rust answers, by thread id.
fn archived_shells(upstream: &Upstream) -> Fixture<HashMap<String, Value>> {
    let answer =
        answer(upstream.store(), &warmed()?).map_err(|why| format!("archived shell: {why:?}"))?;
    answer["threads"]
        .as_array()
        .ok_or("missing threads")?
        .iter()
        .map(|shell| {
            Ok((
                shell["id"].as_str().ok_or("missing ID")?.to_owned(),
                shell.clone(),
            ))
        })
        .collect()
}

#[test]
fn a_stored_float_is_read_back_as_upstream_wrote_it() -> Fixture<()> {
    // A number serde_json's fast parser reads one bit off, which would print other digits.
    let upstream = Upstream::new()?;
    upstream
        .edit_thread("t-plain", |thread| {
            thread.insert(
            "opens".to_owned(),
            json!({ "openedAt": 1_796_305_756_120_i64, "score": 9.308404358777079, "picks": [] }),
        );
        })
        .unwrap();
    let shells = archived_shells(&upstream)?;
    assert_eq!(
        shells["t-plain"]["opens"]["score"].to_string(),
        "9.308404358777079"
    );
    Ok(())
}

#[test]
fn linked_issues_go_out_in_their_schema() -> Fixture<()> {
    let upstream = Upstream::new()?;
    upstream
        .edit_thread("t-plain", |thread| {
            thread.insert(
                "issues".to_owned(),
                json!([{
                    "title": "Crash on launch",
                    "displayKey": "#12",
                    "linkedAt": "2026-12-01T09:00:00.000Z",
                    "source": "agent",
                    "url": "https://github.com/acme/app/issues/12",
                    "projectId": "p-main",
                    "key": "12",
                    "scope": "acme/app",
                    "host": "github.com",
                    "tracker": "github",
                    "unknown": true,
                }]),
            );
        })
        .unwrap();
    let shells = archived_shells(&upstream)?;
    assert_eq!(
        shells["t-plain"]["issues"].to_string(),
        json!([{
            "tracker": "github",
            "host": "github.com",
            "scope": "acme/app",
            "key": "12",
            "projectId": "p-main",
            "url": "https://github.com/acme/app/issues/12",
            "source": "agent",
            "linkedAt": "2026-12-01T09:00:00.000Z",
            "displayKey": "#12",
            "title": "Crash on launch",
        }])
        .to_string()
    );
    Ok(())
}

#[test]
fn background_work_left_after_a_settled_run_is_pending() -> Fixture<()> {
    let upstream = Upstream::new()?;
    let tasks = json!([
        { "kind": "monitor", "taskId": "watch", "description": "  Tail the log  ",
          "awaited": true, "runId": "r-done", "unknown": 1 },
        { "kind": "subagent", "taskId": "agent-1", "childThreadId": "t-child" },
        // A follow-up to the same child counts once.
        { "kind": "subagent", "taskId": "agent-2", "childThreadId": "t-child" },
        // A kind this build does not know is background work.
        { "kind": "future", "taskId": "later", "parentTaskId": "agent-1", "command": "x" },
    ]);
    // Only the active provider thread's work counts.
    for (provider_thread, tasks) in [
        ("pt-done-codex", tasks),
        (
            "pt-done-claude",
            json!([{ "kind": "command", "taskId": "elsewhere" }]),
        ),
    ] {
        upstream
            .writer
            .execute(
                "UPDATE orchestration_v2_projection_provider_threads \
                 SET payload_json = json_set(payload_json, '$.pendingBackgroundTasks', json(?1)) \
                 WHERE provider_thread_id = ?2",
                (tasks.to_string(), provider_thread),
            )
            .unwrap();
    }
    for (id, native_id, title) in [
        ("i-cmd", "cmd-1", Value::Null),
        ("i-watch", "watch", json!("Again")),
    ] {
        let item = json!({
            "id": id, "threadId": "t-run-done", "runId": "r-done", "nodeId": "node-r-done",
            "providerThreadId": null, "providerTurnId": null,
            "nativeItemRef": { "nativeId": native_id }, "parentItemId": null, "ordinal": 90,
            "status": "running", "title": title, "startedAt": "2026-12-01T09:10:00.123Z",
            "completedAt": null, "updatedAt": "2026-12-01T09:10:00.123Z",
            "type": "command_execution", "input": "  cargo test  ",
        });
        upstream
            .writer
            .execute(
                "INSERT INTO orchestration_v2_projection_turn_items \
                 (turn_item_id, thread_id, run_id, node_id, ordinal, type, status, updated_at, \
                  payload_json, inline_work_output) \
                 VALUES (?1, 't-run-done', 'r-done', 'node-r-done', 90, 'command_execution', \
                  'running', '2026-12-01T09:10:00.123Z', ?2, 0)",
                (id, item.to_string()),
            )
            .unwrap();
    }
    let shells = archived_shells(&upstream)?;
    assert_eq!(
        shells["t-run-done"]["pendingBackgroundTasks"].to_string(),
        json!([
            { "taskId": "watch", "description": "Tail the log", "runId": "r-done",
              "awaited": true, "kind": "monitor" },
            { "taskId": "agent-1", "kind": "subagent", "providerInstanceId": "codex",
              "childThreadId": "t-child" },
            { "taskId": "later", "parentTaskId": "agent-1", "kind": "background_task" },
            { "taskId": "cmd-1", "description": "cargo test", "kind": "command" },
        ])
        .to_string()
    );
    Ok(())
}

#[test]
fn rows_of_active_and_deleted_threads_do_not_matter() -> Fixture<()> {
    let upstream = Upstream::new()?;
    // An active thread waiting on the user is not in the archive, so Rust still answers.
    upstream
        .writer
        .execute(
            "INSERT INTO orchestration_v2_projection_runtime_requests \
             (runtime_request_id, thread_id, node_id, kind, status, created_at, payload_json) \
             VALUES ('rq', 't-active', 'n', 'approval', 'pending', '', '{}')",
            [],
        )
        .unwrap();
    let store = upstream.store();
    let expected = recorded_value(&recorded()?.1)?;
    let enrichment = Enrichment::new(Recorded::from(&expected)?)?;
    warm(&enrichment, &roots(&expected)?)?;
    assert_eq!(answer(store, &enrichment).unwrap(), expected);
    Ok(())
}

// ---- The shell stream ----

/// The recorded `subscribeShell` calls: each request with the chunks upstream sent up to its
/// completion marker.
fn recorded_streams() -> Fixture<Vec<(String, Vec<String>)>> {
    let path: PathBuf = [
        env!("CARGO_MANIFEST_DIR"),
        "../protocol/tests/fixtures/shadow-shell-stream.jsonl",
    ]
    .iter()
    .collect();
    let mut calls: Vec<(String, Vec<String>)> = Vec::new();
    for line in std::fs::read_to_string(path)?.lines() {
        let line: Value = serde_json::from_str(line)?;
        let frame = line["frame"]
            .as_str()
            .ok_or("missing frame field")?
            .to_owned();
        match line["dir"].as_str().ok_or("missing frame field")? {
            "client" => calls.push((frame, Vec::new())),
            _ => calls
                .last_mut()
                .ok_or("response before request")?
                .1
                .push(frame),
        }
    }
    Ok(calls)
}

/// An enrichment holding the identities upstream had when it recorded.
fn warmed() -> Fixture<Enrichment> {
    let recorded = recorded_value(&recorded()?.1)?;
    let enrichment = Enrichment::new(Recorded::from(&recorded)?)?;
    warm(&enrichment, &roots(&recorded)?)?;
    Ok(enrichment)
}

fn start(
    store: &Reader,
    enrichment: &Enrichment,
    payload: Value,
) -> Result<stream::Start, stream::Stop> {
    let input = stream::Input::read(&payload).ok_or(stream::Stop::Input)?;
    store
        .view(|snapshot| stream::start(snapshot, enrichment, &input))
        .map_err(|_| stream::Stop::Store)?
}

impl Upstream {
    /// Commits an application event, as upstream's event sink appends one.
    fn event(&self, kind: &str, stream_id: &str, event_type: &str, payload: Value) -> Fixture<i64> {
        self.writer
            .execute(
                "INSERT INTO orchestration_events (event_id, aggregate_kind, stream_id, \
                 stream_version, event_type, occurred_at, command_id, causation_event_id, \
                 correlation_id, actor_kind, payload_json, metadata_json, application_event_version) \
                 VALUES (lower(hex(randomblob(8))), ?1, ?2, \
                   (SELECT COALESCE(MAX(stream_version), 0) + 1 FROM orchestration_events \
                    WHERE aggregate_kind = ?1 AND stream_id = ?2), \
                   ?3, '2026-12-02T08:00:00.000Z', NULL, NULL, NULL, 'server', ?4, '{}', 2)",
                (kind, stream_id, event_type, payload.to_string()),
            )?;
        self.live.committed();
        Ok(self.writer.last_insert_rowid())
    }

    /// Renames a thread as upstream does: its row and its event in one commit. Committed apart,
    /// a stream could read the earlier event with the later row and then skip the later event as
    /// unchanged.
    fn rename(&self, id: &str, title: &str) -> Fixture<i64> {
        self.writer.execute_batch("BEGIN IMMEDIATE")?;
        self.edit_thread(id, |thread| {
            thread.insert("title".to_owned(), Value::String(title.to_owned()));
        })?;
        self.writer.execute(
            "UPDATE orchestration_v2_projection_threads SET title = ?1 WHERE thread_id = ?2",
            (title, id),
        )?;
        let sequence = self.event(
            "thread",
            id,
            "thread.metadata-updated",
            serde_json::json!({}),
        )?;
        self.writer.execute_batch("COMMIT")?;
        self.live.committed();
        Ok(sequence)
    }
}

#[test]
fn streams_the_shell_and_a_resume_as_upstream_sent_them() -> Fixture<()> {
    let upstream = Upstream::new()?;
    let store = upstream.store();
    let enrichment = warmed()?;
    let calls = recorded_streams()?;
    assert_eq!(calls.len(), 2);
    for (request, frames) in calls {
        let messages = envelope::read_frame(&request).unwrap();
        let id = messages[0].id.clone().unwrap();
        let payload: Value = serde_json::from_str(messages[0].payload.unwrap().get()).unwrap();
        let Ok(stream::Start::Items { chunks, .. }) = start(store, &enrichment, payload.clone())
        else {
            panic!("Rust answers {payload}");
        };
        let sent: Vec<String> = chunks
            .iter()
            .map(|chunk| envelope::chunk(&id, chunk))
            .collect();
        assert_eq!(sent, frames, "{payload}");
    }
    Ok(())
}

#[test]
fn each_committed_event_updates_its_aggregate() -> Fixture<()> {
    let upstream = Upstream::new()?;
    let store = upstream.store();
    let enrichment = warmed()?;
    let Ok(stream::Start::Items {
        cursor, subagents, ..
    }) = start(store, &enrichment, serde_json::json!({}))
    else {
        panic!("Rust answers the snapshot");
    };
    let mut follow = stream::Follow::new(cursor, subagents);
    let mut next = |now| {
        store
            .view(|snapshot| follow.next(snapshot, &enrichment, now))
            .unwrap()
            .unwrap()
            .0
    };
    let sent = Instant::now();

    let renamed = upstream.rename("t-active", "Renamed").unwrap();
    let archived = upstream
        .event(
            "thread",
            "t-plain",
            "thread.metadata-updated",
            serde_json::json!({}),
        )
        .unwrap();
    let deleted = upstream
        .event(
            "thread",
            "t-deleted",
            "thread.deleted",
            serde_json::json!({}),
        )
        .unwrap();
    let project = upstream
        .event(
            "project",
            "p-widgets",
            "project.meta-updated",
            serde_json::json!({}),
        )
        .unwrap();
    let gone = upstream
        .event(
            "project",
            "p-notes",
            "project.deleted",
            serde_json::json!({}),
        )
        .unwrap();
    let child = upstream
        .event(
            "thread",
            "t-child",
            "thread.created",
            serde_json::json!({ "lineage": { "relationshipToParent": "subagent" } }),
        )
        .unwrap();
    let items = next(sent);
    let summary: Vec<(String, i64, String)> = items
        .iter()
        .map(|item| {
            (
                item["kind"].as_str().unwrap().to_owned(),
                item["sequence"].as_i64().unwrap(),
                [
                    &item["thread"]["id"],
                    &item["threadId"],
                    &item["project"]["id"],
                    &item["projectId"],
                ]
                .into_iter()
                .find_map(Value::as_str)
                .unwrap()
                .to_owned(),
            )
        })
        .collect();
    let expect = |kind: &str, sequence, id: &str| (kind.to_owned(), sequence, id.to_owned());
    assert_eq!(
        summary,
        [
            expect("thread.updated", renamed, "t-active"),
            // Archived, deleted and never projected threads leave the active list.
            expect("thread.removed", archived, "t-plain"),
            expect("thread.removed", deleted, "t-deleted"),
            expect("project.updated", project, "p-widgets"),
            expect("project.removed", gone, "p-notes"),
            expect("thread.removed", child, "t-child"),
        ]
    );
    assert_eq!(items[0]["thread"]["title"], "Renamed");
    assert_eq!(items[0]["location"], "active");
    // The project carries the identity upstream resolved.
    assert!(items[3]["project"]["repositoryIdentity"].is_object());

    // A subagent's transcript stays off the shell, but a card it waits on does not.
    upstream
        .event("thread", "t-child", "node.updated", serde_json::json!({}))
        .unwrap();
    upstream
        .event(
            "thread",
            "t-child",
            "message.updated",
            serde_json::json!({}),
        )
        .unwrap();
    assert_eq!(next(sent), Vec::<Value>::new());
    let card = upstream
        .event(
            "thread",
            "t-child",
            "turn-item.updated",
            serde_json::json!({ "type": "secret_request" }),
        )
        .unwrap();
    assert_eq!(next(sent)[0]["sequence"], card);

    // An event that changes nothing the shell shows is not sent again within five seconds.
    let visit = || {
        let nothing = serde_json::json!({});
        upstream.event("thread", "t-active", "thread.visit-recorded", nothing)
    };
    let sent_again = sent + Duration::from_secs(5);
    visit().unwrap();
    let just_before = sent_again - Duration::from_nanos(1);
    assert_eq!(next(just_before), Vec::<Value>::new());
    let unchanged = visit().unwrap();
    assert_eq!(next(sent_again)[0]["sequence"], unchanged);
    // A change is sent at once.
    let changed = upstream.rename("t-active", "Again").unwrap();
    assert_eq!(next(sent_again)[0]["sequence"], changed);
    Ok(())
}

#[test]
fn a_cursor_upstream_could_not_replay_gets_a_snapshot() {
    let pruned = |upstream: &Upstream| {
        upstream
            .writer
            .execute(
                "INSERT INTO orchestration_v2_projection_metadata VALUES \
                 ('event-log-pruned-through', 1, 50, '')",
                [],
            )
            .unwrap();
    };
    let large = |upstream: &Upstream| {
        let text = "x".repeat(8 * 1024 * 1024);
        upstream
            .event(
                "project",
                "p-widgets",
                "project.meta-updated",
                serde_json::json!({ "x": text }),
            )
            .unwrap();
    };
    let far = |upstream: &Upstream| {
        upstream.writer.execute_batch("BEGIN").unwrap();
        for _ in 0..1_001 {
            upstream
                .event(
                    "project",
                    "p-widgets",
                    "project.meta-updated",
                    serde_json::json!({}),
                )
                .unwrap();
        }
        upstream.writer.execute_batch("COMMIT").unwrap();
    };
    type Edit = fn(&Upstream);
    let cases: [(&str, Edit, i64); 4] = [
        ("past the pruned history", pruned, 48),
        ("over the replay budget", large, 48),
        ("more than 1,000 events back", far, 48),
        ("ahead of the head", |_| {}, 1_000),
    ];
    for (case, edit, after) in cases {
        let upstream = Upstream::new().unwrap();
        edit(&upstream);
        let store = upstream.store();
        let enrichment = warmed().unwrap();
        let snapshot = start(
            store,
            &enrichment,
            serde_json::json!({ "afterSequence": after }),
        );
        let Ok(stream::Start::Items { chunks, .. }) = snapshot else {
            panic!("{case}: a snapshot");
        };
        assert_eq!(chunks[0][0]["kind"], "snapshot", "{case}");
        assert!(
            !chunks[0][0]["snapshot"]["threads"]
                .as_array()
                .unwrap()
                .is_empty(),
            "{case}"
        );
        let fallback = serde_json::json!({ "afterSequence": after, "httpSnapshotFallback": true });
        assert!(
            matches!(
                start(store, &enrichment, fallback),
                Ok(stream::Start::Required)
            ),
            "{case}"
        );
    }
    // Up to the head, a resume replays.
    let upstream = Upstream::new().unwrap();
    let store = upstream.store();
    let Ok(stream::Start::Items { chunks, .. }) = start(
        store,
        &warmed().unwrap(),
        serde_json::json!({ "afterSequence": 54 }),
    ) else {
        panic!("a resume");
    };
    assert!(
        chunks
            .iter()
            .flatten()
            .all(|item| item["snapshot"]["threads"] == serde_json::json!([]))
    );
}

#[test]
fn rows_rust_does_not_port_stop_the_stream() -> Fixture<()> {
    let upstream = Upstream::new()?;
    upstream
        .writer
        .execute(
            "INSERT INTO orchestration_v2_projection_runtime_requests \
             (runtime_request_id, thread_id, node_id, kind, status, created_at, payload_json) \
             VALUES ('rq', 't-active', 'n', 'approval', 'pending', '', '{}')",
            [],
        )
        .unwrap();
    let store = upstream.store();
    assert!(matches!(
        start(store, &warmed()?, serde_json::json!({})),
        Err(stream::Stop::Row(_))
    ));
    let enrichment = Enrichment::new(Unsure)?;
    warm(&enrichment, &roots(&recorded_value(&recorded()?.1)?)?).unwrap();
    let upstream = Upstream::new()?;
    assert!(matches!(
        start(upstream.store(), &enrichment, serde_json::json!({})),
        Err(stream::Stop::Enrichment)
    ));
    Ok(())
}

/// What the stream sent: chunks, its end, or that it stopped, after chunks or before.
#[derive(Debug, PartialEq)]
enum Sent {
    Chunk(Vec<Value>),
    Finish,
    Stop { streaming: bool },
}

struct Link(tokio::sync::mpsc::UnboundedSender<Sent>);

impl stream::Link for Link {
    async fn chunk(&self, values: Vec<Value>) {
        let _ = self.0.send(Sent::Chunk(values));
    }

    async fn finish(&self) {
        let _ = self.0.send(Sent::Finish);
    }

    async fn stop(&self, _why: stream::Stop, streaming: bool) {
        let _ = self.0.send(Sent::Stop { streaming });
    }
}

/// How long something the stream must send gets, which only stops a test that hangs.
const PATIENCE: Duration = Duration::from_secs(60);

async fn sent(received: &mut tokio::sync::mpsc::UnboundedReceiver<Sent>) -> Fixture<Sent> {
    tokio::time::timeout(PATIENCE, received.recv())
        .await?
        .ok_or_else(|| "stream closed before sending".into())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_waiting_client_gets_the_latest_shell_and_the_stream_stops_where_rust_cannot_answer()
-> Fixture<()> {
    let upstream = Upstream::new()?;
    let store = upstream.live.clone();
    let enrichment = tokio::task::spawn_blocking(warmed).await??;
    let (link, mut received) = tokio::sync::mpsc::unbounded_channel();
    let (acks, ack_received) = tokio::sync::mpsc::unbounded_channel();
    let payload =
        serde_json::json!({ "requestCompletionMarker": true, "knownProjectIdentities": "x" });
    tokio::spawn(stream::run(
        Link(link),
        ack_received,
        store,
        enrichment,
        payload,
    ));

    let Sent::Chunk(initial) = sent(&mut received).await? else {
        panic!("the snapshot first");
    };
    assert_eq!(initial[0]["kind"], "snapshot");
    acks.send(()).unwrap();
    assert_eq!(
        sent(&mut received).await?,
        Sent::Chunk(vec![serde_json::json!({ "kind": "synchronized" })])
    );
    acks.send(()).unwrap();

    let first = upstream.rename("t-active", "One").unwrap();
    let Sent::Chunk(update) = sent(&mut received).await? else {
        panic!("an update");
    };
    assert_eq!(update[0]["sequence"], first);
    // Unacknowledged, later changes of the same thread replace each other (the buffer's own
    // test checks that). Whether the stream read "Three" before the ack depends on how busy the
    // machine is, so the client may get "Two" first; either way each chunk holds the thread
    // once, and the last one holds "Three".
    upstream.rename("t-active", "Two").unwrap();
    let last = upstream.rename("t-active", "Three").unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    acks.send(()).unwrap();
    loop {
        let Sent::Chunk(latest) = sent(&mut received).await? else {
            panic!("the latest update");
        };
        assert_eq!(latest.len(), 1, "{latest:?}");
        acks.send(()).unwrap();
        if latest[0]["sequence"] == last {
            assert_eq!(latest[0]["thread"]["title"], "Three");
            break;
        }
        assert_eq!(latest[0]["thread"]["title"], "Two", "{latest:?}");
    }

    // A thread that now waits on the user holds a row Rust does not port: the stream stops.
    upstream
        .writer
        .execute(
            "INSERT INTO orchestration_v2_projection_runtime_requests \
             (runtime_request_id, thread_id, node_id, kind, status, created_at, payload_json) \
             VALUES ('rq', 't-active', 'n', 'approval', 'pending', '', '{}')",
            [],
        )
        .unwrap();
    upstream
        .event(
            "thread",
            "t-active",
            "thread.metadata-updated",
            serde_json::json!({}),
        )
        .unwrap();
    assert_eq!(sent(&mut received).await?, Sent::Stop { streaming: true });
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_resume_rust_cannot_replay_asks_for_the_http_snapshot_and_ends() -> Fixture<()> {
    let upstream = Upstream::new()?;
    let store = upstream.live.clone();
    let (link, mut received) = tokio::sync::mpsc::unbounded_channel();
    let (acks, ack_received) = tokio::sync::mpsc::unbounded_channel();
    let payload = serde_json::json!({ "afterSequence": 1_000, "httpSnapshotFallback": true });
    tokio::spawn(stream::run(
        Link(link),
        ack_received,
        store,
        Enrichment::new(Unsure)?,
        payload,
    ));
    assert_eq!(
        sent(&mut received).await?,
        Sent::Chunk(vec![serde_json::json!({ "kind": "snapshot-required" })])
    );
    acks.send(()).unwrap();
    assert_eq!(sent(&mut received).await?, Sent::Finish);

    // Trims Rust does not port stop the stream before it sends anything.
    let (link, mut received) = tokio::sync::mpsc::unbounded_channel();
    let (_acks, ack_received) = tokio::sync::mpsc::unbounded_channel();
    let store = upstream.live.clone();
    let payload = serde_json::json!({ "omitOlderSettled": true });
    tokio::spawn(stream::run(
        Link(link),
        ack_received,
        store,
        Enrichment::new(Unsure)?,
        payload,
    ));
    assert_eq!(sent(&mut received).await?, Sent::Stop { streaming: false });
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn interrupted_snapshot_tail_and_refresh_reads_stop_the_stream() -> Fixture<()> {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    #[derive(Clone)]
    struct Interrupted(Live, Arc<AtomicUsize>, usize);
    impl Source for Interrupted {
        fn view<T>(
            &self,
            read: impl FnOnce(&Snapshot<'_>) -> rusqlite::Result<T>,
        ) -> Result<T, tern_server_store::ReadError> {
            assert_ne!(
                self.1.fetch_add(1, Ordering::SeqCst),
                self.2,
                "interrupt shell reader"
            );
            self.0.view(read)
        }
    }
    impl stream::Feed for Interrupted {
        type Commits = tokio::sync::watch::Receiver<u64>;
        fn commits(&self) -> Self::Commits {
            self.0.commits()
        }
    }

    // The snapshot and first tail page are unconditional. A fresh lookup then
    // triggers the refresh read without any database commits.
    for interrupt in 0..=2 {
        let upstream = Upstream::new()?;
        let store = Interrupted(upstream.live.clone(), Arc::default(), interrupt);
        let enrichment = tokio::task::spawn_blocking(warmed).await??;
        let (link, mut received) = tokio::sync::mpsc::unbounded_channel();
        let (acks, ack_received) = tokio::sync::mpsc::unbounded_channel();
        let task = tokio::spawn(stream::run(
            Link(link),
            ack_received,
            store,
            enrichment.clone(),
            json!({}),
        ));
        if interrupt != 0 {
            assert!(matches!(sent(&mut received).await?, Sent::Chunk(_)));
            acks.send(()).unwrap();
            if interrupt == 2 {
                enrichment.get_available("/new-root");
            }
        }
        assert_eq!(
            sent(&mut received).await?,
            Sent::Stop {
                streaming: interrupt != 0
            }
        );
        task.await?;
    }
    Ok(())
}
