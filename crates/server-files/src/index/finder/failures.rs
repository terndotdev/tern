use super::*;
use crate::index::Indexes;

fn poison<T: Send>(lock: &Mutex<T>) {
    std::thread::scope(|scope| {
        assert!(
            scope
                .spawn(|| {
                    let _guard = lock.lock().unwrap();
                    panic!("interrupt update")
                })
                .join()
                .is_err()
        );
    });
}

#[test]
fn poisoned_index_and_slot_refuse_search_and_refresh() {
    let indexes = Indexes::default();
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().to_str().unwrap();
    let key = (Variant::Paths, cwd.to_owned());
    let index = indexes.get(Variant::Paths, cwd).unwrap();
    let slot = indexes.slots.lock().unwrap()[&key].slot.clone();
    poison(&slot);
    assert!(indexes.refresh_one(&key).is_err());
    assert!(
        matches!(indexes.get(Variant::Paths,cwd),Err(IndexError::SearchFailed {reason}) if reason.contains("Restart"))
    );
    poison(&indexes.slots);
    assert!(indexes.refresh_one(&key).is_err());
    assert!(indexes.get(Variant::Paths, cwd).is_err());
    assert!(index.list().is_ok());
}

#[test]
fn scan_and_refresh_reject_poisoned_state() {
    let dir = tempfile::tempdir().unwrap();
    let index = Index::create(dir.path().to_str().unwrap(), Variant::Paths).unwrap();
    poison(&index.watch);
    assert!(
        matches!(index.list_symlink_entries(), Err(IndexError::SearchFailed {reason}) if reason.contains("Restart"))
    );
    assert!(index.slot.lock().unwrap().pending.is_none());
    poison(&index.refresh_permit);
    assert!(index.refresh().unwrap_err().contains("Restart"));
    std::thread::scope(|scope| {
        assert!(
            scope
                .spawn(|| {
                    let _guard = index.ignored_paths.write().unwrap();
                    panic!("interrupt ignore update")
                })
                .join()
                .is_err()
        );
    });
    assert!(index.ignored_paths().is_err());
    assert!(index.list().is_err());
}

#[test]
fn worker_unwind_releases_all_readers_and_allows_retry() {
    let dir = tempfile::tempdir().unwrap();
    let index = Index::create(dir.path().to_str().unwrap(), Variant::Paths).unwrap();
    let pending = Arc::new(PendingScan::default());
    index.slot.lock().unwrap().pending = Some(pending.clone());
    std::thread::scope(|scope| {
        let (ready, waiting) = std::sync::mpsc::channel();
        let mut readers = Vec::new();
        for _ in 0..3 {
            let pending = &pending;
            let ready = ready.clone();
            readers.push(scope.spawn(move || {
                let done = pending.done.lock().unwrap();
                ready.send(()).unwrap();
                let (done, timeout) = pending
                    .finished
                    .wait_timeout_while(done, Duration::from_secs(3), |done| done.is_none())
                    .unwrap();
                assert!(!timeout.timed_out());
                assert!(matches!(*done, Some(Err(IndexError::SearchFailed { .. }))));
            }));
        }
        for _ in 0..3 {
            waiting.recv_timeout(Duration::from_secs(3)).unwrap();
        }
        assert!(
            scope
                .spawn(|| {
                    let _worker = ScanWorker {
                        index: &index,
                        pending: &pending,
                        result: None,
                    };
                    panic!("interrupt link scan")
                })
                .join()
                .is_err()
        );
        for reader in readers {
            reader.join().unwrap();
        }
    });
    assert!(pending.wait(Duration::ZERO).is_err());
    assert!(index.list_symlink_entries().is_ok());
}

#[test]
fn poisoned_scan_result_is_not_a_timeout_or_an_empty_scan() {
    let pending = PendingScan::default();
    poison(&pending.done);
    pending.finish(Err(IndexError::ScanTimedOut));
    assert!(
        matches!(pending.wait(Duration::ZERO),Err(IndexError::SearchFailed {reason}) if reason.contains("Restart"))
    );
}
