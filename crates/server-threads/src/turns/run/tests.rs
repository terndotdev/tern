use super::*;
use serde_json::json;

#[tokio::test]
async fn interrupted_run_control_rolls_back_before_rejecting_poisoned_state() {
    let dir = tempfile::tempdir().unwrap();
    let db = Arc::new(crate::db::Database::open(dir.path()).unwrap());
    db.write::<_, rusqlite::Error>(|tx| {
        tx.execute_batch("CREATE TABLE control_probe (value INTEGER)")
    })
    .unwrap();
    let turns = Turns::new(
        db.clone(),
        crate::settings::Settings::open(dir.path().join("settings.json")),
        Arc::default(),
    );
    let run = Arc::new(Run {
        thread_id: "thread".into(),
        run: Map::from_iter([("id".into(), json!("run"))]),
        attempt: Map::from_iter([
            ("id".into(), json!("attempt")),
            ("providerTurnId".into(), Value::Null),
        ]),
        root_node: Map::from_iter([("id".into(), json!("root"))]),
        scope_id: "scope".into(),
        provider_thread_id: "provider-thread".into(),
        provider_thread: Map::new(),
        instance_id: "fixture".into(),
        session_id: "session".into(),
        delegated: false,
        related_threads: Vec::new(),
        related_provider_threads: Vec::new(),
    });
    let state = Arc::new(Mutex::new(initial_state(&run, "codex", Mode::Turn)));
    let result = control(&turns, &run, &state, |tx, _, _, state| {
        tx.execute("INSERT INTO control_probe VALUES (1)", [])?;
        state.finalized = true;
        panic!("synthetic interruption after the run write");
    })
    .await;
    assert!(result.is_err());
    let rejected = control(&turns, &run, &state, |_, _, _, _| {
        panic!("poisoned run state must not reach another write");
    })
    .await
    .unwrap_err();
    assert!(rejected.contains("provider run state is poisoned"));
    let stored: i64 = db
        .read::<_, rusqlite::Error>(|tx| {
            tx.query_row("SELECT COUNT(*) FROM control_probe", [], |row| row.get(0))
        })
        .unwrap();
    assert_eq!(stored, 0);
}
