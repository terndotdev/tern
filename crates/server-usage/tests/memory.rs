//! What the usage scan holds of the transcripts (#1459): a batch of them while it sums and
//! their index after it, never every record.
//!
//! The scan reads on threads of its own, so the counters cover the whole process and this file
//! holds one test.

use std::alloc::{GlobalAlloc, Layout, System};
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicIsize, Ordering};

use tern_protocol::usage::{UsageModelPrices, UsageSummaryInput};
use tern_server_usage::Usage;
use tern_server_usage::sources::{Folder, Resolved};
use tern_server_usage::transcript::Format;

/// The system's allocator, counting the bytes in use and the most there have been.
struct Counting;

static IN_USE: AtomicIsize = AtomicIsize::new(0);
static PEAK: AtomicIsize = AtomicIsize::new(0);

#[global_allocator]
static ALLOCATOR: Counting = Counting;

// Only a global allocator sees what a scan holds, on every thread it reads with, and
// implementing one is unsafe. It is sound because every call goes to `System` with the arguments
// it came with, so `System` keeps the promises of `GlobalAlloc`, and the counters are plain
// atomics that never allocate or panic.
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
    let in_use = IN_USE.fetch_add(bytes, Ordering::Relaxed) + bytes;
    PEAK.fetch_max(in_use, Ordering::Relaxed);
}

const TRANSCRIPTS: usize = 80;
const MESSAGES: usize = 500;
/// Claude writes a message once per content block, each time with its usage.
const COPIES: usize = 3;
/// What one message's record takes in memory, at least, with its model, session and key.
const RECORD_BYTES: usize = 300;
/// What the records of every message take together, at least.
const RECORDS_BYTES: usize = TRANSCRIPTS * MESSAGES * RECORD_BYTES;

fn transcripts(dir: &Path) -> std::io::Result<()> {
    for transcript in 0..TRANSCRIPTS {
        let session = format!("5e55104e-0000-4000-8000-{transcript:012}");
        let file = std::fs::File::create(dir.join(format!("{session}.jsonl")))?;
        let mut file = std::io::BufWriter::new(file);
        for message in 0..MESSAGES {
            let line = serde_json::json!({
                "type": "assistant",
                "timestamp": format!("2026-03-01T{:02}:{:02}:00Z", message / 60, message % 60),
                "sessionId": session,
                "requestId": format!("req_{transcript:012}{message:012}"),
                "message": {
                    "id": format!("msg_{transcript:012}{message:012}"),
                    "model": "claude-example-model",
                    "usage": { "input_tokens": 1, "output_tokens": 2 },
                },
            });
            for _ in 0..COPIES {
                writeln!(file, "{line}")?;
            }
        }
        file.flush()?;
    }
    Ok(())
}

/// Prices the scan takes as current, so it asks for none online.
fn prices(state: &Path) -> std::io::Result<()> {
    let prices = serde_json::json!({
        "fetchedAtMs": jiff::Timestamp::now().as_millisecond(),
        "document": { "claude-example-model": {
            "input_cost_per_token": 0.001, "output_cost_per_token": 0.002,
        } },
    });
    std::fs::write(state.join("usage-model-rates.json"), prices.to_string())
}

#[tokio::test]
async fn a_scan_holds_a_batch_of_records_and_keeps_none() {
    let dir = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    transcripts(dir.path()).unwrap();
    prices(state.path()).unwrap();
    let input: UsageSummaryInput = serde_json::from_value(serde_json::json!({
        "sinceDay": "2026-03-01", "untilDay": "2026-03-01", "timeZone": "UTC",
    }))
    .unwrap();

    // The first server reads the transcripts, and the second what the first kept on disk.
    for read in ["first", "restarted"] {
        let usage = Usage::new("host".into());
        let before = IN_USE.load(Ordering::Relaxed);
        PEAK.store(before, Ordering::Relaxed);
        let resolved = Resolved {
            folders: vec![Folder {
                format: Format::Claude,
                dir: dir.path().to_owned(),
            }],
            ..Resolved::default()
        };
        let summary = usage
            .summary(
                input.clone(),
                resolved,
                state.path(),
                UsageModelPrices::default(),
            )
            .await
            .unwrap();
        let peak = (PEAK.load(Ordering::Relaxed) - before).unsigned_abs();
        let kept = (IN_USE.load(Ordering::Relaxed) - before).unsigned_abs();
        assert_eq!(summary.buckets[0].records, (TRANSCRIPTS * MESSAGES) as u64);
        // Summing takes the counts of every message until its copies are read, and a batch of
        // records. All of them at once, with the maps over them, took four times as much.
        assert!(
            peak < RECORDS_BYTES * 3 / 2,
            "{read}: the scan held {peak} bytes"
        );
        assert!(kept < RECORDS_BYTES / 20, "{read}: {kept} bytes stayed");
    }
}
