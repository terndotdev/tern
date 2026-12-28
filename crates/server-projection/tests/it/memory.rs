//! What reads of a long thread hold at their peak (#1391): a page or a walk holds the thread's
//! index and the few items it shows, never the thread, and its questions hold no more than the
//! start of each text.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::Arc;

use serde_json::json;
use tern_server_projection::legacy::Legacy;
use tern_server_projection::reads::{Reads, SubscribeInput, timeline_page, walk_timeline};
use tern_server_store::db::Database;

/// The system's allocator, counting the bytes each thread has in use and the most it has had, so
/// the tests that run beside a measured read do not count.
struct Counting;

thread_local! {
    // Below zero for a thread that frees what another one allocated.
    static IN_USE: Cell<isize> = const { Cell::new(0) };
    static PEAK: Cell<isize> = const { Cell::new(0) };
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

// Only a global allocator sees what a read holds on the way to its answer, and implementing one
// is unsafe. It is sound because every call goes to `System` with the arguments it came with, so
// `System` keeps the promises of `GlobalAlloc`, and the counters never allocate or panic: they
// are plain cells that need neither a first use nor a drop.
#[allow(unsafe_code)]
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count(layout.size().cast_signed());
        // SAFETY: the caller's own promises about `layout`.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        count(-layout.size().cast_signed());
        // SAFETY: `pointer` came from `alloc`, so from `System`, with this `layout`.
        unsafe { System.dealloc(pointer, layout) }
    }
}

fn count(bytes: isize) {
    let in_use = IN_USE.get().wrapping_add(bytes);
    IN_USE.set(in_use);
    PEAK.set(PEAK.get().max(in_use));
}

/// The most bytes this thread has in use at once while `run` runs, beyond those before it.
fn peak(run: impl FnOnce()) -> usize {
    let before = IN_USE.get();
    PEAK.set(before);
    run();
    (PEAK.get() - before).unsigned_abs()
}

const ITEMS: usize = 2_000;
const OUTPUT_BYTES: usize = 8 * 1024;
/// What the database stores of the thread's items, at least.
const THREAD_BYTES: usize = ITEMS * OUTPUT_BYTES;

/// A thread of one run, with a command and an answer in turn.
fn long_thread(db: &Database) -> rusqlite::Result<()> {
    let thread = json!({ "id": "long", "forkedFrom": null }).to_string();
    let run = json!({ "id": "run", "ordinal": 1, "status": "running" }).to_string();
    db.write::<_, rusqlite::Error>(|tx| {
        tx.execute(
            "INSERT INTO orchestration_v2_projection_threads (thread_id, project_id, title, \
             default_provider, runtime_mode, interaction_mode, created_at, updated_at, \
             payload_json) VALUES ('long', 'p', '', 'codex', 'auto', 'default', '', '', ?1)",
            [&thread],
        )?;
        tx.execute(
            "INSERT INTO orchestration_v2_projection_runs (run_id, thread_id, ordinal, \
             provider, status, requested_at, payload_json) \
             VALUES ('run', 'long', 1, 'codex', 'running', '', ?1)",
            [&run],
        )?;
        let mut insert = tx.prepare(
            "INSERT INTO orchestration_v2_projection_turn_items (turn_item_id, thread_id, \
             run_id, ordinal, type, status, updated_at, payload_json) \
             VALUES (?1, 'long', 'run', ?2, ?3, 'completed', '', ?4)",
        )?;
        let output = "x".repeat(OUTPUT_BYTES);
        for ordinal in 0..ITEMS {
            let id = format!("item-{ordinal}");
            let kind = ["command_execution", "assistant_message"][ordinal % 2];
            let payload = json!({
                "id": id, "threadId": "long", "runId": "run", "type": kind, "ordinal": ordinal,
                "text": "Checked.", "output": output,
            });
            insert.execute(rusqlite::params![
                id,
                ordinal as i64,
                kind,
                payload.to_string()
            ])?;
        }
        Ok(())
    })
}

#[test]
fn a_read_of_a_long_thread_holds_little_of_it() {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::open(dir.path()).unwrap();
    long_thread(&db).unwrap();

    for options in [
        json!({ "view": "messages", "limit": 10, "beforePosition": null }),
        json!({ "view": "activity", "limit": 10, "afterPosition": 900 }),
        json!({ "view": "messages", "limit": 10, "itemId": "item-7" }),
    ] {
        let fields = options.as_object().unwrap();
        let held = peak(|| {
            let page = timeline_page(&db, "long", fields).unwrap();
            assert_eq!(page["totalItems"], ITEMS);
            assert!(!page["items"].as_array().unwrap().is_empty());
        });
        assert!(held < THREAD_BYTES / 8, "{options} held {held} bytes");
    }

    let held = peak(|| {
        let mut rows = 0;
        walk_timeline(
            &db,
            "long",
            |_| true,
            |_, item| {
                rows += usize::from(item.is_some());
            },
        )
        .unwrap();
        assert_eq!(rows, ITEMS);
    });
    assert!(held < THREAD_BYTES / 4, "a walk held {held} bytes");
}

#[test]
fn a_threads_questions_hold_only_the_start_of_their_texts() {
    let dir = tempfile::tempdir().unwrap();
    let db = Arc::new(Database::open(dir.path()).unwrap());
    long_thread(&db).unwrap();
    // Every other item is a question then, with a text as long as the outputs.
    db.write::<_, rusqlite::Error>(|tx| {
        tx.execute_batch(
            "UPDATE orchestration_v2_projection_turn_items SET type = 'user_message',
               payload_json = json_set(payload_json, '$.type', 'user_message',
                 '$.messageId', turn_item_id, '$.inputIntent', 'steer',
                 '$.text', json_extract(payload_json, '$.output'))
             WHERE type = 'command_execution'",
        )
    })
    .unwrap();
    let reads = Reads::new(db.clone(), Legacy::new(db));
    let open = |questions: bool| {
        let input = json!({
            "threadId": "long", "acceptBoundedSnapshot": true, "acceptQuestions": questions,
        });
        let input = SubscribeInput::read(&input).unwrap();
        peak(|| {
            let opening = reads.open(&input).unwrap();
            let listed = opening.items[0]["questions"].as_array().map(Vec::len);
            assert_eq!(listed, questions.then_some(ITEMS / 2));
        })
    };
    let without = open(false);
    let with = open(true);
    assert!(
        with < without + THREAD_BYTES / 8,
        "a snapshot held {without} bytes, and {with} with the questions"
    );
}
