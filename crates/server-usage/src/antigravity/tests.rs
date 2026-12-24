//! What tern decides about Antigravity's usage, on fake conversation databases.

use std::path::{Path, PathBuf};

use rusqlite::Connection;
use serde_json::json;
use tern_protocol::usage::{
    SOURCE_MISSING, SOURCE_OK, SOURCE_PARTIAL, UsageSummary, UsageSummaryInput, UsageTokenTotals,
};

use crate::Usage;
use crate::sources::{self, Instance, Resolved};

fn varint(mut value: u64, out: &mut Vec<u8>) {
    while value >= 0x80 {
        out.push((value as u8) | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

/// A protobuf message from `(field, value)` pairs.
enum F<'a> {
    N(u64, u64),
    B(u64, Vec<u8>),
    S(u64, &'a str),
}

fn message(fields: &[F<'_>]) -> Vec<u8> {
    let mut out = Vec::new();
    for field in fields {
        match field {
            F::N(number, value) => {
                varint(number << 3, &mut out);
                varint(*value, &mut out);
            }
            F::B(number, bytes) => {
                varint((number << 3) | 2, &mut out);
                varint(bytes.len() as u64, &mut out);
                out.extend_from_slice(bytes);
            }
            F::S(number, text) => {
                varint((number << 3) | 2, &mut out);
                varint(text.len() as u64, &mut out);
                out.extend_from_slice(text.as_bytes());
            }
        }
    }
    out
}

/// 2026-12-10T01:00:00Z plus `minutes`.
fn at(minutes: u64) -> Vec<u8> {
    message(&[F::N(1, 1_796_864_400 + minutes * 60)])
}

/// A call's usage: model id, uncached input, output, call id.
fn usage(model_id: u64, input: u64, output: u64, call: &str) -> Vec<u8> {
    let mut fields = vec![F::N(1, model_id), F::N(2, input), F::N(3, output)];
    if !call.is_empty() {
        fields.push(F::S(11, call));
    }
    message(&fields)
}

/// A generation row: its model id and display name, time and usage.
fn generation(model_id: u64, name: &str, minutes: u64, usage: Vec<u8>) -> Vec<u8> {
    let data = message(&[
        F::N(3, model_id),
        F::S(19, name),
        F::B(4, usage),
        F::B(9, message(&[F::B(4, at(minutes))])),
    ]);
    message(&[F::B(1, data)])
}

/// A step row: its model, time, usage and retries' usage.
fn step(model_id: u64, name: &str, minutes: u64, usage: Vec<u8>, retries: &[Vec<u8>]) -> Vec<u8> {
    let mut fields = vec![
        F::B(24, message(&[F::N(1, model_id), F::S(12, name)])),
        F::B(8, at(minutes)),
        F::B(9, usage),
    ];
    for retry in retries {
        fields.push(F::B(28, message(&[F::B(2, retry.clone())])));
    }
    message(&fields)
}

fn database(path: &Path, generations: &[Vec<u8>], steps: &[Vec<u8>]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let connection = Connection::open(path).unwrap();
    connection
        .execute_batch(
            "CREATE TABLE gen_metadata (idx INTEGER PRIMARY KEY, data BLOB);
             CREATE TABLE steps (idx INTEGER PRIMARY KEY, metadata BLOB);",
        )
        .unwrap();
    for (idx, data) in generations.iter().enumerate() {
        connection
            .execute(
                "INSERT INTO gen_metadata VALUES (?1, ?2)",
                (idx as i64, data),
            )
            .unwrap();
    }
    for (idx, data) in steps.iter().enumerate() {
        connection
            .execute("INSERT INTO steps VALUES (?1, ?2)", (idx as i64, data))
            .unwrap();
    }
}

fn input() -> UsageSummaryInput {
    serde_json::from_value(json!({
        "sinceDay": "2026-12-10",
        "untilDay": "2026-12-10",
        "timeZone": "UTC",
    }))
    .unwrap()
}

async fn summary(dirs: &[PathBuf]) -> UsageSummary {
    Usage::new("host".into())
        .summary_offline(
            input(),
            Resolved {
                antigravity: dirs.to_vec(),
                ..Resolved::default()
            },
            Default::default(),
        )
        .await
        .unwrap()
}

fn totals(input: u64, output: u64) -> UsageTokenTotals {
    UsageTokenTotals {
        uncached_input_tokens: input,
        output_tokens: output,
        ..UsageTokenTotals::default()
    }
}

#[tokio::test]
async fn counts_a_call_once_across_rows_and_stores_and_a_retry_apart() {
    let root = tempfile::tempdir().unwrap();
    let cli = root.path().join("cli/conversations");
    let ide = root.path().join("ide/conversations");
    // The call's generation row reported less than its step row did by the end.
    database(
        &cli.join("one.db"),
        &[generation(
            333,
            "Claude 4.5 Sonnet (Thinking)",
            0,
            usage(333, 10, 5, "call-1"),
        )],
        &[step(
            333,
            "Claude 4.5 Sonnet (Thinking)",
            0,
            usage(333, 10, 7, "call-1"),
            &[usage(1402, 3, 2, "call-2")],
        )],
    );
    // The IDE keeps a copy of the same call.
    database(
        &ide.join("copy.db"),
        &[],
        &[step(333, "", 1, usage(333, 10, 7, "call-1"), &[])],
    );
    let answer = summary(&[cli, ide]).await;

    let models: Vec<(&str, UsageTokenTotals, u64)> = answer
        .buckets
        .iter()
        .map(|bucket| (bucket.model.as_str(), bucket.totals, bucket.records))
        .collect();
    assert_eq!(
        models,
        [
            // The retry ran on another model, named by its id.
            ("claude-opus-5-5", totals(3, 2), 1),
            // A display name as a model id; the copy in the IDE's store is the same call.
            ("claude-sonnet-4-5-thinking", totals(10, 7), 1),
        ]
    );
    assert!(
        answer
            .buckets
            .iter()
            .all(|bucket| bucket.provider == "antigravity")
    );
    let statuses: Vec<(&str, u64, u64)> = answer
        .sources
        .iter()
        .map(|source| {
            (
                source.status.as_str(),
                source.scanned_files,
                source.skipped_files,
            )
        })
        .collect();
    // The copy's folder keeps nothing: the call counts where it was first found.
    assert_eq!(statuses, [(SOURCE_OK, 1, 0), (SOURCE_OK, 0, 0)]);
}

#[tokio::test]
async fn names_a_bare_model_id_from_another_conversation_or_the_known_ids() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("conversations");
    database(
        &dir.join("a.db"),
        &[generation(9001, "Gemini 9 Pro", 0, usage(9001, 1, 1, "a"))],
        &[],
    );
    database(
        &dir.join("b.db"),
        &[],
        &[
            step(9001, "", 1, usage(9001, 2, 2, "b"), &[]),
            step(246, "", 2, usage(246, 3, 3, "c"), &[]),
            step(7777, "", 3, usage(7777, 4, 4, "d"), &[]),
        ],
    );
    let answer = summary(&[dir]).await;
    let models: Vec<(&str, u64)> = answer
        .buckets
        .iter()
        .map(|bucket| (bucket.model.as_str(), bucket.totals.total()))
        .collect();
    assert_eq!(
        models,
        [
            ("antigravity-model-7777", 8),
            ("gemini-2.5-pro", 6),
            ("gemini-9-pro", 6),
        ]
    );
    assert_eq!(answer.sources[0].distinct_sessions, 2);
}

#[tokio::test]
async fn says_what_could_not_be_read_and_skips_other_databases() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("conversations");
    database(
        &dir.join("good.db"),
        &[generation(246, "", 0, usage(246, 1, 1, "a"))],
        &[],
    );
    // The CLI's index of summaries is not a conversation.
    Connection::open(dir.join("conversation_summaries.db"))
        .unwrap()
        .execute_batch("CREATE TABLE summaries (id TEXT)")
        .unwrap();
    // A row whose metadata is not protobuf.
    let broken = dir.join("broken.db");
    database(&broken, &[vec![0xff, 0xff]], &[]);
    let answer = summary(&[dir, root.path().join("nowhere")]).await;
    assert_eq!(answer.buckets.len(), 1);
    let source = &answer.sources[0];
    assert_eq!(source.status, SOURCE_PARTIAL);
    assert_eq!(
        source.message.as_deref(),
        Some("Some Antigravity history could not be read.")
    );
    assert_eq!(answer.sources[1].status, SOURCE_MISSING);
}

#[tokio::test]
async fn keeps_unchanged_conversations_on_disk_until_they_are_gone() {
    let root = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let dir = root.path().join("conversations");
    let conversation = |name: &str, minutes| {
        database(
            &dir.join(name),
            &[generation(
                9001,
                "Gemini 9 Pro",
                minutes,
                usage(9001, 1, 1, name),
            )],
            &[],
        );
    };
    let models = async |usage: &Usage| {
        let resolved = Resolved {
            antigravity: vec![dir.clone()],
            ..Resolved::default()
        };
        let answer = usage
            .summary_offline_in(input(), resolved, state.path())
            .await
            .unwrap();
        let models: Vec<(String, u64)> = answer
            .buckets
            .into_iter()
            .map(|bucket| (bucket.model, bucket.records))
            .collect();
        models
    };
    let entries = || -> Vec<PathBuf> {
        let kept = crate::cache::Store::new(state.path()).conversations_dir();
        let entries = std::fs::read_dir(kept).unwrap();
        entries.map(|entry| entry.unwrap().path()).collect()
    };
    conversation("one.db", 0);
    let usage = Usage::new("host".into());
    assert_eq!(models(&usage).await, [("gemini-9-pro".into(), 1)]);

    // The server that read it and the next one both answer from the entry.
    let entry = entries().pop().unwrap();
    let text = std::fs::read_to_string(&entry).unwrap();
    std::fs::write(&entry, text.replace("gemini-9-pro", "gemini-8-pro")).unwrap();
    let restarted = Usage::new("host".into());
    for usage in [&usage, &restarted] {
        assert_eq!(models(usage).await, [("gemini-8-pro".into(), 1)]);
    }

    // A damaged entry is read again, and one whose conversation went away goes with it.
    std::fs::write(&entry, text.lines().next().unwrap()).unwrap();
    conversation("two.db", 1);
    assert_eq!(models(&usage).await, [("gemini-9-pro".into(), 2)]);
    assert_eq!(entries().len(), 2);
    std::fs::remove_file(dir.join("one.db")).unwrap();
    assert_eq!(models(&usage).await, [("gemini-9-pro".into(), 1)]);
    assert_eq!(entries().len(), 1);
}

#[test]
fn reads_allowed_profiles_and_never_an_unread_instances_profile() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("home");
    let state = root.path().join("userdata");
    let profiles = state.join("providers/antigravity");
    let key = |id: &str| {
        use sha2::{Digest, Sha256};
        Sha256::digest(id.as_bytes())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    };
    for profile in [key("antigravity"), key("antigravity-off"), "removed".into()] {
        std::fs::create_dir_all(profiles.join(profile).join("antigravity-acp/conversations"))
            .unwrap();
    }
    let data = root.path().join("data");
    std::fs::create_dir_all(data.join("conversations")).unwrap();
    let environment = std::collections::HashMap::from([(
        "ANTIGRAVITY_DATA_DIR".to_owned(),
        format!("{}, ", data.display()),
    )]);
    let instance = |id: &str, entry: serde_json::Value, enabled: bool| Instance {
        id: id.into(),
        entry,
        enabled,
    };
    let resolved = sources::resolve(
        &[
            instance(
                "antigravity",
                json!({ "driver": "antigravity", "usageAccess": "allowed" }),
                true,
            ),
            instance(
                "antigravity-off",
                json!({ "driver": "antigravity", "usageAccess": "allowed" }),
                false,
            ),
            instance("antigravity-new", json!({ "driver": "antigravity" }), true),
        ],
        &sources::Host {
            home: &home,
            cwd: root.path(),
            environment: &environment,
            state_dir: &state,
        },
    );
    let canonical = |path: PathBuf| tern_server_paths::canonicalize(path).unwrap();
    assert_eq!(
        resolved.antigravity,
        [
            canonical(data.join("conversations")),
            canonical(
                profiles
                    .join(key("antigravity"))
                    .join("antigravity-acp/conversations")
            ),
            // A removed instance's profile keeps its history.
            canonical(profiles.join("removed/antigravity-acp/conversations")),
        ]
    );
    assert_eq!(resolved.access_requests.len(), 1);
    assert_eq!(resolved.access_requests[0].instance_id, "antigravity-new");
    assert!(resolved.access_requests[0].paths.is_empty());
}

/// tern reads the fake conversations in `tests/fixtures/transcripts/antigravity` as an upstream
/// server did when they were recorded
/// (`crates/protocol/tests/fixtures/usage-summary-antigravity.jsonl`): the same folders in the
/// same order, the same calls counted once, the same model names, days and sessions.
#[tokio::test]
async fn sums_as_the_recorded_upstream_answer() {
    let fixtures =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/transcripts/antigravity");
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("home");
    crate::tests::copy_tree(&fixtures, &home.join(".gemini/antigravity-cli"));
    let environment = std::collections::HashMap::new();
    let resolved = sources::resolve(
        &[Instance {
            id: "antigravity".into(),
            entry: json!({ "driver": "antigravity", "enabled": true, "usageAccess": "allowed" }),
            enabled: true,
        }],
        &sources::Host {
            home: &home,
            cwd: root.path(),
            environment: &environment,
            state_dir: &root.path().join("base/userdata"),
        },
    );
    let frames: Vec<serde_json::Value> =
        include_str!("../../../protocol/tests/fixtures/usage-summary-antigravity.jsonl")
            .lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
            .map(|line| serde_json::from_str(line["frame"].as_str().unwrap()).unwrap())
            .collect();
    let request: UsageSummaryInput = serde_json::from_value(frames[0]["payload"].clone()).unwrap();
    let theirs: UsageSummary = serde_json::from_value(frames[1]["exit"]["value"].clone()).unwrap();
    let ours = Usage::new("host".into())
        .summary_offline(request, resolved, Default::default())
        .await
        .unwrap();
    assert_eq!(crate::tests::counted(&ours), crate::tests::counted(&theirs));
    let folders = |summary: &UsageSummary| -> Vec<String> {
        summary
            .sources
            .iter()
            .map(|source| {
                let path = source.fingerprint.resolved_home_path.replace('\\', "/");
                path[path.find("/home/").or_else(|| path.find("/base/")).unwrap()..].to_owned()
            })
            .collect()
    };
    assert_eq!(folders(&ours), folders(&theirs));
}
