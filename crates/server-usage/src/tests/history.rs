//! Fake own-mode history and rollouts. No provider, live database or online prices.
use super::*;
use rusqlite::Connection;

fn history(root: &Path) -> Connection {
    let db = Connection::open(root.join("statev2.sqlite")).unwrap();
    db.execute_batch(
        "
        CREATE TABLE orchestration_v2_projection_provider_turns(
            thread_id, provider_thread_id, run_attempt_id, payload_json);
        CREATE TABLE orchestration_v2_projection_run_attempts(
            thread_id, provider_thread_id, attempt_id, run_id, payload_json);
        CREATE TABLE orchestration_events(
            sequence INTEGER PRIMARY KEY, aggregate_kind, application_event_version,
            stream_id, event_type, payload_json);
    ",
    )
    .unwrap();
    db
}

fn running(db: &Connection, id: &str, selection: Value) {
    let run = json!({"id":id, "activeAttemptId":id, "status":"running","modelSelection":selection});
    db.execute(
        "INSERT INTO orchestration_events VALUES(NULL,'thread',2,?1,'run.updated',?2)",
        [id, &run.to_string()],
    )
    .unwrap();
}

fn seed(db: &Connection, id: &str, options: Value) {
    let turn = json!({"nativeTurnRef":{"driver":"codex","nativeId":id}});
    db.execute(
        "INSERT INTO orchestration_v2_projection_provider_turns VALUES(?1,?1,?1,?2)",
        [id, &turn.to_string()],
    )
    .unwrap();
    db.execute(
        "INSERT INTO orchestration_v2_projection_run_attempts VALUES(?1,?1,?1,?1,?2)",
        [id, r#"{"nativeThreadId":"session"}"#],
    )
    .unwrap();
    running(
        db,
        id,
        json!({"instanceId":"codex","model":"example","options":options}),
    );
}

fn meta() -> Value {
    let mut meta = codex_meta("session");
    meta["payload"]["model_provider"] = json!("openai");
    meta
}

fn turn(id: &str) -> Value {
    let mut context = codex_turn("example");
    context["payload"]["turn_id"] = json!(id);
    context
}

fn request(id: &str, tokens: u64) -> Value {
    json!({"type":"token_usage_record","timestamp":"2026-12-10T01:00:00Z",
        "payload":{"response_id":id,"usage":{"input_tokens":0,"output_tokens":tokens}}})
}

async fn read(usage: &Usage, root: &Path) -> UsageBucket {
    let prices = Snapshot::synthetic(json!({"example":{
        "input_cost_per_token":0,"output_cost_per_token":1,
        "input_cost_per_token_priority":0,"output_cost_per_token_priority":2,
        "input_cost_per_token_ultrafast":0,"output_cost_per_token_ultrafast":6
    }}));
    let summary = usage
        .summary_offline_in_with_prices(
            input("2026-12-10", "2026-12-10"),
            folders(&[(Format::Codex, root)]),
            root,
            prices,
        )
        .await
        .unwrap();
    assert_eq!(summary.buckets.len(), 1);
    summary.buckets.into_iter().next().unwrap()
}

#[tokio::test]
async fn repairs_unchanged_rollouts_and_keeps_prices_through_restart_and_growth() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let plain = root.join("a.jsonl");
    write_lines(&plain, &[meta(), turn("fast"), request("one", 1)]);
    append(&plain, &request("two", 2).to_string());
    let archive = root.join("b.jsonl.zst");
    let data = format!("{}\n{}\n{}\n", meta(), turn("ultra"), request("three", 4));
    std::fs::write(&archive, zstd::encode_all(data.as_bytes(), 1).unwrap()).unwrap();
    let usage = Usage::new("test".into());
    assert_eq!(read(&usage, root).await.cost_usd, 7.);
    assert!(!root.join("statev2.sqlite").exists());
    let db = history(root);
    seed(
        &db,
        "fast",
        json!([{"id":"serviceTier","value":"priority"}]),
    );
    running(
        &db,
        "fast",
        json!({"instanceId":"codex","model":"example","options":{"serviceTier":"ultrafast"}}),
    );
    seed(&db, "ultra", json!({"serviceTier":"ultrafast"}));
    db.execute_batch("ALTER TABLE orchestration_events RENAME TO unavailable")
        .unwrap();
    assert_eq!(read(&usage, root).await.cost_usd, 7.);
    let usage = Usage::new("test".into());
    db.execute_batch("ALTER TABLE unavailable RENAME TO orchestration_events")
        .unwrap();
    let repaired = read(&usage, root).await;
    assert_eq!(repaired.cost_usd, 30.);
    assert_eq!(repaired.speed_premium_usd, Some(23.));
    assert_eq!(repaired.fast_cost_usd, Some(6.));
    db.execute_batch("DROP TABLE orchestration_events").unwrap();
    let usage = Usage::new("test".into());
    assert_eq!(read(&usage, root).await.cost_usd, 30.);
    append(&plain, "\n");
    std::fs::write(
        &archive,
        zstd::encode_all(format!("{data}\n").as_bytes(), 1).unwrap(),
    )
    .unwrap();
    assert_eq!(read(&usage, root).await.cost_usd, 30.);

    // A replacement with a different request timestamp must not inherit the old price.
    let replacement = data.replace("01:00:00Z", "01:00:01.123Z");
    std::fs::write(
        &archive,
        zstd::encode_all(replacement.as_bytes(), 1).unwrap(),
    )
    .unwrap();
    assert_eq!(read(&usage, root).await.cost_usd, 10.);
}

#[tokio::test]
async fn uses_the_request_time_and_turn_before_native_settings_take_over() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let db = history(root);
    seed(&db, "early", json!([{"id":"fastMode","value":true}]));
    seed(&db, "later", json!({"serviceTier":"ultrafast"}));
    let mut pending = request("pending", 1);
    pending["payload"]["response_id"] = Value::Null;
    let mut late = request("late", 2);
    late["timestamp"] = json!("2026-12-10T15:00:00Z"); // Midnight in Seoul.
    let tier = |tier: Value| {
        json!({"type":"event_msg","payload":{
        "type":"thread_settings_applied","thread_settings":{"service_tier":tier}}})
    };
    let path = root.join("session.jsonl");
    write_lines(
        &path,
        &[
            meta(),
            turn("early"),
            pending,
            turn("later"),
            tier(Value::Null),
            late,
            request("standard", 3),
            tier(json!("priority")),
            request("fast", 4),
            tier(json!("ultrafast")),
            request("ultra", 5),
        ],
    );
    let first = read(&Usage::new("test".into()), root).await;
    assert_eq!((first.records, first.totals.output_tokens), (4, 13));
    assert_eq!(first.fast_cost_usd, Some(10.));
    assert_eq!(first.ultrafast_cost_usd, Some(30.));
    assert_eq!(first.cost_usd, 43.);
    append(
        &path,
        &format!(
            "{}\n{}\n{}\n",
            turn("early"),
            tier(json!("default")),
            request("reset", 6)
        ),
    );
    let next = read(&Usage::new("test".into()), root).await;
    assert_eq!(next.cost_usd, 49.);
    assert_eq!(next.speed_premium_usd, first.speed_premium_usd);
}

#[tokio::test]
async fn rejects_ambiguous_mismatched_or_invalid_selections_without_using_later_events() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let db = history(root);
    let mut lines = vec![meta()];
    for id in [
        "duplicate",
        "session",
        "model",
        "missing",
        "malformed",
        "unknown",
        "explicit",
    ] {
        seed(&db, id, json!({"serviceTier":"fast"}));
        lines.extend([turn(id), request(id, 1)]);
    }
    db.execute_batch(r#"
        INSERT INTO orchestration_v2_projection_provider_turns
            SELECT thread_id,provider_thread_id,'missing',payload_json
            FROM orchestration_v2_projection_provider_turns WHERE thread_id='duplicate';
        UPDATE orchestration_v2_projection_run_attempts
            SET payload_json='{"nativeThreadId":"other"}' WHERE thread_id='session';
        UPDATE orchestration_events SET payload_json=json_set(payload_json,'$.modelSelection.model','other')
            WHERE stream_id='model';
        UPDATE orchestration_events SET payload_json=json_remove(payload_json,'$.modelSelection')
            WHERE stream_id='missing';
        UPDATE orchestration_events SET payload_json=json_set(payload_json,'$.modelSelection.options.serviceTier',json('true'))
            WHERE stream_id='malformed';
        UPDATE orchestration_events SET payload_json=json_set(payload_json,'$.modelSelection.options.serviceTier','unknown')
            WHERE stream_id='unknown';
        UPDATE orchestration_events SET payload_json=json_set(payload_json,'$.modelSelection.options',
            json('{"serviceTier":"standard","fastMode":true}')) WHERE stream_id='explicit';
    "#).unwrap();
    running(
        &db,
        "missing",
        json!({"instanceId":"codex","model":"example","options":{"fastMode":true}}),
    );
    write_lines(&root.join("session.jsonl"), &lines);
    let result = read(&Usage::new("test".into()), root).await;
    assert_eq!((result.records, result.cost_usd), (7, 7.));
    assert_eq!(result.fast_cost_usd, None);
}

#[tokio::test]
async fn only_the_first_openai_meta_and_a_context_with_its_own_model_can_resolve_snapshots() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let db = history(root);
    seed(&db, "first", json!({"serviceTier":"fast"}));
    let count = |n| codex_count("2026-12-10T02:00:00Z", [0, 0, n, 0], [0, 0, n, 0]);
    let mut incomplete = turn("first");
    incomplete["payload"]["model"] = Value::Null;
    write_lines(
        &root.join("a.jsonl"),
        &[meta(), turn("first"), count(1), incomplete, count(2)],
    );
    write_lines(
        &root.join("b.jsonl"),
        &[codex_meta("session"), meta(), turn("first"), count(3)],
    );
    let result = read(&Usage::new("test".into()), root).await;
    assert_eq!(result.records, 3);
    assert_eq!(result.fast_cost_usd, Some(2.));
    assert_eq!(result.cost_usd, 7.);
}
