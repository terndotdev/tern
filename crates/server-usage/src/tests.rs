//! What tern decides about usage, on fake transcripts in a temporary folder.

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use tern_protocol::usage::{
    COST_MODEL_PRICED, COST_PROVIDER_REPORTED, COST_UNPRICED, PRICING_FRESH, READ_INVALID_WINDOW,
    SOURCE_MISSING, SOURCE_OK, SOURCE_PARTIAL, UsageBucket, UsageModelFilter, UsageModelPrices,
    UsageModelSelector, UsageResolution, UsageSummary, UsageSummaryInput, UsageTokenTotals,
};
use tern_server_paths::testing::local;

use crate::Usage;
use crate::price_catalog::Snapshot;
use crate::sources::{self, Folder, Instance, Resolved};
use crate::transcript::Format;

mod history;
mod refresh;
mod scan;

fn input(since_day: &str, until_day: &str) -> UsageSummaryInput {
    UsageSummaryInput {
        since_day: since_day.into(),
        until_day: until_day.into(),
        time_zone: "Asia/Seoul".into(),
        resolution: None,
        since_time: None,
        until_time: None,
        await_refresh: None,
        provisional: None,
        model_filter: None,
    }
}

fn folders(folders: &[(Format, &Path)]) -> Resolved {
    Resolved {
        folders: folders
            .iter()
            .map(|(format, dir)| Folder {
                format: *format,
                dir: dir.to_path_buf(),
            })
            .collect(),
        antigravity: Vec::new(),
        access_requests: Vec::new(),
    }
}

fn write_lines(path: &Path, lines: &[Value]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let text: String = lines.iter().map(|line| format!("{line}\n")).collect();
    std::fs::write(path, text).unwrap();
}

fn append(path: &Path, text: &str) {
    let mut file = std::fs::OpenOptions::new().append(true).open(path).unwrap();
    file.write_all(text.as_bytes()).unwrap();
}

/// A Claude assistant message: input, cache read, cache write and output tokens.
fn claude(
    at: &str,
    session: &str,
    model: &str,
    id: &str,
    [input, read, write, output]: [u64; 4],
) -> Value {
    json!({
        "type": "assistant",
        "timestamp": at,
        "sessionId": session,
        "requestId": format!("req-{id}"),
        "message": {
            "id": format!("msg-{id}"),
            "model": model,
            "usage": {
                "input_tokens": input,
                "cache_read_input_tokens": read,
                "cache_creation_input_tokens": write,
                "output_tokens": output,
            },
        },
    })
}

fn totals([uncached, cached, created, output, reasoning]: [u64; 5]) -> UsageTokenTotals {
    UsageTokenTotals {
        uncached_input_tokens: uncached,
        cached_input_tokens: cached,
        cache_creation_tokens: created,
        output_tokens: output,
        reasoning_tokens: reasoning,
    }
}

fn bucket<'a>(summary: &'a UsageSummary, day: &str, model: &str) -> &'a UsageBucket {
    summary
        .buckets
        .iter()
        .find(|bucket| bucket.day == day && bucket.model == model)
        .unwrap_or_else(|| panic!("no {day} {model} bucket in {:#?}", summary.buckets))
}

async fn summary(usage: &Usage, input: UsageSummaryInput, resolved: Resolved) -> UsageSummary {
    usage
        .summary_offline(input, resolved, Default::default())
        .await
        .expect("a summary")
}

#[tokio::test]
async fn reprices_cached_records_after_mapping_override_and_reset() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("app/synthetic.jsonl");
    let at = "2026-12-10T01:00:00Z";
    let mut preview = claude(at, "a", "preview", "one", [10, 100, 20, 5]);
    preview["costUSD"] = json!(2.0);
    preview["message"]["usage"]["speed"] = json!("fast");
    write_lines(
        &path,
        &[preview, claude(at, "a", "example", "two", [10, 0, 0, 5])],
    );
    let original = std::fs::read(&path).unwrap();
    let usage = Usage::new("host".into());
    let day = "2026-12-10";
    let request = input(day, day);
    let read = |request, snapshot, prices| {
        usage.summary_offline_with_prices(
            request,
            folders(&[(Format::Claude, root.path())]),
            snapshot,
            prices,
        )
    };
    let catalog = || {
        Snapshot::synthetic(json!({
            "example": { "input_cost_per_token": 0.001, "output_cost_per_token": 0.002 }
        }))
    };
    let initial = read(request.clone(), catalog(), UsageModelPrices::default())
        .await
        .unwrap();
    assert_eq!(
        bucket(&initial, day, "preview").cost_source,
        COST_PROVIDER_REPORTED
    );
    assert_eq!(bucket(&initial, day, "preview").cost_usd, 2.0);
    assert!((bucket(&initial, day, "example").cost_usd - 0.020).abs() < 1e-12);

    let mut settings: UsageModelPrices = serde_json::from_value(json!({
        "usageModelAliases": {"preview": "example"}
    }))
    .unwrap();
    let mapped = read(request.clone(), catalog(), settings.clone())
        .await
        .unwrap();
    let model = bucket(&mapped, day, "example");
    assert_eq!(mapped.buckets.len(), 1);
    assert_eq!(model.records, 2);
    assert!((model.cost_usd - 2.020).abs() < 1e-12);

    settings.usage_price_overrides = serde_json::from_value(json!({
        "example": {
            "inputCostPerMillionTokens": 1000,
            "outputCostPerMillionTokens": 3000,
            "cacheReadCostPerMillionTokens": 0
        },
        "preview": {"inputCostPerMillionTokens": 0, "outputCostPerMillionTokens": 0}
    }))
    .unwrap();
    let mut filtered = request.clone();
    filtered.model_filter = Some(UsageModelFilter {
        include: Some(vec![UsageModelSelector {
            model: "preview".into(),
            provider: None,
        }]),
        exclude: None,
    });
    let overridden = read(filtered, Snapshot::Unavailable, settings)
        .await
        .unwrap();
    let model = bucket(&overridden, day, "example");
    assert_eq!(overridden.buckets.len(), 1);
    assert_eq!(model.records, 1);
    assert_eq!(model.totals, totals([10, 100, 20, 5, 0]));
    assert_eq!(model.cost_source, COST_MODEL_PRICED);
    assert!((model.cost_usd - 0.045).abs() < 1e-12);
    assert!((model.cache_savings_usd - 0.10).abs() < 1e-12);
    assert_eq!(model.speed_premium_usd, Some(0.0));
    let categories = model.category_cost_usd.as_ref().unwrap();
    assert_eq!(
        (
            categories.input,
            categories.output,
            categories.cache_read,
            categories.cache_write
        ),
        (0.01, 0.015, 0.0, 0.02)
    );

    let reset = read(request, catalog(), UsageModelPrices::default())
        .await
        .unwrap();
    assert_eq!(reset.buckets, initial.buckets);
    assert_eq!(std::fs::read(&path).unwrap(), original);
}

#[tokio::test]
async fn prices_deduplicated_records_and_counts_only_unknown_cost_as_unpriced() {
    let root = tempfile::tempdir().unwrap();
    let at = "2026-12-10T01:00:00Z";
    let mut partial = claude(at, "first", "example", "shared", [10, 100, 0, 0]);
    partial["message"]["usage"]["speed"] = json!("fast");
    let mut complete = claude(at, "second", "example", "shared", [10, 100, 20, 5]);
    complete["message"]["usage"]["speed"] = json!("fast");
    let mut reported = claude(at, "second", "reported", "reported", [1, 2, 3, 4]);
    reported["costUSD"] = json!(0.0);
    write_lines(&root.path().join("app/a.jsonl"), &[partial]);
    write_lines(
        &root.path().join("app/b.jsonl"),
        &[
            complete,
            reported,
            claude(at, "second", "free", "free", [1, 2, 3, 4]),
            claude(at, "second", "unknown", "unknown", [5, 6, 7, 8]),
        ],
    );
    let catalog = Snapshot::synthetic(json!({
        "example": {
            "input_cost_per_token": 0.001,
            "output_cost_per_token": 0.003,
            "cache_read_input_token_cost": 0.0001,
            "cache_creation_input_token_cost": 0.002,
            "provider_specific_entry": { "fast": 2 }
        },
        "free": { "input_cost_per_token": 0, "output_cost_per_token": 0 },
    }));
    let answer = Usage::new("host".into())
        .summary_offline(
            input("2026-12-10", "2026-12-10"),
            folders(&[(Format::Claude, root.path())]),
            catalog,
        )
        .await
        .unwrap();

    assert_eq!(answer.pricing.status, PRICING_FRESH);
    assert_eq!(answer.pricing.known_models, 2);
    let example = bucket(&answer, "2026-12-10", "example");
    assert_eq!(example.records, 1);
    assert_eq!(example.totals, totals([10, 100, 20, 5, 0]));
    assert_eq!(example.cost_source, COST_MODEL_PRICED);
    assert!((example.cost_usd - 0.150).abs() < 1e-12);
    assert!((example.cache_savings_usd - 0.180).abs() < 1e-12);
    assert_eq!(example.fast_cost_usd, Some(0.150));
    assert_eq!(example.speed_premium_usd, Some(0.075));
    assert_eq!(example.category_cost_usd.unwrap().cache_write, 0.080);

    let free = bucket(&answer, "2026-12-10", "free");
    assert_eq!(free.cost_source, COST_MODEL_PRICED);
    assert_eq!(free.cost_usd, 0.0);
    assert_eq!(free.unpriced_tokens, Some(0));
    assert_eq!(free.category_cost_usd, Some(Default::default()));
    let reported = bucket(&answer, "2026-12-10", "reported");
    assert_eq!(reported.cost_source, COST_PROVIDER_REPORTED);
    assert_eq!(reported.unpriced_records, 0);
    assert_eq!(reported.category_cost_usd, None);
    let unknown = bucket(&answer, "2026-12-10", "unknown");
    assert_eq!(unknown.cost_source, COST_UNPRICED);
    assert_eq!(unknown.unpriced_records, 1);
    assert_eq!(unknown.unpriced_tokens, Some(26));
}

#[tokio::test]
async fn sums_claude_by_day_in_the_zone_and_by_model_with_sessions() {
    let root = tempfile::tempdir().unwrap();
    let projects = root.path().join("projects");
    write_lines(
        &projects.join("app/session-a.jsonl"),
        &[
            json!({ "type": "user", "timestamp": "2026-12-10T01:00:00Z", "message": { "content": "hi" } }),
            // 23:30 UTC on the 9th is the 10th in Seoul.
            claude(
                "2026-12-09T23:30:00Z",
                "a",
                "claude-opus-5-5",
                "1",
                [10, 100, 20, 5],
            ),
            claude(
                "2026-12-10T02:00:00Z",
                "a",
                "claude-sonnet-5-5",
                "2",
                [1, 2, 3, 4],
            ),
            // The next day in Seoul.
            claude(
                "2026-12-10T16:00:00Z",
                "a",
                "claude-opus-5-5",
                "3",
                [7, 0, 0, 3],
            ),
        ],
    );
    write_lines(
        &projects.join("api/session-b.jsonl"),
        &[claude(
            "2026-12-10T03:00:00Z",
            "b",
            "claude-opus-5-5",
            "4",
            [5, 0, 0, 5],
        )],
    );
    let usage = Usage::new("host".into());
    let answer = summary(
        &usage,
        input("2026-12-10", "2026-12-11"),
        folders(&[(Format::Claude, &projects)]),
    )
    .await;

    let opus = bucket(&answer, "2026-12-10", "claude-opus-5-5");
    assert_eq!(opus.totals, totals([15, 100, 20, 10, 0]));
    assert_eq!((opus.records, opus.sessions), (2, 2));
    assert_eq!(opus.provider, "claude");
    let sonnet = bucket(&answer, "2026-12-10", "claude-sonnet-5-5");
    assert_eq!(sonnet.totals, totals([1, 2, 3, 4, 0]));
    assert_eq!(
        bucket(&answer, "2026-12-11", "claude-opus-5-5").totals,
        totals([7, 0, 0, 3, 0])
    );
    assert_eq!(answer.buckets.len(), 3);

    let source = &answer.sources[0];
    assert_eq!(source.status, SOURCE_OK);
    assert_eq!((source.scanned_files, source.distinct_sessions), (2, 2));
    assert_eq!(source.fingerprint.host_id, "host");
}

#[tokio::test]
async fn counts_copies_of_one_claude_message_once_with_the_largest_counts() {
    let root = tempfile::tempdir().unwrap();
    let projects = root.path().join("projects");
    // Claude Code writes a message once per content block, and a resumed session copies it
    // into a new transcript.
    write_lines(
        &projects.join("p/first.jsonl"),
        &[
            claude(
                "2026-12-10T01:00:00Z",
                "a",
                "claude-opus-5-5",
                "1",
                [10, 0, 0, 1],
            ),
            claude(
                "2026-12-10T01:00:01Z",
                "a",
                "claude-opus-5-5",
                "1",
                [10, 0, 0, 30],
            ),
        ],
    );
    write_lines(
        &projects.join("p/resumed.jsonl"),
        &[
            claude(
                "2026-12-10T01:00:01Z",
                "c",
                "claude-opus-5-5",
                "1",
                [10, 0, 0, 30],
            ),
            claude(
                "2026-12-10T02:00:00Z",
                "c",
                "claude-opus-5-5",
                "2",
                [1, 0, 0, 1],
            ),
        ],
    );
    let usage = Usage::new("host".into());
    let answer = summary(
        &usage,
        input("2026-12-10", "2026-12-10"),
        folders(&[(Format::Claude, &projects)]),
    )
    .await;
    let opus = bucket(&answer, "2026-12-10", "claude-opus-5-5");
    assert_eq!(opus.totals, totals([11, 0, 0, 31, 0]));
    assert_eq!(opus.records, 2);
}

#[tokio::test]
async fn leaves_out_usage_before_the_window_and_old_files() {
    let root = tempfile::tempdir().unwrap();
    let projects = root.path().join("projects");
    write_lines(
        &projects.join("p/s.jsonl"),
        &[
            claude(
                "2026-11-01T01:00:00Z",
                "a",
                "claude-opus-5-5",
                "1",
                [1000, 0, 0, 1000],
            ),
            claude(
                "2026-12-10T01:00:00Z",
                "a",
                "claude-opus-5-5",
                "2",
                [1, 0, 0, 1],
            ),
        ],
    );
    let usage = Usage::new("host".into());
    let answer = summary(
        &usage,
        input("2026-12-10", "2026-12-10"),
        folders(&[(Format::Claude, &projects)]),
    )
    .await;
    assert_eq!(answer.buckets.len(), 1);
    assert_eq!(answer.buckets[0].totals, totals([1, 0, 0, 1, 0]));

    // A file last written well before the window is not opened at all.
    let file = std::fs::File::options()
        .write(true)
        .open(projects.join("p/s.jsonl"))
        .unwrap();
    let november = std::time::UNIX_EPOCH
        + std::time::Duration::from_millis(
            crate::record::parse_instant("2026-11-02T00:00:00Z").unwrap() as u64,
        );
    file.set_modified(november).unwrap();
    let later = summary(
        &usage,
        input("2026-12-10", "2026-12-10"),
        folders(&[(Format::Claude, &projects)]),
    )
    .await;
    assert!(later.buckets.is_empty());
    assert_eq!(later.sources[0].scanned_files, 0);
}

#[tokio::test]
async fn skips_and_counts_a_broken_claude_line() {
    let root = tempfile::tempdir().unwrap();
    let projects = root.path().join("projects");
    let path = projects.join("p/s.jsonl");
    write_lines(
        &path,
        &[claude(
            "2026-12-10T01:00:00Z",
            "a",
            "claude-opus-5-5",
            "1",
            [1, 0, 0, 1],
        )],
    );
    append(
        &path,
        "{\"type\":\"assistant\",\"timestamp\":\"2026-12-10T02:00:00Z\",\"message\":{\"usage\":{\"input_tokens\":5\n",
    );
    // An unfinished last line is still being written, not broken.
    append(
        &path,
        "{\"type\":\"assistant\",\"timestamp\":\"2026-12-10T03:00:00Z\",\"message\":{\"usage\"",
    );
    let usage = Usage::new("host".into());
    let answer = summary(
        &usage,
        input("2026-12-10", "2026-12-10"),
        folders(&[(Format::Claude, &projects)]),
    )
    .await;
    let source = &answer.sources[0];
    assert_eq!(source.malformed_records, 1);
    assert_eq!(source.status, SOURCE_PARTIAL);
    assert!(source.message.as_deref().unwrap().contains("1 malformed"));
    assert_eq!(answer.buckets[0].totals, totals([1, 0, 0, 1, 0]));
}

fn codex_meta(session: &str) -> Value {
    json!({ "type": "session_meta", "timestamp": "2026-12-10T00:00:00Z", "payload": { "id": session } })
}

fn codex_turn(model: &str) -> Value {
    json!({ "type": "turn_context", "timestamp": "2026-12-10T00:00:01Z", "payload": { "model": model } })
}

/// A Codex snapshot: the last request's input (cached part included), cached input, output and
/// reasoning, and the running totals.
fn codex_count(at: &str, last: [u64; 4], cumulative: [u64; 4]) -> Value {
    let usage = |[input, cached, output, reasoning]: [u64; 4]| {
        json!({
            "input_tokens": input,
            "cached_input_tokens": cached,
            "output_tokens": output,
            "reasoning_output_tokens": reasoning,
            "total_tokens": input + output,
        })
    };
    json!({
        "type": "event_msg",
        "timestamp": at,
        "payload": {
            "type": "token_count",
            "info": { "last_token_usage": usage(last), "total_token_usage": usage(cumulative) },
        },
    })
}

#[tokio::test]
async fn bills_codex_requests_once_and_counts_an_inconsistent_snapshot() {
    let root = tempfile::tempdir().unwrap();
    let sessions = root.path().join("sessions");
    write_lines(
        &sessions.join("2026/12/10/rollout-a.jsonl"),
        &[
            codex_meta("a"),
            codex_turn("gpt-5.5"),
            codex_count("2026-12-10T01:00:00Z", [100, 40, 10, 4], [100, 40, 10, 4]),
            // The same snapshot again is not another request.
            codex_count("2026-12-10T01:00:00Z", [100, 40, 10, 4], [100, 40, 10, 4]),
            codex_count("2026-12-10T01:01:00Z", [50, 0, 5, 0], [150, 40, 15, 4]),
            // Running totals that do not add up are skipped and counted.
            codex_count("2026-12-10T01:02:00Z", [10, 0, 1, 0], [999, 40, 15, 4]),
        ],
    );
    let usage = Usage::new("host".into());
    let answer = summary(
        &usage,
        input("2026-12-10", "2026-12-10"),
        folders(&[(Format::Codex, &sessions)]),
    )
    .await;
    let gpt = bucket(&answer, "2026-12-10", "gpt-5.5");
    // Input counts its cached part; tern shows the uncached part apart from it.
    assert_eq!(gpt.totals, totals([110, 40, 0, 15, 4]));
    assert_eq!((gpt.records, gpt.sessions), (2, 1));
    assert_eq!(gpt.provider, "codex");
    assert_eq!(answer.sources[0].malformed_records, 1);
    assert_eq!(answer.sources[0].status, SOURCE_PARTIAL);
}

#[tokio::test]
async fn counts_a_moved_codex_rollout_once() {
    let root = tempfile::tempdir().unwrap();
    let sessions = root.path().join("sessions");
    let lines = [
        codex_meta("a"),
        codex_turn("gpt-5.5"),
        codex_count("2026-12-10T01:00:00Z", [100, 0, 10, 0], [100, 0, 10, 0]),
    ];
    write_lines(&sessions.join("2026/12/10/rollout-a.jsonl"), &lines);
    write_lines(&sessions.join("moved/rollout-a.jsonl"), &lines);
    let usage = Usage::new("host".into());
    let answer = summary(
        &usage,
        input("2026-12-10", "2026-12-10"),
        folders(&[(Format::Codex, &sessions)]),
    )
    .await;
    assert_eq!(answer.buckets[0].totals, totals([100, 0, 0, 10, 0]));
    assert_eq!(answer.sources[0].distinct_sessions, 1);
}

#[tokio::test]
async fn reads_a_grown_file_from_where_it_stopped_and_a_rewritten_one_again() {
    let root = tempfile::tempdir().unwrap();
    let projects = root.path().join("projects");
    let path = projects.join("p/s.jsonl");
    write_lines(
        &path,
        &[claude(
            "2026-12-10T01:00:00Z",
            "a",
            "claude-opus-5-5",
            "1",
            [1, 0, 0, 1],
        )],
    );
    let usage = Usage::new("host".into());
    let read = || {
        summary(
            &usage,
            input("2026-12-10", "2026-12-10"),
            folders(&[(Format::Claude, &projects)]),
        )
    };
    assert_eq!(read().await.buckets[0].totals, totals([1, 0, 0, 1, 0]));

    append(
        &path,
        &format!(
            "{}\n",
            claude(
                "2026-12-10T02:00:00Z",
                "a",
                "claude-opus-5-5",
                "2",
                [2, 0, 0, 2]
            )
        ),
    );
    assert_eq!(read().await.buckets[0].totals, totals([3, 0, 0, 3, 0]));

    // Rewritten longer with other content: the old records go.
    write_lines(
        &path,
        &[
            claude(
                "2026-12-10T05:00:00Z",
                "z",
                "claude-opus-5-5",
                "9",
                [40, 0, 0, 40],
            ),
            claude(
                "2026-12-10T05:00:01Z",
                "z",
                "claude-opus-5-5",
                "8",
                [40, 0, 0, 40],
            ),
        ],
    );
    assert_eq!(read().await.buckets[0].totals, totals([80, 0, 0, 80, 0]));

    std::fs::remove_file(&path).unwrap();
    assert!(read().await.buckets.is_empty());
}

#[tokio::test]
async fn cuts_an_hourly_window_into_hours() {
    let root = tempfile::tempdir().unwrap();
    let projects = root.path().join("projects");
    write_lines(
        &projects.join("p/s.jsonl"),
        &[
            claude(
                "2026-12-10T00:59:00Z",
                "a",
                "claude-opus-5-5",
                "0",
                [9, 0, 0, 9],
            ),
            claude(
                "2026-12-10T01:10:00Z",
                "a",
                "claude-opus-5-5",
                "1",
                [1, 0, 0, 1],
            ),
            claude(
                "2026-12-10T01:50:00Z",
                "a",
                "claude-opus-5-5",
                "2",
                [2, 0, 0, 2],
            ),
            claude(
                "2026-12-10T03:00:00Z",
                "a",
                "claude-opus-5-5",
                "3",
                [3, 0, 0, 3],
            ),
        ],
    );
    let mut hourly = input("2026-12-10", "2026-12-10");
    hourly.resolution = Some(UsageResolution::Hour);
    hourly.since_time = Some("2026-12-10T01:00:00Z".into());
    hourly.until_time = Some("2026-12-10T04:00:00Z".into());
    let usage = Usage::new("host".into());
    let answer = summary(&usage, hourly, folders(&[(Format::Claude, &projects)])).await;
    let hours: Vec<(Option<&str>, u64)> = answer
        .buckets
        .iter()
        .map(|bucket| (bucket.hour_start.as_deref(), bucket.totals.total()))
        .collect();
    assert_eq!(
        hours,
        [
            (Some("2026-12-10T01:00:00.000Z"), 6),
            (Some("2026-12-10T03:00:00.000Z"), 6)
        ]
    );
}

#[tokio::test]
async fn prices_only_what_the_provider_reported() {
    let root = tempfile::tempdir().unwrap();
    let projects = root.path().join("projects");
    let mut reported = claude(
        "2026-12-10T01:00:00Z",
        "a",
        "claude-opus-5-5",
        "1",
        [1, 0, 0, 1],
    );
    reported["costUSD"] = json!(0.25);
    write_lines(
        &projects.join("p/s.jsonl"),
        &[
            reported,
            claude(
                "2026-12-10T01:00:00Z",
                "a",
                "claude-haiku-5-5",
                "2",
                [3, 0, 0, 4],
            ),
        ],
    );
    let usage = Usage::new("host".into());
    let answer = summary(
        &usage,
        input("2026-12-10", "2026-12-10"),
        folders(&[(Format::Claude, &projects)]),
    )
    .await;
    let opus = bucket(&answer, "2026-12-10", "claude-opus-5-5");
    assert_eq!(
        (opus.cost_source.as_str(), opus.cost_usd),
        (COST_PROVIDER_REPORTED, 0.25)
    );
    let haiku = bucket(&answer, "2026-12-10", "claude-haiku-5-5");
    assert_eq!(haiku.cost_source, COST_UNPRICED);
    assert_eq!(
        (haiku.unpriced_records, haiku.unpriced_tokens),
        (1, Some(7))
    );
}

#[tokio::test]
async fn filters_by_provider_and_model() {
    let root = tempfile::tempdir().unwrap();
    let projects = root.path().join("projects");
    write_lines(
        &projects.join("p/s.jsonl"),
        &[
            claude(
                "2026-12-10T01:00:00Z",
                "a",
                "claude-opus-5-5",
                "1",
                [1, 0, 0, 1],
            ),
            claude(
                "2026-12-10T01:00:00Z",
                "a",
                "claude-haiku-5-5",
                "2",
                [3, 0, 0, 4],
            ),
        ],
    );
    let mut filtered = input("2026-12-10", "2026-12-10");
    let haiku = UsageModelSelector {
        provider: Some("claude".into()),
        model: "claude-haiku-5-5".into(),
    };
    filtered.model_filter = Some(UsageModelFilter {
        include: None,
        exclude: Some(vec![haiku.clone(), haiku]),
    });
    let usage = Usage::new("host".into());
    let answer = summary(&usage, filtered, folders(&[(Format::Claude, &projects)])).await;
    assert_eq!(answer.buckets.len(), 1);
    assert_eq!(answer.buckets[0].model, "claude-opus-5-5");
    // The filter comes back in one form.
    assert_eq!(answer.model_filter.unwrap().exclude.unwrap().len(), 1);
}

#[tokio::test]
async fn says_a_missing_folder_is_missing() {
    let root = tempfile::tempdir().unwrap();
    let usage = Usage::new("host".into());
    let answer = summary(
        &usage,
        input("2026-12-10", "2026-12-10"),
        folders(&[(Format::Claude, &root.path().join("nowhere"))]),
    )
    .await;
    assert_eq!(answer.sources[0].status, SOURCE_MISSING);
}

#[tokio::test]
async fn refuses_a_window_that_is_not_one() {
    let usage = Usage::new("host".into());
    let backwards = usage
        .summary_offline(
            input("2026-12-11", "2026-12-10"),
            Resolved::default(),
            Default::default(),
        )
        .await
        .unwrap_err();
    assert_eq!(backwards.reason, READ_INVALID_WINDOW);
    let mut too_long = input("2026-12-10", "2026-12-11");
    too_long.resolution = Some(UsageResolution::Hour);
    too_long.since_time = Some("2026-12-10T00:00:00Z".into());
    too_long.until_time = Some("2026-12-11T01:00:00Z".into());
    let error = usage
        .summary_offline(too_long, Resolved::default(), Default::default())
        .await
        .unwrap_err();
    assert_eq!(error.reason, READ_INVALID_WINDOW);
}

#[test]
fn reads_only_allowed_instances_and_asks_about_unanswered_ones() {
    let home = PathBuf::from(local("/home/someone"));
    let environment = HashMap::from([
        ("HOME".to_owned(), local("/home/someone")),
        ("CLAUDE_CONFIG_DIR".to_owned(), local("/srv/claude")),
    ]);
    let instance = |id: &str, entry: Value, enabled: bool| Instance {
        id: id.into(),
        entry,
        enabled,
    };
    let resolved = sources::resolve(
        &[
            instance(
                "claudeAgent",
                json!({ "driver": "claudeAgent", "usageAccess": "allowed", "config": { "homePath": "~/work-claude" } }),
                true,
            ),
            instance("claude-new", json!({ "driver": "claudeAgent" }), true),
            instance(
                "claude-refused",
                json!({ "driver": "claudeAgent", "usageAccess": "denied" }),
                true,
            ),
            instance(
                "claude-off",
                json!({ "driver": "claudeAgent", "usageAccess": "allowed", "config": { "homePath": "/elsewhere" } }),
                false,
            ),
            instance(
                "claude-own-variable",
                json!({
                    "driver": "claudeAgent",
                    "usageAccess": "allowed",
                    "environment": [{ "name": "CLAUDE_CONFIG_DIR", "value": "~/second" }],
                }),
                true,
            ),
        ],
        &sources::Host {
            home: &home,
            cwd: Path::new("/"),
            environment: &environment,
            state_dir: Path::new("/nowhere/userdata"),
        },
    );
    assert_eq!(
        resolved.folders,
        [
            Folder {
                format: Format::Claude,
                dir: home.join("work-claude/projects"),
            },
            // The instance's own variable wins over the server's.
            Folder {
                format: Format::Claude,
                dir: home.join("second/projects"),
            },
        ]
    );
    assert_eq!(resolved.access_requests.len(), 1);
    let request = &resolved.access_requests[0];
    assert_eq!(request.instance_id, "claude-new");
    assert_eq!(request.paths, [local("/srv/claude/projects")]);
}

#[test]
fn names_codex_home_as_codex_does() {
    let home = PathBuf::from(local("/home/someone"));
    let environment = HashMap::from([
        ("HOME".to_owned(), local("/home/someone")),
        ("CODEX_HOME".to_owned(), local("/srv/codex")),
    ]);
    let instance = |id: &str, entry: Value| Instance {
        id: id.into(),
        entry,
        enabled: true,
    };
    let resolved = sources::resolve(
        &[
            instance("codex", json!({ "driver": "codex" })),
            instance(
                "codex-home",
                json!({ "driver": "codex", "usageAccess": "allowed", "config": { "homePath": "~/work-codex" } }),
            ),
            instance(
                "codex-managed",
                json!({ "driver": "codex", "usageAccess": "allowed", "config": { "setupMode": "managed" } }),
            ),
        ],
        &sources::Host {
            home: &home,
            cwd: Path::new("/"),
            environment: &environment,
            state_dir: Path::new("/nowhere/userdata"),
        },
    );
    assert_eq!(
        resolved.folders,
        [
            Folder {
                format: Format::Codex,
                dir: home.join("work-codex/sessions"),
            },
            // Managed setup keeps its own home, whatever `CODEX_HOME` says.
            Folder {
                format: Format::Codex,
                dir: home.join(".codex/sessions"),
            },
        ]
    );
    // A blank home outside managed setup is `CODEX_HOME`.
    assert_eq!(
        resolved.access_requests[0].paths,
        [local("/srv/codex/sessions")]
    );
    assert_eq!(resolved.access_requests[0].provider, "codex");
}

/// Copies a folder of fake transcripts into `to`.
pub(crate) fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().flatten() {
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// The token counts, records and sessions of each bucket, and the counts and status of each
/// source, without what depends on the machine or on prices.
pub(crate) fn counted(summary: &UsageSummary) -> (Vec<Value>, Vec<Value>) {
    let buckets = summary
        .buckets
        .iter()
        .map(|bucket| {
            json!([
                bucket.day,
                bucket.hour_start,
                bucket.provider,
                bucket.model,
                bucket.totals,
                bucket.records,
                bucket.sessions
            ])
        })
        .collect();
    let sources = summary
        .sources
        .iter()
        .map(|source| {
            json!([
                source.fingerprint.provider,
                source.status,
                source.scanned_files,
                source.skipped_files,
                source.malformed_records,
                source.distinct_sessions,
                source.message
            ])
        })
        .collect();
    (buckets, sources)
}

/// tern sums the fake transcripts in `tests/fixtures/transcripts` as an upstream server did when
/// they were recorded (`crates/protocol/tests/fixtures/usage-summary.jsonl`), by day in Seoul and
/// by hour in UTC.
#[tokio::test]
async fn sums_as_the_recorded_upstream_answers() {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/transcripts");
    let root = tempfile::tempdir().unwrap();
    copy_tree(&fixtures, root.path());
    let resolved = || {
        folders(&[
            (Format::Claude, &root.path().join("claude/projects")),
            (Format::Codex, &root.path().join("codex/sessions")),
        ])
    };
    let frames: Vec<Value> = include_str!("../../protocol/tests/fixtures/usage-summary.jsonl")
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .map(|line| serde_json::from_str(line["frame"].as_str().unwrap()).unwrap())
        .collect();
    assert!(
        !frames.is_empty(),
        "usage-summary.jsonl holds no recorded calls"
    );
    let usage = Usage::new("host".into());
    for pair in frames.chunks(2) {
        let request: UsageSummaryInput =
            serde_json::from_value(pair[0]["payload"].clone()).unwrap();
        let exit = &pair[1]["exit"];
        match usage
            .summary_offline(request, resolved(), Default::default())
            .await
        {
            Ok(ours) => {
                let theirs: UsageSummary = serde_json::from_value(exit["value"].clone()).unwrap();
                assert_eq!(counted(&ours), counted(&theirs));
            }
            Err(error) => assert_eq!(
                serde_json::to_value(error).unwrap(),
                exit["cause"][0]["error"]
            ),
        }
    }
}
