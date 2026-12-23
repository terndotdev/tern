//! Attaching, observing and sharing a terminal between viewers.

use super::*;

#[tokio::test]
async fn opens_writes_clears_reattaches_with_history_and_closes() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().join("work");
    std::fs::create_dir_all(&cwd).unwrap();
    let manager = manager_in(dir.path());

    let mut stream = manager
        .attach_stream(
            AttachInput {
                supports_snapshot_sequence_state: true,
                ..attach_input("t-1", "term-1", &cwd)
            },
            "viewer-1",
        )
        .await
        .unwrap();
    assert_eq!(stream.initial["type"], "snapshot");
    assert_eq!(stream.initial["snapshot"]["status"], "running");

    manager
        .write(
            write_input("t-1", "term-1", "echo hello-18d\r"),
            Some("viewer-1"),
        )
        .await
        .unwrap();

    let mut output = String::new();
    let deadline = Instant::now() + WAIT;
    while !output.contains("hello-18d") && Instant::now() < deadline {
        if let Ok(Some(ev)) =
            tokio::time::timeout(Duration::from_millis(500), stream.receiver.recv()).await
            && ev["type"] == "output"
            && let Some(data) = ev["data"].as_str()
        {
            output.push_str(data);
        }
    }
    assert!(output.contains("hello-18d"), "output was: {output:?}");
    drop(stream);

    // Reattach sees history.
    let stream2 = manager
        .attach_stream(
            AttachInput {
                supports_snapshot_sequence_state: true,
                ..attach_input("t-1", "term-1", &cwd)
            },
            "viewer-2",
        )
        .await
        .unwrap();
    assert!(
        stream2.initial["snapshot"]["history"]
            .as_str()
            .unwrap()
            .contains("hello-18d")
    );
    drop(stream2);

    manager
        .clear(ClearInput {
            thread_id: "t-1".into(),
            terminal_id: "term-1".into(),
        })
        .await
        .unwrap();

    manager
        .close(CloseInput {
            thread_id: "t-1".into(),
            terminal_id: Some("term-1".into()),
            delete_history: true,
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn attach_applies_smaller_shared_grid_from_second_viewer() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_path_buf();
    let manager = manager_in(dir.path());

    let _v1 = manager
        .attach_stream(
            AttachInput {
                cols: Some(120),
                rows: Some(40),
                ..attach_input("t-grid", "term-grid", &cwd)
            },
            "viewer-1",
        )
        .await
        .unwrap();
    assert_eq!(_v1.initial["snapshot"]["cols"], 120);
    assert_eq!(_v1.initial["snapshot"]["rows"], 40);

    let v2 = manager
        .attach_stream(
            AttachInput {
                cols: Some(72),
                rows: Some(22),
                ..attach_input("t-grid", "term-grid", &cwd)
            },
            "viewer-2",
        )
        .await
        .unwrap();
    assert_eq!(v2.initial["snapshot"]["cols"], 72);
    assert_eq!(v2.initial["snapshot"]["rows"], 22);

    drop(v2);
    drop(_v1);
    manager.shutdown().await;
}

#[test]
fn stream_filter_discards_pre_snapshot_resets_and_keeps_post_floor_events() {
    let mut floor = Some(5);
    let dup_output = TerminalEvent::Output {
        thread_id: "t-1".into(),
        terminal_id: "term-1".into(),
        sequence: 5,
        data: "old".into(),
    };
    assert!(!should_forward_stream_event(
        &dup_output,
        "t-1",
        "term-1",
        &mut floor
    ));

    let next_output = TerminalEvent::Output {
        thread_id: "t-1".into(),
        terminal_id: "term-1".into(),
        sequence: 6,
        data: "new".into(),
    };
    assert!(should_forward_stream_event(
        &next_output,
        "t-1",
        "term-1",
        &mut floor
    ));

    // After the session closes and restarts cleanly, a lower-sequence Started clears floor.
    let restarted = TerminalEvent::Started {
        thread_id: "t-1".into(),
        terminal_id: "term-1".into(),
        sequence: 1,
        snapshot: json!({}),
    };
    assert!(should_forward_stream_event(
        &restarted, "t-1", "term-1", &mut floor
    ));
    assert_eq!(floor, None);
}

#[test]
fn retain_preserves_existing_snapshot_sequence_state_for_long_unfinished_control() {
    let pending = format!("\x1b]0;{}", "x".repeat(5_000));
    let snap = crate::sanitize::snapshot_history("prefix", &pending, true);
    assert!(snap.sequence_state.is_some());
    let wire = json!({
        "history": snap.history,
        "historySequenceState": snap.sequence_state,
    });
    let retained = apply_attach_snapshot_retention(wire, Some(3), true);
    assert_eq!(retained["history"], "fix");
    assert_eq!(retained["historySequenceState"], json!(snap.sequence_state));
}

#[tokio::test]
async fn attach_guard_releases_viewer_and_restores_grid_on_drop() {
    let dir = tempfile::tempdir().unwrap();
    let manager = manager_in(dir.path());
    let v1 = manager
        .attach_stream(
            AttachInput {
                cols: Some(120),
                rows: Some(40),
                ..attach_input("t-cancel", "term-cancel", dir.path())
            },
            "viewer-1",
        )
        .await
        .unwrap();

    let key = SessionKey::new("t-cancel", "term-cancel");
    let viewer_key = key.viewer_key();
    manager.retain_viewer(&viewer_key, "viewer-2", Some(Grid { cols: 40, rows: 12 }));
    let (sub_id, _rx) = manager.register_raw_subscriber();
    let guard = AttachGuard {
        manager: manager.clone(),
        sub_id,
        viewer_key: viewer_key.clone(),
        viewer_id: "viewer-2".into(),
        thread_id: "t-cancel".into(),
        terminal_id: "term-cancel".into(),
        armed: true,
    };
    assert_eq!(
        manager.shared_grid(&viewer_key),
        Some(Grid { cols: 40, rows: 12 })
    );
    drop(guard);
    assert_eq!(
        manager.shared_grid(&viewer_key),
        Some(Grid {
            cols: 120,
            rows: 40
        })
    );
    assert!(!manager.subscribers.lock_unpoisoned().contains_key(&sub_id));
    drop(v1);
    manager.shutdown().await;
}

#[tokio::test]
async fn attach_cancellation_mid_startup_completes_for_reconnect() {
    let dir = tempfile::tempdir().unwrap();
    let manager = manager_in(dir.path());
    // A shell may have started before this sees it starting. It takes another terminal then.
    let mut terminals = (0..50).map(|number| format!("term-{number}"));
    let terminal = loop {
        let terminal = terminals
            .next()
            .expect("an attach is cancelled before its shell has started");
        let attach = manager.attach_stream(
            AttachInput {
                restart_if_not_running: true,
                supports_snapshot_sequence_state: true,
                ..attach_input("t-cancel-start", &terminal, dir.path())
            },
            "viewer-1",
        );
        let key = SessionKey::new("t-cancel-start", &terminal);
        let starting = async {
            loop {
                let status = {
                    let sessions = manager.sessions.lock_unpoisoned();
                    sessions.get(&key).map(|session| session.status)
                };
                if status == Some(SessionStatus::Starting) {
                    break;
                }
                tokio::task::yield_now().await;
            }
        };
        let cancelled = tokio::select! {
            attached = tokio::time::timeout(WAIT, attach) => {
                attached.unwrap().unwrap();
                false
            }
            () = starting => true,
        };
        if cancelled {
            break terminal;
        }
    };

    // Reconnect with `resume: true`: background startup must have completed with a live PTY.
    let mut resumed = tokio::time::timeout(
        WAIT,
        manager.attach_stream(
            AttachInput {
                restart_if_not_running: true,
                resume: true,
                supports_snapshot_sequence_state: true,
                ..attach_input("t-cancel-start", &terminal, dir.path())
            },
            "viewer-2",
        ),
    )
    .await
    .expect("startup must release the thread lock")
    .unwrap();
    assert_eq!(resumed.initial["snapshot"]["status"], "running");
    assert!(resumed.initial["snapshot"]["pid"].as_u64().is_some());

    manager
        .write(
            write_input("t-cancel-start", &terminal, "echo recovered-after-cancel\r"),
            None,
        )
        .await
        .unwrap();

    tokio::time::timeout(WAIT, async {
        let mut seen = String::new();
        while let Some(ev) = resumed.receiver.recv().await {
            if ev["type"] == "output"
                && let Some(data) = ev["data"].as_str()
            {
                seen.push_str(data);
                if seen.contains("recovered-after-cancel") {
                    break;
                }
            }
        }
        assert!(seen.contains("recovered-after-cancel"));
    })
    .await
    .unwrap();
    manager.shutdown().await;
}
