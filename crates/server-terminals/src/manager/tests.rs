use std::time::{Duration, Instant};

use serde_json::json;
use tokio::sync::oneshot;

use crate::viewers::Grid;

use super::attach::{AttachGuard, apply_attach_snapshot_retention};
use super::streams::should_forward_stream_event;
use super::*;

#[tokio::test]
async fn opens_writes_clears_reattaches_with_history_and_closes() {
    let dir = tempfile::tempdir().unwrap();
    let logs = dir.path().join("logs");
    let cwd = dir.path().join("work");
    std::fs::create_dir_all(&cwd).unwrap();
    let ports = PortDiscovery::new();
    let manager = TerminalManager::new(&logs, None, ports).unwrap();

    let mut stream = manager
        .attach_stream(
            AttachInput {
                thread_id: "t-1".into(),
                terminal_id: "term-1".into(),
                cwd: Some(cwd.to_string_lossy().into_owned()),
                worktree_path: None,
                cols: Some(80),
                rows: Some(24),
                env: None,
                provider_instance_id: None,
                stop_on_settle: None,
                restart_if_not_running: false,
                resume: false,
                max_history_bytes: None,
                supports_snapshot_sequence_state: true,
            },
            "viewer-1",
        )
        .await
        .unwrap();
    assert_eq!(stream.initial["type"], "snapshot");
    assert_eq!(stream.initial["snapshot"]["status"], "running");

    manager
        .write(
            WriteInput {
                thread_id: "t-1".into(),
                terminal_id: "term-1".into(),
                data: "echo hello-18d\r".into(),
                bracketed_paste: None,
                plain_write: None,
                binary: false,
                reply: false,
                expected_pid: None,
            },
            Some("viewer-1"),
        )
        .await
        .unwrap();

    let mut output = String::new();
    let deadline = Instant::now() + Duration::from_secs(5);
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
                thread_id: "t-1".into(),
                terminal_id: "term-1".into(),
                cwd: Some(cwd.to_string_lossy().into_owned()),
                worktree_path: None,
                cols: Some(80),
                rows: Some(24),
                env: None,
                provider_instance_id: None,
                stop_on_settle: None,
                restart_if_not_running: false,
                resume: false,
                max_history_bytes: None,
                supports_snapshot_sequence_state: true,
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
    let ports = PortDiscovery::new();
    let manager = TerminalManager::new(dir.path().join("logs"), None, ports).unwrap();

    let _v1 = manager
        .attach_stream(
            AttachInput {
                thread_id: "t-grid".into(),
                terminal_id: "term-grid".into(),
                cwd: Some(cwd.to_string_lossy().into_owned()),
                worktree_path: None,
                cols: Some(120),
                rows: Some(40),
                env: None,
                provider_instance_id: None,
                stop_on_settle: None,
                restart_if_not_running: false,
                resume: false,
                max_history_bytes: None,
                supports_snapshot_sequence_state: false,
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
                thread_id: "t-grid".into(),
                terminal_id: "term-grid".into(),
                cwd: Some(cwd.to_string_lossy().into_owned()),
                worktree_path: None,
                cols: Some(72),
                rows: Some(22),
                env: None,
                provider_instance_id: None,
                stop_on_settle: None,
                restart_if_not_running: false,
                resume: false,
                max_history_bytes: None,
                supports_snapshot_sequence_state: false,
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

#[tokio::test]
async fn shutdown_flushes_unpersisted_exited_and_running_history() {
    let dir = tempfile::tempdir().unwrap();
    let logs = dir.path().join("logs");
    let cwd = dir.path().to_path_buf();

    {
        let manager = TerminalManager::new(logs.clone(), None, PortDiscovery::new()).unwrap();
        let mut stream = manager
            .attach_stream(
                AttachInput {
                    thread_id: "t-shut".into(),
                    terminal_id: "term-shut".into(),
                    cwd: Some(cwd.to_string_lossy().into_owned()),
                    worktree_path: None,
                    cols: Some(80),
                    rows: Some(24),
                    env: None,
                    provider_instance_id: None,
                    stop_on_settle: None,
                    restart_if_not_running: false,
                    resume: false,
                    max_history_bytes: None,
                    supports_snapshot_sequence_state: false,
                },
                "viewer-1",
            )
            .await
            .unwrap();

        manager
            .write(
                WriteInput {
                    thread_id: "t-shut".into(),
                    terminal_id: "term-shut".into(),
                    data: "printf 'SHUTDOWN_FLUSH_OK\\n'; exit 0\n".into(),
                    binary: false,
                    reply: false,
                    expected_pid: None,
                    bracketed_paste: None,
                    plain_write: None,
                },
                None,
            )
            .await
            .unwrap();

        let deadline = Instant::now() + Duration::from_secs(5);
        let mut exited = false;
        while !exited && Instant::now() < deadline {
            if let Ok(Some(ev)) =
                tokio::time::timeout(Duration::from_millis(500), stream.receiver.recv()).await
                && ev["type"] == "exited"
            {
                exited = true;
            }
        }
        assert!(exited, "expected exited event before shutdown");
        drop(stream);
        // Shutdown immediately inside the 250ms persist debounce window.
        manager.shutdown().await;
    }

    let manager2 = TerminalManager::new(logs, None, PortDiscovery::new()).unwrap();
    let snap = manager2
        .open(OpenInput {
            thread_id: "t-shut".into(),
            terminal_id: "term-shut".into(),
            cwd: cwd.to_string_lossy().into_owned(),
            worktree_path: None,
            cols: Some(80),
            rows: Some(24),
            env: None,
            provider_instance_id: None,
            stop_on_settle: false,
        })
        .await
        .unwrap();
    assert!(
        snap["history"]
            .as_str()
            .unwrap_or_default()
            .contains("SHUTDOWN_FLUSH_OK"),
        "persisted history after shutdown was: {:?}",
        snap["history"]
    );
    manager2.shutdown().await;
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

#[tokio::test]
async fn wait_active_paste_wakes_even_if_paste_finishes_right_after_unlock() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_path_buf();
    let manager =
        TerminalManager::new(dir.path().join("logs"), None, PortDiscovery::new()).unwrap();

    let snap = manager
        .open(OpenInput {
            thread_id: "t-paste".into(),
            terminal_id: "term-paste".into(),
            cwd: cwd.to_string_lossy().into_owned(),
            worktree_path: None,
            cols: Some(80),
            rows: Some(24),
            env: None,
            provider_instance_id: None,
            stop_on_settle: false,
        })
        .await
        .unwrap();
    assert_eq!(snap["status"], "running");

    // Start a split write from viewer-1.
    manager
        .write(
            WriteInput {
                thread_id: "t-paste".into(),
                terminal_id: "term-paste".into(),
                data: "one ".into(),
                binary: false,
                reply: false,
                expected_pid: None,
                bracketed_paste: None,
                plain_write: Some(WritePhase::Start),
            },
            Some("viewer-1"),
        )
        .await
        .unwrap();

    // Launch a concurrent normal write that blocks in `wait_active_paste`, then end the paste.
    let waiter_mgr = manager.clone();
    let waiter = tokio::spawn(async move {
        waiter_mgr
            .write(
                WriteInput {
                    thread_id: "t-paste".into(),
                    terminal_id: "term-paste".into(),
                    data: "queued".into(),
                    binary: false,
                    reply: false,
                    expected_pid: None,
                    bracketed_paste: None,
                    plain_write: None,
                },
                None,
            )
            .await
    });
    tokio::task::yield_now().await;

    manager
        .write(
            WriteInput {
                thread_id: "t-paste".into(),
                terminal_id: "term-paste".into(),
                data: "two".into(),
                binary: false,
                reply: false,
                expected_pid: None,
                bracketed_paste: None,
                plain_write: Some(WritePhase::End),
            },
            Some("viewer-1"),
        )
        .await
        .unwrap();

    let res = tokio::time::timeout(Duration::from_secs(2), waiter)
        .await
        .expect("queued write must not strand after split write completes")
        .unwrap();
    assert!(res.is_ok(), "queued write failed: {res:?}");

    manager.shutdown().await;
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
    let manager =
        TerminalManager::new(dir.path().join("logs"), None, PortDiscovery::new()).unwrap();
    let v1 = manager
        .attach_stream(
            AttachInput {
                thread_id: "t-cancel".into(),
                terminal_id: "term-cancel".into(),
                cwd: Some(dir.path().to_string_lossy().into_owned()),
                worktree_path: None,
                cols: Some(120),
                rows: Some(40),
                env: None,
                provider_instance_id: None,
                stop_on_settle: None,
                restart_if_not_running: false,
                resume: false,
                max_history_bytes: None,
                supports_snapshot_sequence_state: false,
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
async fn concurrent_split_paste_starts_serialize_without_overwriting() {
    let dir = tempfile::tempdir().unwrap();
    let manager =
        TerminalManager::new(dir.path().join("logs"), None, PortDiscovery::new()).unwrap();
    let _snap = manager
        .open(OpenInput {
            thread_id: "t-race".into(),
            terminal_id: "term-race".into(),
            cwd: dir.path().to_string_lossy().into_owned(),
            worktree_path: None,
            cols: Some(80),
            rows: Some(24),
            env: None,
            provider_instance_id: None,
            stop_on_settle: false,
        })
        .await
        .unwrap();

    manager
        .write(
            WriteInput {
                thread_id: "t-race".into(),
                terminal_id: "term-race".into(),
                data: "a".into(),
                binary: false,
                reply: false,
                expected_pid: None,
                bracketed_paste: None,
                plain_write: Some(WritePhase::Start),
            },
            Some("viewer-1"),
        )
        .await
        .unwrap();

    let mgr2 = manager.clone();
    let start2 = tokio::spawn(async move {
        mgr2.write(
            WriteInput {
                thread_id: "t-race".into(),
                terminal_id: "term-race".into(),
                data: "b".into(),
                binary: false,
                reply: false,
                expected_pid: None,
                bracketed_paste: None,
                plain_write: Some(WritePhase::Start),
            },
            Some("viewer-2"),
        )
        .await
    });
    let mgr3 = manager.clone();
    let start3 = tokio::spawn(async move {
        mgr3.write(
            WriteInput {
                thread_id: "t-race".into(),
                terminal_id: "term-race".into(),
                data: "c".into(),
                binary: false,
                reply: false,
                expected_pid: None,
                bracketed_paste: None,
                plain_write: Some(WritePhase::Start),
            },
            Some("viewer-3"),
        )
        .await
    });
    tokio::task::yield_now().await;

    manager
        .write(
            WriteInput {
                thread_id: "t-race".into(),
                terminal_id: "term-race".into(),
                data: "a-end".into(),
                binary: false,
                reply: false,
                expected_pid: None,
                bracketed_paste: None,
                plain_write: Some(WritePhase::End),
            },
            Some("viewer-1"),
        )
        .await
        .unwrap();

    // Both waiting starts proceed sequentially once viewer-1 ends; each holds the active slot
    // and only completes its own End after acquiring it. Let's observe the winner cleanly.
    tokio::time::sleep(Duration::from_millis(25)).await;
    let owner = {
        let pastes = manager
            .active_pastes
            .lock_unpoisoned()
            .values()
            .next()
            .cloned()
            .unwrap();
        pastes.lock().await.as_ref().map(|p| p.owner.clone())
    }
    .expect("one waiting Start must now own the active paste slot");
    manager
        .write(
            WriteInput {
                thread_id: "t-race".into(),
                terminal_id: "term-race".into(),
                data: "winner-end".into(),
                binary: false,
                reply: false,
                expected_pid: None,
                bracketed_paste: None,
                plain_write: Some(WritePhase::End),
            },
            Some(&owner),
        )
        .await
        .unwrap();

    let r2 = tokio::time::timeout(Duration::from_secs(2), start2)
        .await
        .unwrap()
        .unwrap();
    let r3 = tokio::time::timeout(Duration::from_secs(2), start3)
        .await
        .unwrap()
        .unwrap();
    assert!(r2.is_ok(), "start2 failed: {r2:?}");
    assert!(r3.is_ok(), "start3 failed: {r3:?}");
    manager.shutdown().await;
}

#[tokio::test]
async fn cancelled_paste_start_still_owns_and_closes_its_paste() {
    let dir = tempfile::tempdir().unwrap();
    let manager =
        TerminalManager::new(dir.path().join("logs"), None, PortDiscovery::new()).unwrap();
    manager
        .open(OpenInput {
            thread_id: "t-cancel".into(),
            terminal_id: "term-cancel".into(),
            cwd: dir.path().to_string_lossy().into_owned(),
            worktree_path: None,
            cols: Some(80),
            rows: Some(24),
            env: None,
            provider_instance_id: None,
            stop_on_settle: false,
        })
        .await
        .unwrap();
    let paste = |data: &str, phase| WriteInput {
        thread_id: "t-cancel".into(),
        terminal_id: "term-cancel".into(),
        data: data.into(),
        binary: false,
        reply: false,
        expected_pid: None,
        bracketed_paste: Some(phase),
        plain_write: None,
    };

    // The request is dropped while the opening marker is queued on the PTY writer.
    let mut start =
        Box::pin(manager.write(paste("\x1b[200~head", WritePhase::Start), Some("viewer")));
    tokio::select! {
        biased;
        result = &mut start => result.unwrap(),
        () = std::future::ready(()) => {}
    }
    drop(start);

    let mut owned = false;
    for _ in 0..200 {
        let lock = manager
            .active_pastes
            .lock_unpoisoned()
            .values()
            .next()
            .cloned()
            .unwrap();
        if lock.lock().await.is_some() {
            owned = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(
        owned,
        "the written start must still own a paste with a timeout"
    );
    manager
        .write(paste("tail\x1b[201~", WritePhase::End), Some("viewer"))
        .await
        .unwrap();
    manager.shutdown().await;
}

#[tokio::test]
async fn persist_now_and_flush_persist_do_not_duplicate_history() {
    let dir = tempfile::tempdir().unwrap();
    let manager =
        TerminalManager::new(dir.path().join("logs"), None, PortDiscovery::new()).unwrap();
    let _snap = manager
        .open(OpenInput {
            thread_id: "t-dup".into(),
            terminal_id: "term-dup".into(),
            cwd: dir.path().to_string_lossy().into_owned(),
            worktree_path: None,
            cols: Some(80),
            rows: Some(24),
            env: None,
            provider_instance_id: None,
            stop_on_settle: false,
        })
        .await
        .unwrap();

    let key = SessionKey::new("t-dup", "term-dup");
    {
        let mut sessions = manager.sessions.lock_unpoisoned();
        let session = sessions.get_mut(&key).unwrap();
        session.history.clear();
        session.history.append("unique-line-1\nunique-line-2\n");
    }

    let m1 = manager.clone();
    let k1 = key.clone();
    let m2 = manager.clone();
    let k2 = key.clone();
    let (r1, ()) = tokio::join!(
        tokio::task::spawn_blocking(move || m1.persist_now(&k1)),
        async move { m2.flush_persist(&k2).await }
    );
    r1.unwrap();
    let loaded = manager.history_store.load("t-dup", "term-dup").unwrap();
    let text = loaded.value();
    assert_eq!(text.matches("unique-line-1").count(), 1);
    assert_eq!(text.matches("unique-line-2").count(), 1);
    manager.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn clear_publishes_cleared_event_before_flush_persist_and_subsequent_output() {
    let dir = tempfile::tempdir().unwrap();
    let manager =
        TerminalManager::new(dir.path().join("logs"), None, PortDiscovery::new()).unwrap();
    let mut sub = manager.subscribe();
    let _snap = manager
        .open(OpenInput {
            thread_id: "t-clear-order".into(),
            terminal_id: "term-clear-order".into(),
            cwd: dir.path().to_string_lossy().into_owned(),
            worktree_path: None,
            cols: Some(80),
            rows: Some(24),
            env: None,
            provider_instance_id: None,
            stop_on_settle: false,
        })
        .await
        .unwrap();

    tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(ev) = sub.receiver.recv().await {
            if matches!(ev, TerminalEvent::Started { .. }) {
                break;
            }
        }
    })
    .await
    .unwrap();

    manager
        .write(
            WriteInput {
                thread_id: "t-clear-order".into(),
                terminal_id: "term-clear-order".into(),
                data: "echo before-clear\r".into(),
                binary: false,
                reply: false,
                expected_pid: None,
                bracketed_paste: None,
                plain_write: None,
            },
            None,
        )
        .await
        .unwrap();

    tokio::time::timeout(Duration::from_secs(5), async {
        let mut seen = String::new();
        while let Some(ev) = sub.receiver.recv().await {
            if let TerminalEvent::Output { data, .. } = ev {
                seen.push_str(&data);
                if seen.contains("before-clear") {
                    break;
                }
            }
        }
    })
    .await
    .unwrap();

    let key = SessionKey::new("t-clear-order", "term-clear-order");
    let persist_lock = manager.persist_lock(&key);
    let (locked_tx, locked_rx) = oneshot::channel::<()>();
    let (release_tx, release_rx) = oneshot::channel::<()>();
    let holder = std::thread::spawn(move || {
        let _guard = persist_lock.lock_unpoisoned();
        let _ = locked_tx.send(());
        let _ = release_rx.blocking_recv();
    });
    locked_rx.await.unwrap();

    let clear_handle = tokio::spawn({
        let manager = manager.clone();
        async move {
            manager
                .clear(ClearInput {
                    thread_id: "t-clear-order".into(),
                    terminal_id: "term-clear-order".into(),
                })
                .await
        }
    });

    // Wait for `Cleared` BEFORE releasing `persist_lock`: it must be published before persistence completes.
    let cleared_seq = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match sub.receiver.recv().await.unwrap() {
                TerminalEvent::Cleared { sequence, .. } => return sequence,
                TerminalEvent::Output { data, .. } => {
                    assert!(
                        !data.contains("after-clear"),
                        "new output arrived before Cleared: {data:?}"
                    );
                }
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    assert!(
        !clear_handle.is_finished(),
        "clear should still be awaiting flush_persist while persist_lock is held"
    );

    // Concurrent metadata subscription + PTY output while `clear` is blocked in `flush_persist`.
    let _meta = manager.subscribe_metadata();
    manager
        .write(
            WriteInput {
                thread_id: "t-clear-order".into(),
                terminal_id: "term-clear-order".into(),
                data: "echo after-clear\r".into(),
                binary: false,
                reply: false,
                expected_pid: None,
                bracketed_paste: None,
                plain_write: None,
            },
            None,
        )
        .await
        .unwrap();

    let output_seq = tokio::time::timeout(Duration::from_secs(5), async {
        let mut seen = String::new();
        while let Some(ev) = sub.receiver.recv().await {
            if let TerminalEvent::Output { sequence, data, .. } = ev {
                assert!(
                    sequence > cleared_seq,
                    "expected Output sequence > cleared_seq ({cleared_seq}), got {sequence}"
                );
                seen.push_str(&data);
                if seen.contains("after-clear") {
                    return sequence;
                }
            }
        }
        panic!("subscription ended before after-clear output");
    })
    .await
    .unwrap();
    assert!(output_seq > cleared_seq);

    let _ = release_tx.send(());
    holder.join().unwrap();
    tokio::time::timeout(Duration::from_secs(5), clear_handle)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    manager.shutdown().await;
}

#[tokio::test]
async fn stop_process_signals_pty_before_awaiting_paste_lock() {
    let dir = tempfile::tempdir().unwrap();
    let manager =
        TerminalManager::new(dir.path().join("logs"), None, PortDiscovery::new()).unwrap();
    let mut sub = manager.subscribe();
    manager
        .open(OpenInput {
            thread_id: "t-blocked-paste".into(),
            terminal_id: "term-blocked-paste".into(),
            cwd: dir.path().to_string_lossy().into_owned(),
            worktree_path: None,
            cols: Some(80),
            rows: Some(24),
            env: None,
            provider_instance_id: None,
            stop_on_settle: false,
        })
        .await
        .unwrap();

    tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(ev) = sub.receiver.recv().await {
            if matches!(ev, TerminalEvent::Started { .. }) {
                break;
            }
        }
    })
    .await
    .unwrap();

    manager
        .write(
            WriteInput {
                thread_id: "t-blocked-paste".into(),
                terminal_id: "term-blocked-paste".into(),
                data: "stty -icanon -echo; printf 'paste-ready\\n'; exec sleep 600\r".into(),
                binary: false,
                reply: false,
                expected_pid: None,
                bracketed_paste: None,
                plain_write: None,
            },
            None,
        )
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        let mut output = String::new();
        while let Some(event) = sub.receiver.recv().await {
            if let TerminalEvent::Output { data, .. } = event {
                output.push_str(&data);
                if output.contains("paste-ready\r\n") {
                    return;
                }
            }
        }
        panic!("terminal exited before the command was ready");
    })
    .await
    .unwrap();

    let blocked_write = tokio::spawn({
        let manager = manager.clone();
        async move {
            manager
                .write(
                    WriteInput {
                        thread_id: "t-blocked-paste".into(),
                        terminal_id: "term-blocked-paste".into(),
                        data: "X".repeat(65_536),
                        binary: false,
                        reply: false,
                        expected_pid: None,
                        bracketed_paste: None,
                        plain_write: Some(WritePhase::Start),
                    },
                    Some("viewer-1"),
                )
                .await
        }
    });
    let key = SessionKey::new("t-blocked-paste", "term-blocked-paste");
    let instance_id = manager
        .sessions
        .lock()
        .unwrap()
        .get(&key)
        .unwrap()
        .process_instance_id;
    let paste = manager
        .active_pastes
        .lock()
        .unwrap()
        .get(&instance_id)
        .unwrap()
        .clone();
    tokio::time::timeout(Duration::from_secs(5), async {
        while paste.try_lock().is_ok() {
            assert!(
                !blocked_write.is_finished(),
                "the PTY write must stay blocked"
            );
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the blocked write must hold the paste lock");
    assert!(!blocked_write.is_finished());

    tokio::time::timeout(
        Duration::from_secs(3),
        manager.close(CloseInput {
            thread_id: "t-blocked-paste".into(),
            terminal_id: Some("term-blocked-paste".into()),
            delete_history: true,
        }),
    )
    .await
    .expect("close must not deadlock while split write holds paste_lock")
    .unwrap();

    let _ = tokio::time::timeout(Duration::from_secs(2), blocked_write)
        .await
        .expect("blocked write task should unwind after close cancels writes");
    manager.shutdown().await;
}

#[tokio::test]
async fn attach_cancellation_mid_startup_completes_for_reconnect() {
    let dir = tempfile::tempdir().unwrap();
    let manager =
        TerminalManager::new(dir.path().join("logs"), None, PortDiscovery::new()).unwrap();
    let cwd = dir.path().to_string_lossy().into_owned();
    let key = SessionKey::new("t-cancel-start", "term-cancel-start");

    let attach_fut = manager.attach_stream(
        AttachInput {
            thread_id: "t-cancel-start".into(),
            terminal_id: "term-cancel-start".into(),
            cwd: Some(cwd.clone()),
            worktree_path: None,
            cols: Some(80),
            rows: Some(24),
            env: None,
            provider_instance_id: None,
            stop_on_settle: None,
            restart_if_not_running: true,
            resume: false,
            max_history_bytes: None,
            supports_snapshot_sequence_state: true,
        },
        "viewer-1",
    );

    let manager_poll = manager.clone();
    let key_poll = key.clone();
    let wait_starting = tokio::time::timeout(Duration::from_secs(5), async move {
        loop {
            let is_starting = {
                let sessions = manager_poll.sessions.lock_unpoisoned();
                sessions
                    .get(&key_poll)
                    .is_some_and(|s| s.status == SessionStatus::Starting)
            };
            if is_starting {
                break;
            }
            tokio::task::yield_now().await;
        }
    });

    tokio::select! {
        _ = attach_fut => panic!("attach finished before we simulated client cancellation"),
        res = wait_starting => res.unwrap(),
    }

    // Reconnect with `resume: true`: background startup must have completed with a live PTY.
    let mut resumed = tokio::time::timeout(
        Duration::from_secs(5),
        manager.attach_stream(
            AttachInput {
                thread_id: "t-cancel-start".into(),
                terminal_id: "term-cancel-start".into(),
                cwd: Some(cwd),
                worktree_path: None,
                cols: Some(80),
                rows: Some(24),
                env: None,
                provider_instance_id: None,
                stop_on_settle: None,
                restart_if_not_running: true,
                resume: true,
                max_history_bytes: None,
                supports_snapshot_sequence_state: true,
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
            WriteInput {
                thread_id: "t-cancel-start".into(),
                terminal_id: "term-cancel-start".into(),
                data: "echo recovered-after-cancel\r".into(),
                binary: false,
                reply: false,
                expected_pid: None,
                bracketed_paste: None,
                plain_write: None,
            },
            None,
        )
        .await
        .unwrap();

    tokio::time::timeout(Duration::from_secs(5), async {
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
