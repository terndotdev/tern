use tern_protocol::usage::{
    COST_MODEL_PRICED, MERGE_COMPATIBLE_SINCE, PRICING_UNAVAILABLE, UsagePricing,
    UsageSourceFingerprint, UsageTokenTotals,
};

use super::*;

fn bucket(day: &str, provider: &str, model: &str, path: &str, input: u64) -> UsageBucket {
    UsageBucket {
        day: day.into(),
        hour_start: None,
        provider: provider.into(),
        model: model.into(),
        source_path: Some(path.into()),
        totals: UsageTokenTotals {
            uncached_input_tokens: input,
            cached_input_tokens: 0,
            cache_creation_tokens: 0,
            output_tokens: 0,
            reasoning_tokens: 0,
        },
        cost_usd: input as f64 / 100.0,
        cache_savings_usd: 0.0,
        category_cost_usd: None,
        fast_cost_usd: None,
        ultrafast_cost_usd: None,
        speed_premium_usd: None,
        cost_source: COST_MODEL_PRICED.into(),
        records: 1,
        unpriced_records: 0,
        unpriced_tokens: None,
        sessions: 1,
    }
}

fn source(host: &str, provider: &str, path: &str, status: &str, sessions: u64) -> UsageSource {
    UsageSource {
        fingerprint: UsageSourceFingerprint {
            host_id: host.into(),
            provider: provider.into(),
            resolved_home_path: path.into(),
            volume_id: "1:2".into(),
            physical_source_id: None,
        },
        status: status.into(),
        scanned_files: 1,
        skipped_files: 0,
        malformed_records: 0,
        distinct_sessions: sessions,
        message: None,
        refreshing: None,
    }
}

fn summary(read_at: &str, buckets: Vec<UsageBucket>, sources: Vec<UsageSource>) -> UsageSummary {
    UsageSummary {
        contract_version: CONTRACT_VERSION,
        read_at: read_at.into(),
        time_zone: "UTC".into(),
        since_day: "2026-12-06".into(),
        until_day: "2026-12-12".into(),
        buckets,
        sources,
        pricing: UsagePricing {
            status: PRICING_UNAVAILABLE.into(),
            source: "none".into(),
            fetched_at: None,
            known_models: 0,
        },
        scan_duration_ms: 1,
        model_filter: None,
        access_requests: None,
    }
}

fn env<'a>(id: &'a str, summary: &'a UsageSummary) -> Environment<'a> {
    Environment {
        id,
        label: id,
        summary,
    }
}

fn tokens(merged: &Merged) -> u64 {
    merged
        .summary
        .buckets
        .iter()
        .map(|bucket| bucket.totals.total())
        .sum()
}

fn sessions(merged: &Merged) -> u64 {
    merged
        .summary
        .sources
        .iter()
        .map(|source| source.distinct_sessions)
        .sum()
}

const EARLY: &str = "2026-12-12T03:00:00.000Z";
const LATE: &str = "2026-12-12T04:00:00.000Z";

#[test]
fn two_servers_with_their_own_folders_add_up() {
    let mac = summary(
        EARLY,
        vec![bucket("2026-12-10", "claude", "opus", "/mac/.claude", 100)],
        vec![source("mac", "claude", "/mac/.claude", SOURCE_OK, 3)],
    );
    let vps = summary(
        LATE,
        vec![
            bucket("2026-12-10", "claude", "opus", "/vps/.claude", 40),
            bucket("2026-12-11", "codex", "gpt", "/vps/.codex", 20),
        ],
        vec![
            source("vps", "claude", "/vps/.claude", SOURCE_OK, 2),
            source("vps", "codex", "/vps/.codex", SOURCE_OK, 1),
        ],
    );
    let merged = merge(&[env("mac", &mac), env("vps", &vps)]).unwrap();
    assert_eq!(tokens(&merged), 160);
    assert_eq!(sessions(&merged), 6);
    assert_eq!(merged.coverage.contributing, ["mac", "vps"]);
    assert!(merged.coverage.duplicates.is_empty());
    assert!(merged.coverage.mismatches.is_empty());
    // The newest answer gives the time.
    assert_eq!(merged.summary.read_at, LATE);
}

#[test]
fn a_folder_two_servers_read_counts_once_from_the_newest_reading() {
    let older = summary(
        EARLY,
        vec![bucket(
            "2026-12-10",
            "claude",
            "opus",
            "/shared/.claude",
            90,
        )],
        vec![source("nas", "claude", "/shared/.claude", SOURCE_OK, 4)],
    );
    let newer = summary(
        LATE,
        vec![bucket(
            "2026-12-10",
            "claude",
            "opus",
            "/shared/.claude",
            100,
        )],
        vec![source("nas", "claude", "/shared/.claude", SOURCE_OK, 5)],
    );
    let merged = merge(&[env("old", &older), env("new", &newer)]).unwrap();
    assert_eq!(tokens(&merged), 100);
    assert_eq!(sessions(&merged), 5);
    assert_eq!(merged.coverage.contributing, ["new"]);
    assert_eq!(merged.coverage.duplicates, ["old: /shared/.claude"]);
}

#[test]
fn a_whole_scan_wins_over_a_newer_failed_one() {
    let whole = summary(
        EARLY,
        vec![bucket(
            "2026-12-10",
            "claude",
            "opus",
            "/shared/.claude",
            100,
        )],
        vec![source("nas", "claude", "/shared/.claude", SOURCE_OK, 2)],
    );
    let failed = summary(
        LATE,
        vec![],
        vec![source("nas", "claude", "/shared/.claude", SOURCE_FAILED, 0)],
    );
    let merged = merge(&[env("a", &whole), env("b", &failed)]).unwrap();
    assert_eq!(tokens(&merged), 100);
    // The failed reading lost, so no note about it is left to show.
    assert!(
        merged
            .summary
            .sources
            .iter()
            .all(|source| source.status == SOURCE_OK)
    );
    assert_eq!(merged.coverage.duplicates, ["b: /shared/.claude"]);
}

#[test]
fn a_newer_partial_scan_adds_only_the_cells_the_whole_one_lacks() {
    let whole = summary(
        EARLY,
        vec![bucket(
            "2026-12-10",
            "claude",
            "opus",
            "/shared/.claude",
            100,
        )],
        vec![source("nas", "claude", "/shared/.claude", SOURCE_OK, 2)],
    );
    let partial = summary(
        LATE,
        vec![
            // The same cell, read again: the whole scan's stays.
            bucket("2026-12-10", "claude", "opus", "/shared/.claude", 80),
            // A day the whole scan did not reach yet.
            bucket("2026-12-12", "claude", "opus", "/shared/.claude", 30),
        ],
        vec![source(
            "nas",
            "claude",
            "/shared/.claude",
            SOURCE_PARTIAL,
            3,
        )],
    );
    let merged = merge(&[env("a", &whole), env("b", &partial)]).unwrap();
    assert_eq!(tokens(&merged), 130);
    assert_eq!(sessions(&merged), 3);
    assert_eq!(merged.coverage.contributing, ["a", "b"]);
}

#[test]
fn an_answer_in_another_format_is_left_out_and_named() {
    let current = summary(
        EARLY,
        vec![bucket("2026-12-10", "claude", "opus", "/mac/.claude", 100)],
        vec![source("mac", "claude", "/mac/.claude", SOURCE_OK, 1)],
    );
    let mut old = summary(
        LATE,
        vec![bucket("2026-12-10", "codex", "gpt", "/old/.codex", 50)],
        vec![source("old", "codex", "/old/.codex", SOURCE_OK, 1)],
    );
    old.contract_version = MERGE_COMPATIBLE_SINCE - 1;
    let mut newer = old.clone();
    newer.contract_version = CONTRACT_VERSION + 1;
    let merged = merge(&[env("mac", &current), env("old", &old), env("next", &newer)]).unwrap();
    assert_eq!(tokens(&merged), 100);
    assert_eq!(
        merged.coverage.mismatches,
        [
            Mismatch {
                id: "old".into(),
                behind: Behind::Server,
                version: MERGE_COMPATIBLE_SINCE - 1,
            },
            Mismatch {
                id: "next".into(),
                behind: Behind::Client,
                version: CONTRACT_VERSION + 1,
            },
        ]
    );
    // The answer that counts gives the time, not the newer one left out.
    assert_eq!(merged.summary.read_at, EARLY);
}

#[test]
fn folders_with_one_physical_id_are_one_directory() {
    let mut windows = source("pc", "claude", "C:/Users/you/.claude", SOURCE_OK, 2);
    windows.fingerprint.physical_source_id = Some("disk-7".into());
    let mut wsl = source("pc-wsl", "claude", "/mnt/c/Users/you/.claude", SOURCE_OK, 2);
    wsl.fingerprint.physical_source_id = Some("disk-7".into());
    let native = summary(
        LATE,
        vec![bucket(
            "2026-12-10",
            "claude",
            "opus",
            "C:/Users/you/.claude",
            70,
        )],
        vec![windows],
    );
    let mounted = summary(
        EARLY,
        vec![bucket(
            "2026-12-10",
            "claude",
            "opus",
            "/mnt/c/Users/you/.claude",
            70,
        )],
        vec![wsl],
    );
    let merged = merge(&[env("win", &native), env("wsl", &mounted)]).unwrap();
    assert_eq!(tokens(&merged), 70);
    assert_eq!(
        merged.coverage.duplicates,
        ["wsl: /mnt/c/Users/you/.claude"]
    );
}

#[test]
fn nothing_to_merge_is_none() {
    assert!(merge(&[]).is_none());
}
