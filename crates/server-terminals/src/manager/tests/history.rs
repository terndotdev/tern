//! History persistence, clearing and shutdown.

use super::*;
use crate::buffer::History;

#[tokio::test]
async fn shutdown_flushes_unpersisted_exited_and_running_history() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_path_buf();

    {
        let manager = manager_in(dir.path());
        let mut stream = manager
            .attach_stream(attach_input("t-shut", "term-shut", &cwd), "viewer-1")
            .await
            .unwrap();

        manager
            .write(
                write_input(
                    "t-shut",
                    "term-shut",
                    "printf 'SHUTDOWN_FLUSH_OK\\n'; exit 0\n",
                ),
                None,
            )
            .await
            .unwrap();

        let deadline = Instant::now() + WAIT;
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

    let manager2 = manager_in(dir.path());
    let snap = manager2
        .open(open_input("t-shut", "term-shut", &cwd))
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

#[tokio::test]
async fn a_terminal_has_as_many_of_its_last_lines_as_are_set_when_it_opens() {
    let dir = tempfile::tempdir().unwrap();
    let settings = Settings::open(dir.path().join("settings.json"));
    let shell = cfg!(windows).then(git_bash);
    let manager = manager_with(dir.path(), shell, Some(settings.clone()));
    let lines: String = (1..=12_000).map(|line| format!("line-{line}\n")).collect();
    let mut history = History::new(20_000, 1024 * 1024);
    history.append(&lines);
    // Each terminal is opened after the number was set, or not yet.
    for (terminal, set, kept) in [("a", None, 10_000), ("b", Some(1_000), 1_000)] {
        if let Some(set) = set {
            let patch = json!({ "patch": { limits::TERMINAL_SCROLLBACK.key: set } });
            settings.update(&patch).await.unwrap();
        }
        manager
            .history_store
            .persist("t-lines", terminal, &history, None)
            .unwrap();
        let opened = manager
            .open(open_input("t-lines", terminal, dir.path()))
            .await
            .unwrap();
        let shown = opened["history"].as_str().unwrap();
        // Its shell can have written a line or two already.
        let count = shown.matches("line-").count();
        assert!((kept - 5..=kept).contains(&count), "{count} of {kept}");
        assert!(shown.contains("line-12000\n"));
    }
    manager.shutdown().await;
}

#[tokio::test]
async fn persist_now_and_flush_persist_do_not_duplicate_history() {
    let dir = tempfile::tempdir().unwrap();
    let manager = manager_in(dir.path());
    let _snap = manager
        .open(open_input("t-dup", "term-dup", dir.path()))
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
    let loaded = manager
        .history_store
        .load("t-dup", "term-dup", 100)
        .unwrap();
    let text = loaded.value();
    assert_eq!(text.matches("unique-line-1").count(), 1);
    assert_eq!(text.matches("unique-line-2").count(), 1);
    manager.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn clear_publishes_cleared_event_before_flush_persist_and_subsequent_output() {
    let dir = tempfile::tempdir().unwrap();
    let manager = manager_in(dir.path());
    let mut sub = manager.subscribe();
    let _snap = manager
        .open(open_input("t-clear-order", "term-clear-order", dir.path()))
        .await
        .unwrap();

    tokio::time::timeout(WAIT, async {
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
            write_input("t-clear-order", "term-clear-order", "echo before-clear\r"),
            None,
        )
        .await
        .unwrap();

    tokio::time::timeout(WAIT, async {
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
    let cleared_seq = tokio::time::timeout(WAIT, async {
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
            write_input("t-clear-order", "term-clear-order", "echo after-clear\r"),
            None,
        )
        .await
        .unwrap();

    let output_seq = tokio::time::timeout(WAIT, async {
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
    tokio::time::timeout(WAIT, clear_handle)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    manager.shutdown().await;
}

#[tokio::test]
async fn eviction_during_startup_preserves_the_session_and_reports_later_removal() {
    let dir = tempfile::tempdir().unwrap();
    let manager = manager_in(dir.path());
    let input = || open_input("t", "term", dir.path());
    let key = SessionKey::new("t", "term");
    manager.open(input()).await.unwrap();
    manager.stop_process(&key).await;
    {
        let mut sessions = manager.sessions.lock_unpoisoned();
        let session = sessions.get_mut(&key).unwrap();
        session.status = SessionStatus::Starting;
        session.history.append("saved output");
    }
    manager.retain_inactive_sessions(0);
    assert!(manager.open_snapshot(&key, false).is_ok());

    manager
        .sessions
        .lock_unpoisoned()
        .get_mut(&key)
        .unwrap()
        .status = SessionStatus::Exited;
    manager.persist_now(&key);
    manager.retain_inactive_sessions(0);
    assert!(
        matches!(manager.open_snapshot(&key, false), Err(TerminalError::SessionLookup { thread_id, terminal_id }) if thread_id == "t" && terminal_id == "term")
    );
    let reopened = manager.open(input()).await.unwrap();
    assert!(
        reopened["history"]
            .as_str()
            .unwrap()
            .contains("saved output")
    );
    manager.shutdown().await;
}
