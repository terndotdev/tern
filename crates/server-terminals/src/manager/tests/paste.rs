//! Split and bracketed pastes and the writes that wait for them.

use tokio::sync::Notify;

use super::*;
use crate::manager::paste::{ActivePaste, IdlePaste};

/// The paste slot of the one process `manager` runs.
fn paste_slot(manager: &TerminalManager) -> (u64, PasteSlot) {
    manager
        .active_pastes
        .lock_unpoisoned()
        .iter()
        .map(|(id, slot)| (*id, slot.clone()))
        .next()
        .unwrap()
}

/// Polls `future` once, returning its output if it finished.
async fn poll_once<F: Future + Unpin>(future: &mut F) -> Option<F::Output> {
    tokio::select! {
        biased;
        output = future => Some(output),
        () = std::future::ready(()) => None,
    }
}

#[tokio::test]
async fn paste_cannot_start_while_a_normal_write_is_being_written() {
    let dir = tempfile::tempdir().unwrap();
    let manager = manager_in(dir.path());
    manager
        .open(open_input("t-order", "term-order", dir.path()))
        .await
        .unwrap();
    let key = SessionKey::new("t-order", "term-order");
    let (instance_id, slot) = paste_slot(&manager);

    // A normal write that found no paste and is still being written.
    let (finish_write, written) = oneshot::channel::<()>();
    let mut plain = Box::pin(
        manager.write_between_pastes(instance_id, &key, move || async move {
            written.await.unwrap();
            Ok(())
        }),
    );
    assert!(poll_once(&mut plain).await.is_none());

    // Another viewer's paste waits for it instead of queuing its opening marker around the
    // input; a paste that took the slot would have counted that marker as input already.
    let input_count = || manager.sessions.lock_unpoisoned()[&key].input_count;
    let before = input_count();
    let mut start = Box::pin(manager.write(
        split_write("t-order", "term-order", "paste", WritePhase::Start),
        Some("viewer-b"),
    ));
    assert!(poll_once(&mut start).await.is_none());
    assert_eq!(
        input_count(),
        before,
        "a paste started while a normal write was being written"
    );

    finish_write.send(()).unwrap();
    plain.await.unwrap();
    start.await.unwrap();
    assert_eq!(
        slot.lock().await.as_ref().map(|paste| paste.owner.as_str()),
        Some("viewer-b")
    );
    manager
        .write(
            split_write("t-order", "term-order", "", WritePhase::End),
            Some("viewer-b"),
        )
        .await
        .unwrap();
    manager.shutdown().await;
}

#[tokio::test]
async fn queued_write_wakes_even_if_paste_finishes_right_after_unlock() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_path_buf();
    let manager = manager_in(dir.path());

    let snap = manager
        .open(open_input("t-paste", "term-paste", &cwd))
        .await
        .unwrap();
    assert_eq!(snap["status"], "running");

    // Start a split write from viewer-1.
    manager
        .write(
            split_write("t-paste", "term-paste", "one ", WritePhase::Start),
            Some("viewer-1"),
        )
        .await
        .unwrap();

    // Launch a concurrent normal write that waits for the paste, then end the paste.
    let waiter_mgr = manager.clone();
    let waiter = tokio::spawn(async move {
        waiter_mgr
            .write(write_input("t-paste", "term-paste", "queued"), None)
            .await
    });
    tokio::task::yield_now().await;

    manager
        .write(
            split_write("t-paste", "term-paste", "two", WritePhase::End),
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

#[tokio::test]
async fn concurrent_split_paste_starts_serialize_without_overwriting() {
    let dir = tempfile::tempdir().unwrap();
    let manager = manager_in(dir.path());
    let _snap = manager
        .open(open_input("t-race", "term-race", dir.path()))
        .await
        .unwrap();

    manager
        .write(
            split_write("t-race", "term-race", "a", WritePhase::Start),
            Some("viewer-1"),
        )
        .await
        .unwrap();

    let (_, slot) = paste_slot(&manager);
    let start = |data: &str, viewer| {
        Box::pin(manager.write(
            split_write("t-race", "term-race", data, WritePhase::Start),
            Some(viewer),
        ))
    };
    let end = |data: &str, viewer| {
        manager.write(
            split_write("t-race", "term-race", data, WritePhase::End),
            Some(viewer),
        )
    };
    let mut start2 = start("b", "viewer-2");
    let mut start3 = start("c", "viewer-3");
    assert!(poll_once(&mut start2).await.is_none());
    assert!(poll_once(&mut start3).await.is_none());

    end("a-end", "viewer-1").await.unwrap();

    // Either waiting start may take the slot, and the other one waits until it ends.
    let (winner, started) = tokio::time::timeout(WAIT, async {
        tokio::select! {
            started = &mut start2 => ("viewer-2", started),
            started = &mut start3 => ("viewer-3", started),
        }
    })
    .await
    .expect("a waiting Start must take the slot once the paste before it ends");
    started.unwrap();
    let (loser, mut waiting) = if winner == "viewer-2" {
        ("viewer-3", start3)
    } else {
        ("viewer-2", start2)
    };
    assert!(
        poll_once(&mut waiting).await.is_none(),
        "{loser} started while {winner} held the slot"
    );
    assert_eq!(
        slot.lock().await.as_ref().map(|paste| paste.owner.as_str()),
        Some(winner)
    );

    end("winner-end", winner).await.unwrap();
    tokio::time::timeout(WAIT, waiting)
        .await
        .expect("the other Start must take the slot once the winner ends")
        .unwrap();
    assert_eq!(
        slot.lock().await.as_ref().map(|paste| paste.owner.as_str()),
        Some(loser)
    );
    end("loser-end", loser).await.unwrap();
    manager.shutdown().await;
}

#[tokio::test]
async fn cancelled_paste_start_still_owns_and_closes_its_paste() {
    let dir = tempfile::tempdir().unwrap();
    let manager = manager_in(dir.path());
    manager
        .open(open_input("t-cancel", "term-cancel", dir.path()))
        .await
        .unwrap();
    let paste = |data: &str, phase| WriteInput {
        bracketed_paste: Some(phase),
        ..write_input("t-cancel", "term-cancel", data)
    };

    // The request is dropped while the opening marker is queued on the PTY writer.
    let mut start =
        Box::pin(manager.write(paste("\x1b[200~head", WritePhase::Start), Some("viewer")));
    if let Some(result) = poll_once(&mut start).await {
        result.unwrap();
    }
    drop(start);

    let mut owned = false;
    for _ in 0..200 {
        if paste_slot(&manager).1.lock().await.is_some() {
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

// ConPTY takes any input a program does not read, so no write waits on Windows.
#[cfg(unix)]
#[tokio::test]
async fn stop_process_signals_pty_before_awaiting_paste_lock() {
    let dir = tempfile::tempdir().unwrap();
    let manager = manager_in(dir.path());
    let mut sub = manager.subscribe();
    manager
        .open(open_input(
            "t-blocked-paste",
            "term-blocked-paste",
            dir.path(),
        ))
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
            write_input(
                "t-blocked-paste",
                "term-blocked-paste",
                "stty -icanon -echo; printf 'paste-ready\\n'; exec sleep 600\r",
            ),
            None,
        )
        .await
        .unwrap();
    tokio::time::timeout(WAIT, async {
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
                    split_write(
                        "t-blocked-paste",
                        "term-blocked-paste",
                        "X".repeat(65_536),
                        WritePhase::Start,
                    ),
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
    tokio::time::timeout(WAIT, async {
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
async fn expired_paste_is_finished_before_another_viewer_can_start() {
    let dir = tempfile::tempdir().unwrap();
    let manager = manager_in(dir.path());
    manager
        .open(open_input("t-expire", "term-expire", dir.path()))
        .await
        .unwrap();
    let key = SessionKey::new("t-expire", "term-expire");
    let (instance_id, slot) = paste_slot(&manager);
    let pty = manager.sessions.lock_unpoisoned()[&key]
        .pty
        .clone()
        .unwrap();

    // viewer-a's split write has been idle past the timeout.
    let finished = Arc::new(Notify::new());
    *slot.lock().await = Some(ActivePaste {
        owner: "viewer-a".to_owned(),
        bracketed: false,
        last_write: Instant::now().checked_sub(Duration::from_secs(16)).unwrap(),
        trailing_data: String::new(),
        finished: finished.clone(),
    });
    let idle = IdlePaste {
        manager: Arc::downgrade(&manager),
        slot: slot.clone(),
        key,
        pty,
        instance_id,
    };

    // The timeout, viewer-a's End and viewer-b's Start queue on the slot in that order.
    let held = slot.lock().await;
    let mut expire = Box::pin(idle.expire(finished));
    let mut end = Box::pin(manager.write(
        split_write("t-expire", "term-expire", "", WritePhase::End),
        Some("viewer-a"),
    ));
    let mut start = Box::pin(manager.write(
        split_write("t-expire", "term-expire", "next", WritePhase::Start),
        Some("viewer-b"),
    ));
    assert!(poll_once(&mut expire).await.is_none());
    assert!(poll_once(&mut end).await.is_none());
    assert!(poll_once(&mut start).await.is_none());
    drop(held);

    let ((), ended, started) = tokio::join!(expire, end, start);
    assert!(
        ended.is_err(),
        "an End came between the timeout and its finish"
    );
    started.unwrap();
    assert_eq!(
        slot.lock().await.as_ref().map(|paste| paste.owner.as_str()),
        Some("viewer-b"),
        "the timeout finished the next viewer's paste"
    );
    manager
        .write(
            split_write("t-expire", "term-expire", "", WritePhase::End),
            Some("viewer-b"),
        )
        .await
        .unwrap();
    manager.shutdown().await;
}

#[tokio::test]
async fn cancelled_paste_end_still_finishes_its_paste() {
    let dir = tempfile::tempdir().unwrap();
    let manager = manager_in(dir.path());
    manager
        .open(open_input("t-end", "term-end", dir.path()))
        .await
        .unwrap();
    manager
        .write(
            split_write("t-end", "term-end", "one ", WritePhase::Start),
            Some("viewer"),
        )
        .await
        .unwrap();
    let (_, slot) = paste_slot(&manager);

    // The request is dropped while its last fragment is queued on the PTY writer.
    let mut end = Box::pin(manager.write(
        split_write("t-end", "term-end", "two", WritePhase::End),
        Some("viewer"),
    ));
    if let Some(result) = poll_once(&mut end).await {
        result.unwrap();
    }
    drop(end);

    assert!(
        slot.lock().await.is_none(),
        "a cancelled End left its paste holding the process"
    );
    manager.shutdown().await;
}

#[tokio::test]
async fn paste_start_waiting_on_a_closed_process_does_not_take_its_slot() {
    let dir = tempfile::tempdir().unwrap();
    let manager = manager_in(dir.path());
    manager
        .open(open_input("t-gone", "term-gone", dir.path()))
        .await
        .unwrap();
    let key = SessionKey::new("t-gone", "term-gone");
    let (_, slot) = paste_slot(&manager);

    // A Start waits for the slot while the process is stopped.
    let held = slot.lock().await;
    let mut start = Box::pin(manager.write(
        split_write("t-gone", "term-gone", "late", WritePhase::Start),
        Some("viewer"),
    ));
    assert!(poll_once(&mut start).await.is_none());
    let mut stop = Box::pin(manager.stop_process(&key));
    assert!(poll_once(&mut stop).await.is_none());
    drop(held);

    let (started, ()) = tokio::join!(start, stop);
    assert!(
        matches!(started, Err(TerminalError::NotRunning { .. })),
        "a Start for a stopped process went on: {started:?}"
    );
    assert!(slot.lock().await.is_none());
    manager.shutdown().await;
}

#[tokio::test]
async fn missing_viewer_does_not_reserve_the_paste_slot() {
    let dir = tempfile::tempdir().unwrap();
    let manager = manager_in(dir.path());
    manager
        .open(open_input("t", "term", dir.path()))
        .await
        .unwrap();
    let start = || split_write("t", "term", "hello", WritePhase::Start);
    assert!(matches!(
        manager.write(start(), None).await,
        Err(TerminalError::Write { .. })
    ));
    manager.write(start(), Some("viewer")).await.unwrap();
    manager
        .write(
            split_write("t", "term", "", WritePhase::End),
            Some("viewer"),
        )
        .await
        .unwrap();
    manager.shutdown().await;
}
