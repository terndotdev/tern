//! What the scan decides when it reads transcripts several at a time and keeps them on disk:
//! the same answer as reading them one after another, from the cache only while a transcript
//! keeps its identity, size and mtime, and read again for an old or damaged cache.

use std::fs::File;
use std::io::Read;

use super::*;

const WINDOW: (&str, &str) = ("2026-03-01", "2026-03-02");

/// The answer without what changes from one read to the next.
fn comparable(summary: UsageSummary) -> Value {
    let mut value = serde_json::to_value(summary).unwrap();
    value["readAt"] = Value::Null;
    value["scanDurationMs"] = Value::Null;
    value
}

/// Claude and Codex transcripts with what the scan has to get right across files: copies of
/// one message in two transcripts, a Codex rollout moved with a copy left behind, a broken line
/// and an unfinished last one.
fn transcripts(root: &Path) {
    let projects = root.join("projects");
    let sessions = root.join("sessions");
    write_lines(
        &projects.join("p1/s1.jsonl"),
        &[
            claude("2026-03-01T01:00:00Z", "s1", "opus", "1", [10, 100, 5, 7]),
            // Claude writes a message once per content block.
            claude("2026-03-01T01:00:00Z", "s1", "opus", "1", [10, 100, 5, 9]),
            claude("2026-03-01T02:00:00Z", "s1", "sonnet", "2", [3, 0, 0, 4]),
        ],
    );
    // A resumed session copies the earlier messages.
    write_lines(
        &projects.join("p1/s2.jsonl"),
        &[
            claude("2026-03-01T02:00:00Z", "s2", "sonnet", "2", [3, 0, 0, 4]),
            claude("2026-03-02T03:00:00Z", "s2", "sonnet", "3", [8, 20, 0, 2]),
        ],
    );
    let broken = projects.join("p2/s3.jsonl");
    write_lines(
        &broken,
        &[claude(
            "2026-03-02T04:00:00Z",
            "s3",
            "opus",
            "4",
            [1, 0, 0, 1],
        )],
    );
    append(
        &broken,
        "{\"type\":\"assistant\",\"timestamp\":\"2026-03-02T05:00:00Z\",\"message\":{\"usage\":{\n",
    );
    append(
        &broken,
        "{\"type\":\"assistant\",\"timestamp\":\"2026-03-02T06:00:00Z\",\"message\":{\"usage\"",
    );
    let rollout = [
        codex_meta("a"),
        codex_turn("gpt-5.5"),
        codex_count("2026-03-01T01:00:00Z", [100, 0, 10, 0], [100, 0, 10, 0]),
    ];
    write_lines(&sessions.join("2026/03/01/rollout-a.jsonl"), &rollout);
    write_lines(&sessions.join("moved/rollout-a.jsonl"), &rollout);
    write_lines(
        &sessions.join("2026/03/02/rollout-b.jsonl"),
        &[
            codex_meta("b"),
            codex_turn("gpt-5.5"),
            codex_count("2026-03-02T01:00:00Z", [50, 10, 5, 1], [50, 10, 5, 1]),
        ],
    );
}

fn resolved(root: &Path) -> Resolved {
    folders(&[
        (Format::Claude, &root.join("projects")),
        (Format::Codex, &root.join("sessions")),
    ])
}

/// A transcript that grew, a Claude one and a Codex one whose new snapshot is read against the
/// running totals before it, and one rewritten shorter.
fn change(root: &Path) {
    append(
        &root.join("projects/p1/s1.jsonl"),
        &format!(
            "{}\n",
            claude("2026-03-02T07:00:00Z", "s1", "opus", "5", [2, 0, 0, 2])
        ),
    );
    append(
        &root.join("sessions/2026/03/02/rollout-b.jsonl"),
        &format!(
            "{}\n",
            codex_count("2026-03-02T02:00:00Z", [20, 0, 2, 0], [70, 10, 7, 1])
        ),
    );
    write_lines(
        &root.join("projects/p1/s2.jsonl"),
        &[claude(
            "2026-03-02T08:00:00Z",
            "s2",
            "haiku",
            "6",
            [6, 0, 0, 6],
        )],
    );
}

/// Writes other usage into `path` without changing its size or mtime, as only a cache that
/// trusts both would miss.
fn rewrite_keeping_size_and_mtime(path: &Path) {
    let metadata = std::fs::metadata(path).unwrap();
    let mut text = format!(
        "{}\n",
        claude("2026-03-01T09:00:00Z", "x", "opus", "x", [1000, 0, 0, 1000])
    );
    let size = metadata.len() as usize;
    assert!(
        text.len() < size,
        "the fake transcript is too short to rewrite"
    );
    // A line without usage fills the rest.
    text.push_str(&" ".repeat(size - text.len() - 1));
    text.push('\n');
    std::fs::write(path, text).unwrap();
    File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(metadata.modified().unwrap())
        .unwrap();
}

pub(super) fn cache_files(state: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for version in std::fs::read_dir(state.join("usage-cache")).unwrap() {
        for entry in std::fs::read_dir(version.unwrap().path()).unwrap() {
            let path = entry.unwrap().path();
            if path.file_name().unwrap() != "coverage" {
                found.push(path);
            }
        }
    }
    found
}

async fn read(usage: &Usage, resolved: Resolved) -> Value {
    comparable(summary(usage, input(WINDOW.0, WINDOW.1), resolved).await)
}

async fn read_in(usage: &Usage, resolved: Resolved, state: &Path) -> Value {
    comparable(
        usage
            .summary_offline_in(input(WINDOW.0, WINDOW.1), resolved, state)
            .await
            .expect("a summary"),
    )
}

/// What a server that never read these transcripts answers.
async fn fresh(resolved: Resolved) -> Value {
    read(&Usage::with_workers("host".into(), 1), resolved).await
}

#[tokio::test]
async fn reading_in_parallel_answers_as_reading_one_file_at_a_time() {
    let root = tempfile::tempdir().unwrap();
    transcripts(root.path());
    let dirs = || resolved(root.path());
    let serial = Usage::with_workers("host".into(), 1);
    let parallel = Usage::with_workers("host".into(), 4);

    let first = read(&serial, dirs()).await;
    assert_eq!(read(&parallel, dirs()).await, first);
    // The fixture holds what the comparison is about.
    let sources = first["sources"].as_array().unwrap();
    assert_eq!(sources[0]["malformedRecords"], 1);
    assert_eq!(sources[0]["scannedFiles"], 3);
    assert_eq!(sources[1]["distinctSessions"], 2);

    change(root.path());
    let changed = read(&serial, dirs()).await;
    assert_ne!(changed, first);
    assert_eq!(read(&parallel, dirs()).await, changed);
    assert_eq!(fresh(dirs()).await, changed);
}

#[tokio::test]
async fn a_restart_answers_from_the_cache_on_disk_while_files_are_unchanged() {
    let root = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    transcripts(root.path());
    let dirs = || resolved(root.path());
    let first = read_in(&Usage::new("host".into()), dirs(), state.path()).await;

    // Unchanged by size and mtime, so the restarted server does not read it again.
    rewrite_keeping_size_and_mtime(&root.path().join("projects/p1/s1.jsonl"));
    let restarted = Usage::with_workers("host".into(), 4);
    assert_eq!(read_in(&restarted, dirs(), state.path()).await, first);
    assert_ne!(fresh(dirs()).await, first);
}

#[tokio::test]
async fn a_restart_reads_grown_and_rewritten_files_again() {
    let root = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    transcripts(root.path());
    let dirs = || resolved(root.path());
    read_in(&Usage::new("host".into()), dirs(), state.path()).await;

    change(root.path());
    let restarted = read_in(&Usage::new("host".into()), dirs(), state.path()).await;
    assert_eq!(restarted, fresh(dirs()).await);
    // And what the restart kept answers the next restart.
    assert_eq!(
        read_in(&Usage::new("host".into()), dirs(), state.path()).await,
        restarted
    );
}

#[tokio::test]
async fn another_parsers_cache_is_read_again_and_removed() {
    let root = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    transcripts(root.path());
    let dirs = || resolved(root.path());
    read_in(&Usage::new("host".into()), dirs(), state.path()).await;
    rewrite_keeping_size_and_mtime(&root.path().join("projects/p1/s1.jsonl"));

    // Version 3 had no file identity. Even this release must discard its old scans.
    let cache = state.path().join("usage-cache");
    let version = std::fs::read_dir(&cache).unwrap().next().unwrap().unwrap();
    let older = cache.join(format!("v3-{}", env!("CARGO_PKG_VERSION")));
    std::fs::rename(version.path(), &older).unwrap();

    let restarted = read_in(&Usage::new("host".into()), dirs(), state.path()).await;
    assert_eq!(restarted, fresh(dirs()).await);
    assert!(!older.exists());
}

#[tokio::test]
async fn a_damaged_cache_is_read_again_without_an_error() {
    let root = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    transcripts(root.path());
    let dirs = || resolved(root.path());
    read_in(&Usage::new("host".into()), dirs(), state.path()).await;
    rewrite_keeping_size_and_mtime(&root.path().join("projects/p1/s1.jsonl"));
    let entries = cache_files(state.path());
    assert!(!entries.is_empty());
    for entry in &entries {
        std::fs::write(entry, b"{\"path\": not json").unwrap();
    }

    let restarted = read_in(&Usage::new("host".into()), dirs(), state.path()).await;
    assert_eq!(restarted, fresh(dirs()).await);
    // The damage left no mark on the answer: the broken transcript line is all it reports.
    assert_eq!(restarted["sources"][0]["malformedRecords"], 1);
}

#[tokio::test]
async fn an_entry_lost_or_damaged_while_the_server_runs_is_read_again() {
    let root = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    transcripts(root.path());
    let dirs = || resolved(root.path());
    let usage = Usage::new("host".into());
    let first = read_in(&usage, dirs(), state.path()).await;
    let entries = cache_files(state.path());
    let damage = || {
        for (index, entry) in entries.iter().enumerate() {
            if index % 2 == 0 {
                std::fs::remove_file(entry).unwrap();
            } else {
                // The first line still says what the transcript was read at.
                let text = std::fs::read_to_string(entry).unwrap();
                std::fs::write(entry, text.lines().next().unwrap()).unwrap();
            }
        }
    };

    damage();
    assert_eq!(read_in(&usage, dirs(), state.path()).await, first);
    // Reading them again kept them again.
    let restarted = Usage::new("host".into());
    rewrite_keeping_size_and_mtime(&root.path().join("projects/p1/s1.jsonl"));
    assert_eq!(read_in(&restarted, dirs(), state.path()).await, first);

    // A provisional answer comes from the entries alone, so without them it is a current one.
    damage();
    let provisional = UsageSummaryInput {
        provisional: Some(true),
        ..input(WINDOW.0, WINDOW.1)
    };
    let current = usage
        .summary_offline_in(provisional, dirs(), state.path())
        .await
        .unwrap();
    assert!(
        current
            .sources
            .iter()
            .all(|source| source.refreshing.is_none())
    );
    assert_eq!(comparable(current), fresh(dirs()).await);
}

#[tokio::test]
async fn what_the_disk_does_not_take_stays_in_memory_until_it_does() {
    let root = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    transcripts(root.path());
    let dirs = || resolved(root.path());
    // A file where the cache's folder goes refuses every write.
    let blocked = state.path().join("usage-cache");
    std::fs::write(&blocked, b"").unwrap();
    let usage = Usage::new("host".into());
    let first = read_in(&usage, dirs(), state.path()).await;
    assert_eq!(first, fresh(dirs()).await);

    // Unchanged by size and mtime, so what is in memory answers.
    rewrite_keeping_size_and_mtime(&root.path().join("projects/p1/s1.jsonl"));
    assert_eq!(read_in(&usage, dirs(), state.path()).await, first);

    std::fs::remove_file(&blocked).unwrap();
    assert_eq!(read_in(&usage, dirs(), state.path()).await, first);
    assert_eq!(cache_files(state.path()).len(), 6);
    assert_eq!(
        read_in(&Usage::new("host".into()), dirs(), state.path()).await,
        first
    );
}

#[tokio::test]
async fn the_cache_forgets_a_transcript_that_is_gone() {
    let root = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    transcripts(root.path());
    let dirs = || resolved(root.path());
    let usage = Usage::new("host".into());
    read_in(&usage, dirs(), state.path()).await;
    let kept = cache_files(state.path()).len();
    assert_eq!(kept, 6);

    std::fs::remove_file(root.path().join("projects/p1/s2.jsonl")).unwrap();
    read_in(&usage, dirs(), state.path()).await;
    assert_eq!(cache_files(state.path()).len(), kept - 1);

    // One that went while the server was stopped goes at the next start.
    std::fs::remove_file(root.path().join("projects/p1/s1.jsonl")).unwrap();
    std::fs::remove_dir_all(root.path().join("sessions")).unwrap();
    let restarted = read_in(&Usage::new("host".into()), dirs(), state.path()).await;
    assert_eq!(cache_files(state.path()).len(), 1);
    assert_eq!(restarted["sources"][1]["status"], SOURCE_MISSING);
}

fn archive(path: &Path, data: &[u8]) {
    std::fs::write(path, zstd::encode_all(data, 1).unwrap()).unwrap();
}

#[tokio::test]
async fn archives_match_plain_transcripts_and_do_not_double_count_copies() {
    let root = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let plain = root.path().join("session.jsonl");
    let compressed = plain.with_extension("jsonl.zst");
    let usage = Usage::new("host".into());
    for (format, lines) in [
        (
            Format::Claude,
            vec![claude(
                "2026-03-01T01:00:00Z",
                "a",
                "opus",
                "1",
                [10, 2, 3, 23],
            )],
        ),
        (
            Format::Codex,
            vec![
                codex_meta("a"),
                codex_turn("gpt-5.5"),
                codex_count("2026-03-01T01:00:00Z", [10, 2, 23, 1], [10, 2, 23, 1]),
            ],
        ),
    ] {
        let dirs = || folders(&[(format, root.path())]);
        // CRLF and a complete last event without a newline.
        let text = lines
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\r\n");
        std::fs::write(&plain, &text).unwrap();
        let expected = read_in(&usage, dirs(), state.path()).await;
        assert_eq!(expected["buckets"][0]["records"], 1);
        archive(&compressed, text.as_bytes());
        let both = read_in(&usage, dirs(), state.path()).await;
        assert_eq!(both["buckets"], expected["buckets"]);
        assert_eq!(both["sources"][0]["scannedFiles"], 2);
        std::fs::remove_file(&plain).unwrap();
        assert_eq!(read_in(&usage, dirs(), state.path()).await, expected);
        assert_eq!(
            read_in(&Usage::new("host".into()), dirs(), state.path()).await,
            expected
        );
        std::fs::remove_file(&compressed).unwrap();
    }
}

#[tokio::test]
async fn a_broken_archive_keeps_the_last_read_and_retries_after_restart() {
    let root = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let path = root.path().join("session.jsonl.zst");
    let dirs = || folders(&[(Format::Codex, root.path())]);
    let usage = Usage::new("host".into());
    let rollout = |output| {
        format!(
            "{}\n{}\n{}\n",
            codex_meta("a"),
            codex_turn("gpt-5.5"),
            codex_count(
                "2026-03-01T01:00:00Z",
                [10, 0, output, 0],
                [10, 0, output, 0]
            )
        )
    };
    std::fs::write(root.path().join("unfinished.jsonl.zst.tmp"), b"bad").unwrap();
    std::fs::write(&path, b"bad").unwrap();
    let broken = read_in(&usage, dirs(), state.path()).await;
    assert_eq!(broken["sources"][0]["status"], SOURCE_PARTIAL);
    assert_eq!(broken["buckets"], json!([]));

    archive(&path, rollout(23).as_bytes());
    let first = read_in(&usage, dirs(), state.path()).await;
    assert_eq!(first["sources"][0]["status"], SOURCE_OK);
    assert_eq!(first["buckets"][0]["totals"]["outputTokens"], 23);
    // The first frame is valid but different. No part of a torn replacement may be committed.
    let mut bytes = zstd::encode_all(rollout(42).as_bytes(), 1).unwrap();
    bytes.extend(zstd::encode_all(b"another frame\n".as_slice(), 1).unwrap());
    bytes.pop();
    std::fs::write(&path, bytes).unwrap();
    let stale = read_in(&usage, dirs(), state.path()).await;
    assert_eq!(stale["sources"][0]["status"], SOURCE_PARTIAL);
    assert_eq!(stale["buckets"], first["buckets"]);
    let restarted = Usage::new("host".into());
    assert_eq!(read_in(&restarted, dirs(), state.path()).await, stale);
    archive(&path, format!("{}more text\n", rollout(12345)).as_bytes());
    let changed = read_in(&restarted, dirs(), state.path()).await;
    assert_eq!(changed["sources"][0]["status"], SOURCE_OK);
    assert_eq!(changed["buckets"][0]["totals"]["outputTokens"], 12345);
    assert_eq!(changed, fresh(dirs()).await);
}

#[tokio::test]
async fn an_oversized_archive_line_is_partial_and_a_replacement_recovers() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("session.jsonl.zst");
    let dirs = || folders(&[(Format::Claude, root.path())]);
    let usage = Usage::new("host".into());
    let message = claude("2026-03-01T01:00:00Z", "a", "opus", "1", [10, 0, 0, 23]);
    let mut encoder = zstd::Encoder::new(File::create(&path).unwrap(), 1).unwrap();
    writeln!(encoder, "{message}").unwrap();
    std::io::copy(
        &mut std::io::repeat(b'x').take(16 * 1024 * 1024 + 1),
        &mut encoder,
    )
    .unwrap();
    drop(encoder.finish().unwrap());
    let partial = read(&usage, dirs()).await;
    assert_eq!(partial["sources"][0]["status"], SOURCE_PARTIAL);
    assert_eq!(partial["buckets"], json!([]));

    archive(&path, message.to_string().as_bytes());
    let recovered = read(&usage, dirs()).await;
    assert_eq!(recovered["sources"][0]["status"], SOURCE_OK);
    assert_eq!(recovered["buckets"][0]["records"], 1);
}
