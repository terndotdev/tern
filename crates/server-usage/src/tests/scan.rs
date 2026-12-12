//! What the scan decides when it reads transcripts several at a time and keeps them on disk:
//! the same answer as reading them one after another, from the cache only while a transcript
//! keeps its size and mtime, and read again when the cache is from another parser or damaged.

use std::fs::File;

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

fn cache_files(state: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for version in std::fs::read_dir(state.join("usage-cache")).unwrap() {
        for entry in std::fs::read_dir(version.unwrap().path()).unwrap() {
            found.push(entry.unwrap().path());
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

    // As an older tern or parser left it.
    let cache = state.path().join("usage-cache");
    let version = std::fs::read_dir(&cache).unwrap().next().unwrap().unwrap();
    let older = cache.join("v0-older");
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
