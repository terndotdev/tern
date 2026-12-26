use super::*;
use serde_json::json;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

struct Fake {
    ac: Result<bool, &'static str>,
    supported: bool,
    service_restarted: bool,
    held: Arc<AtomicBool>,
    events: UnboundedSender<bool>,
}

struct Request(Arc<AtomicBool>, UnboundedSender<bool>);

impl Drop for Request {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
        let _ = self.1.send(false);
    }
}

impl Power for Fake {
    type Request = Request;

    async fn plugged_in(&self) -> Result<bool, &'static str> {
        self.ac
    }

    async fn acquire(&self) -> Result<Request, &'static str> {
        if !self.supported {
            return Err("unavailable");
        }
        assert!(!self.held.swap(true, Ordering::SeqCst));
        let _ = self.events.send(true);
        Ok(Request(self.held.clone(), self.events.clone()))
    }

    fn valid(&self, _request: &mut Request) -> bool {
        !self.service_restarted
    }
}

fn fake(events: UnboundedSender<bool>) -> Fake {
    Fake {
        ac: Ok(true),
        supported: true,
        service_restarted: false,
        held: Arc::default(),
        events,
    }
}

#[tokio::test]
async fn a_power_service_restart_replaces_the_request_while_work_continues() {
    let (tx, mut events) = unbounded_channel();
    let mut policy = Policy {
        power: fake(tx),
        request: None,
        warning: None,
    };
    policy.update(PreventSleep::Always, true).await;
    assert!(events.try_recv().unwrap());
    policy.power.service_restarted = true;
    policy.update(PreventSleep::Always, true).await;
    assert!(!events.try_recv().unwrap());
    assert!(events.try_recv().unwrap());
    policy.power.service_restarted = false;
    policy.update(PreventSleep::Always, true).await;
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn only_active_work_can_hold_one_request_and_unknown_power_is_not_ac() {
    use PreventSleep::*;
    let (tx, mut events) = unbounded_channel();
    let mut policy = Policy {
        power: fake(tx),
        request: None,
        warning: None,
    };
    for mode in [Off, PluggedIn, Always] {
        policy.update(mode, false).await;
        assert!(events.try_recv().is_err());
    }
    policy.update(PluggedIn, true).await;
    policy.update(PluggedIn, true).await;
    policy.update(Always, true).await;
    assert!(events.try_recv().unwrap());
    assert!(events.try_recv().is_err());
    policy.power.ac = Ok(false);
    policy.update(PluggedIn, true).await;
    assert!(!events.try_recv().unwrap());
    policy.update(Always, true).await;
    assert!(events.try_recv().unwrap());
    policy.update(Off, true).await;
    assert!(!events.try_recv().unwrap());
    policy.power.ac = Ok(true);
    policy.update(PluggedIn, true).await;
    assert!(events.try_recv().unwrap());
    policy.power.ac = Err("unknown");
    policy.update(PluggedIn, true).await;
    assert!(!events.try_recv().unwrap());
    assert_eq!(policy.warning, Some("unknown"));
    policy.power.supported = false;
    policy.update(Always, true).await;
    assert_eq!(policy.warning, Some("unavailable"));
    assert!(events.try_recv().is_err());
    policy.power.supported = true;
    policy.update(Always, true).await;
    assert_eq!(policy.warning, None);
    assert!(events.try_recv().unwrap());
    policy.update(Always, false).await;
    assert!(!events.try_recv().unwrap());
}

fn write(db: &Database, sql: &str) -> rusqlite::Result<()> {
    db.write(|tx| tx.execute_batch(sql))
}

const RUN: &str = "INSERT INTO orchestration_v2_projection_runs
    (run_id,thread_id,ordinal,provider,status,requested_at,payload_json)
    VALUES ('a','web',1,'fake','running','now','{}')";
const APPROVAL: &str = "INSERT INTO orchestration_v2_projection_nodes
    (node_id,thread_id,run_id,parent_node_id,root_node_id,kind,status,payload_json)
    VALUES ('ask','web','a','build','root','approval_request','waiting','{}');
    INSERT INTO orchestration_v2_projection_runtime_requests
    (runtime_request_id,thread_id,node_id,kind,status,created_at,payload_json)
    VALUES ('q','web','ask','approval','pending','now','{}')";
const BUILD: &str = "INSERT INTO orchestration_v2_projection_turn_items
    (turn_item_id,thread_id,run_id,node_id,ordinal,type,status,updated_at,payload_json)
    VALUES ('cmd','web','a','build',1,'command_execution','running','now','{}')";

#[test]
fn overlap_approval_background_and_terminal_states_use_the_committed_projection() {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::open(dir.path()).unwrap();
    let step = |sql, expected| {
        write(&db, sql).unwrap();
        assert_eq!(db.snapshot(activity::working).unwrap(), expected, "{sql}");
    };
    step(RUN, true);
    step(BUILD, true);
    step(APPROVAL, false);
    step(
        "INSERT INTO orchestration_v2_projection_runs
        (run_id,thread_id,ordinal,provider,status,requested_at,payload_json)
        VALUES ('b','other',1,'fake','starting','now','{}')",
        true,
    );
    step(
        "UPDATE orchestration_v2_projection_runs SET status='failed' WHERE run_id='b'",
        false,
    );
    step(
        "UPDATE orchestration_v2_projection_runtime_requests SET status='resolved'",
        true,
    );
    step(
        "UPDATE orchestration_v2_projection_runs SET status='completed' WHERE run_id='a'",
        true,
    );
    step(
        "UPDATE orchestration_v2_projection_turn_items SET status='completed'",
        false,
    );
    step("UPDATE orchestration_v2_projection_runs SET status='running' WHERE run_id='a';
        UPDATE orchestration_v2_projection_runtime_requests SET status='pending', kind='user_input'", false);
    step(
        r#"UPDATE orchestration_v2_projection_runtime_requests SET payload_json='{"responseCapability":{"type":"message"}}'"#,
        true,
    );
    step(
        "UPDATE orchestration_v2_projection_runs SET status='cancelled'",
        false,
    );
    step(
        r#"INSERT INTO orchestration_v2_projection_provider_threads
        (provider_thread_id,thread_id,provider,status,updated_at,payload_json)
        VALUES ('p','web','fake','idle','now','{"pendingBackgroundTasks":[{"taskId":"test","kind":"command"}]}')"#,
        true,
    );
    step(
        r#"UPDATE orchestration_v2_projection_provider_threads SET payload_json='{"pendingBackgroundTasks":[{"kind":"monitor"}]}'"#,
        false,
    );
    step(
        "UPDATE orchestration_v2_projection_runs SET status='waiting'",
        false,
    );
    step(
        "UPDATE orchestration_v2_projection_runs SET status='queued'",
        false,
    );
}

#[tokio::test]
async fn server_follows_work_and_setting_changes_without_any_client_and_releases_on_shutdown() {
    let dir = tempfile::tempdir().unwrap();
    let db = Arc::new(Database::open(dir.path()).unwrap());
    let settings = Settings::open(dir.path().join("settings.json"));
    let (tx, mut events) = unbounded_channel();
    let task = tokio::spawn(monitor(db.clone(), settings.clone(), fake(tx)));
    let mut next = async |expected| {
        assert_eq!(
            timeout(Duration::from_secs(5), events.recv())
                .await
                .unwrap(),
            Some(expected)
        );
    };
    write(&db, RUN).unwrap();
    next(true).await;
    write(&db, APPROVAL).unwrap();
    next(false).await;
    write(
        &db,
        "UPDATE orchestration_v2_projection_runtime_requests SET status='resolved'",
    )
    .unwrap();
    next(true).await;
    settings
        .update(&json!({"patch":{"preventSleep":"off"}}))
        .await
        .unwrap();
    next(false).await;
    settings
        .update(&json!({"patch":{"preventSleep":"always"}}))
        .await
        .unwrap();
    next(true).await;
    write(
        &db,
        "UPDATE orchestration_v2_projection_runs SET status='cancelled'",
    )
    .unwrap();
    next(false).await;
    write(
        &db,
        "UPDATE orchestration_v2_projection_runs SET status='preparing'",
    )
    .unwrap();
    next(true).await;
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    next(false).await;
}
