use super::*;

const DAY: &str = "2026-03-01";

fn provisional() -> UsageSummaryInput {
    UsageSummaryInput {
        provisional: Some(true),
        ..input(DAY, DAY)
    }
}

fn line(id: &str, model: &str, output: u64) -> Value {
    claude("2026-03-01T01:00:00Z", "a", model, id, [0, 0, 0, output])
}

fn output(summary: &UsageSummary) -> u64 {
    summary.buckets.iter().map(|b| b.totals.output_tokens).sum()
}

#[tokio::test]
async fn provisional_after_restart_then_await_refresh() {
    let root = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let path = root.path().join("one.jsonl");
    let allowed = || folders(&[(Format::Claude, root.path())]);
    write_lines(&path, &[line("1", "first", 5)]);
    let cold = Usage::new("host".into())
        .summary_offline_in(provisional(), allowed(), state.path())
        .await
        .unwrap();
    assert_eq!(cold.sources[0].refreshing, None);
    append(&path, &format!("{}\n", line("2", "second", 7)));
    let usage = Usage::new("host".into());
    let saved = usage
        .summary_offline_in(provisional(), allowed(), state.path())
        .await
        .unwrap();
    assert_eq!(output(&saved), 5);
    assert_eq!(saved.sources[0].refreshing, Some(true));
    let mut wait = provisional();
    wait.await_refresh = Some(true);
    let exact = usage
        .summary_offline_in(wait, allowed(), state.path())
        .await
        .unwrap();
    assert_eq!(output(&exact), 12);
    assert_eq!(exact.sources[0].refreshing, None);
}

#[tokio::test]
async fn provisional_reapplies_grants_and_filters_and_marks_only_counted_sources() {
    let root = tempfile::tempdir().unwrap();
    let first = root.path().join("first");
    let second = root.path().join("second");
    let both = || folders(&[(Format::Claude, &first), (Format::Claude, &second)]);
    let usage = Usage::new("host".into());
    write_lines(&first.join("one.jsonl"), &[line("1", "first", 5)]);
    write_lines(&second.join("two.jsonl"), &[line("2", "second", 7)]);
    summary(&usage, input(DAY, DAY), both()).await;
    let mut request = provisional();
    request.model_filter =
        Some(serde_json::from_value(json!({"include":[{"model":"first"}]})).unwrap());
    let filtered = summary(&usage, request, both()).await;
    assert_eq!(output(&filtered), 5);
    assert_eq!(filtered.sources[0].refreshing, Some(true));
    assert_eq!(filtered.sources[1].refreshing, None);

    let mut allowed = folders(&[(Format::Claude, &second)]);
    let pending = tern_protocol::usage::UsageAccessRequest {
        instance_id: "one".into(),
        driver: "claudeAgent".into(),
        provider: "claude".into(),
        paths: vec![first.display().to_string()],
    };
    allowed.access_requests.push(pending.clone());
    let restricted = summary(&usage, provisional(), allowed).await;
    assert_eq!(restricted.sources.len(), 1);
    assert_eq!(restricted.sources[0].refreshing, Some(true));
    assert_eq!(output(&restricted), 7);
    assert_eq!(restricted.access_requests, Some(vec![pending]));
    let denied = summary(&usage, provisional(), Resolved::default()).await;
    assert!(denied.sources.is_empty() && denied.buckets.is_empty());
}

#[tokio::test]
async fn an_unseen_model_a_wider_window_and_a_new_folder_force_current_reads() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("a/one.jsonl");
    let allowed = || folders(&[(Format::Claude, path.parent().unwrap())]);
    let usage = Usage::new("host".into());
    write_lines(&path, &[line("1", "first", 5)]);
    summary(&usage, provisional(), allowed()).await;
    append(&path, &format!("{}\n", line("2", "second", 7)));
    let mut request = provisional();
    request.model_filter =
        Some(serde_json::from_value(json!({"include":[{"model":"second"}]})).unwrap());
    let unseen = summary(&usage, request, allowed()).await;
    assert_eq!(output(&unseen), 7);
    assert_eq!(unseen.sources[0].refreshing, None);
    append(&path, &format!("{}\n", line("3", "first", 11)));
    let mut wider = provisional();
    wider.since_day = "2026-02-28".into();
    let wide = summary(&usage, wider, allowed()).await;
    assert_eq!(output(&wide), 23);
    assert_eq!(wide.sources[0].refreshing, None);

    let mut expanded = allowed();
    let other = root.path().join("b");
    write_lines(&other.join("two.jsonl"), &[line("4", "first", 13)]);
    expanded.folders.push(Folder {
        format: Format::Claude,
        dir: other,
    });
    let complete = summary(&usage, provisional(), expanded).await;
    assert_eq!(output(&complete), 36);
    assert!(complete.sources.iter().all(|s| s.refreshing.is_none()));
}

#[tokio::test]
async fn failed_reads_invalidate_coverage_until_a_complete_retry() {
    let root = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let path = root.path().join("a.jsonl.zst");
    let write = |tokens| {
        let text = format!("{}\n", line("1", "first", tokens));
        std::fs::write(&path, zstd::encode_all(text.as_bytes(), 1).unwrap()).unwrap();
    };
    let allowed = || folders(&[(Format::Claude, root.path())]);
    let usage = Usage::new("host".into());
    write(5);
    usage
        .summary_offline_in(provisional(), allowed(), state.path())
        .await
        .unwrap();
    std::fs::write(&path, b"broken").unwrap();
    let partial = usage
        .summary_offline_in(input(DAY, DAY), allowed(), state.path())
        .await
        .unwrap();
    assert_eq!(partial.sources[0].status, SOURCE_PARTIAL);
    assert_eq!(partial.sources[0].refreshing, None);
    write(1234);
    let retried = Usage::new("host".into())
        .summary_offline_in(provisional(), allowed(), state.path())
        .await
        .unwrap();
    assert_eq!(output(&retried), 1234);
    assert_eq!(retried.sources[0].refreshing, None);
    assert_eq!(retried.sources[0].status, SOURCE_OK);
}

#[tokio::test]
async fn damaged_entries_and_other_servers_cannot_supply_provisional_totals() {
    let root = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let path = root.path().join("one.jsonl");
    let allowed = || folders(&[(Format::Claude, root.path())]);
    let usage = Usage::new("host".into());
    write_lines(&path, &[line("1", "first", 5)]);
    write_lines(&root.path().join("two.jsonl"), &[line("2", "second", 7)]);
    usage
        .summary_offline_in(provisional(), allowed(), state.path())
        .await
        .unwrap();
    append(&path, &format!("{}\n", line("3", "third", 11)));
    let switched = usage
        .summary_offline_in(provisional(), allowed(), other.path())
        .await
        .unwrap();
    assert_eq!(output(&switched), 23);
    assert_eq!(switched.sources[0].refreshing, None);

    let version = std::fs::read_dir(state.path().join("usage-cache"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let entry = std::fs::read_dir(version)
        .unwrap()
        .flatten()
        .find(|e| e.path().extension().is_some_and(|ext| ext == "json"))
        .unwrap();
    std::fs::write(entry.path(), b"broken").unwrap();
    let recovered = Usage::new("host".into())
        .summary_offline_in(provisional(), allowed(), state.path())
        .await
        .unwrap();
    assert_eq!(output(&recovered), 23);
    assert_eq!(recovered.sources[0].refreshing, None);
}

#[tokio::test]
async fn concurrent_reads_keep_separate_grants_and_the_next_read_sees_new_records() {
    let root = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let usage = Usage::new("host".into());
    let a = root.path().join("a");
    let b = root.path().join("b");
    write_lines(&a.join("one.jsonl"), &[line("1", "first", 5)]);
    write_lines(&b.join("two.jsonl"), &[line("2", "second", 7)]);
    let rates = json!({
        "fetchedAtMs": jiff::Timestamp::now().as_millisecond(),
        "document": {"first": {"input_cost_per_token": 0.001, "output_cost_per_token": 0.002}}
    });
    std::fs::write(
        state.path().join("usage-model-rates.json"),
        rates.to_string(),
    )
    .unwrap();
    let read = |dir: &Path| {
        usage.summary(
            input(DAY, DAY),
            folders(&[(Format::Claude, dir)]),
            state.path(),
            UsageModelPrices::default(),
        )
    };
    let (first, second, again) = tokio::join!(read(&a), read(&b), read(&a));
    let first = first.unwrap();
    assert_eq!(output(&first), 5);
    assert_eq!(output(&second.unwrap()), 7);
    assert_eq!(first, again.unwrap());
    append(
        &a.join("one.jsonl"),
        &format!("{}\n", line("3", "first", 11)),
    );
    let next = read(&a).await.unwrap();
    assert_eq!(output(&next), 16);
    assert_eq!(next.sources[0].refreshing, None);
}

#[tokio::test]
async fn saved_codex_rollouts_keep_copy_order_and_use_current_prices() {
    let root = tempfile::tempdir().unwrap();
    let allowed = || folders(&[(Format::Codex, root.path())]);
    let usage = Usage::new("host".into());
    let rollout = [
        codex_meta("a"),
        codex_turn("example"),
        codex_count("2026-03-01T01:00:00Z", [10, 0, 5, 0], [10, 0, 5, 0]),
    ];
    write_lines(&root.path().join("a.jsonl"), &rollout);
    write_lines(&root.path().join("moved/a.jsonl"), &rollout);
    let current = summary(&usage, input(DAY, DAY), allowed()).await;
    assert_eq!(output(&current), 5);
    let prices = serde_json::from_value(json!({"usagePriceOverrides": {
        "example": {"inputCostPerMillionTokens": 1000,"outputCostPerMillionTokens": 3000}
    }}))
    .unwrap();
    let saved = usage
        .summary_offline_with_prices(provisional(), allowed(), Snapshot::Unavailable, prices)
        .await
        .unwrap();
    assert_eq!(saved.sources[0].refreshing, Some(true));
    assert_eq!(output(&saved), 5);
    assert!((bucket(&saved, DAY, "example").cost_usd - 0.025).abs() < 1e-12);
}

// Not on Windows: the server knows a file there by its size and time alone.
#[cfg(unix)]
mod replacement {
    use std::fs;
    use std::os::unix::fs::MetadataExt;

    use super::*;

    fn replace(path: &Path, bytes: &[u8]) {
        let old = path.metadata().unwrap();
        let staged = path.with_extension("tmp");
        fs::write(&staged, bytes).unwrap();
        let time = old.modified().unwrap();
        fs::File::open(&staged).unwrap().set_modified(time).unwrap();
        fs::rename(staged, path).unwrap();
        let new = path.metadata().unwrap();
        assert_ne!(old.ino(), new.ino());
        assert_eq!(new.modified().unwrap(), time);
    }

    async fn current(usage: &Usage, format: Format, root: &Path, state: &Path) -> u64 {
        let mut request = provisional();
        request.await_refresh = Some(true);
        let summary = usage
            .summary_offline_in(request, folders(&[(format, root)]), state)
            .await
            .unwrap();
        assert_eq!(summary.sources[0].refreshing, None);
        output(&summary)
    }

    #[tokio::test]
    async fn same_size_and_time_after_rename_requires_a_fresh_parse() {
        for format in [Format::Claude, Format::Codex] {
            for archived in [false, true] {
                let root = tempfile::tempdir().unwrap();
                let path = root.path().join(if archived {
                    "rollout-a.jsonl.zst"
                } else {
                    "rollout-a.jsonl"
                });
                let bytes = |n| {
                    let text = match format {
                        Format::Claude => format!("{}\n", line("1", "opus", n)),
                        Format::Codex => format!(
                            "{}\n{}\n{}\n",
                            codex_meta("a"),
                            codex_turn("gpt-5.5"),
                            codex_count("2026-03-01T01:00:00Z", [10, 0, n, 0], [10, 0, n, 0])
                        ),
                    };
                    if archived {
                        zstd::encode_all(text.as_bytes(), 1).unwrap()
                    } else {
                        text.into_bytes()
                    }
                };
                // Neither number is anywhere else in the text, so the archives
                // compress to one size too.
                let (original, replacement) = (bytes(37), bytes(38));
                assert_eq!(original.len(), replacement.len());
                fs::write(&path, original).unwrap();
                let warm = tempfile::tempdir().unwrap();
                let disk = tempfile::tempdir().unwrap();
                let new = || Usage::new("host".into());
                let usage = new();
                assert_eq!(current(&usage, format, root.path(), warm.path()).await, 37);
                assert_eq!(current(&new(), format, root.path(), disk.path()).await, 37);
                replace(&path, &replacement);
                assert_eq!(current(&usage, format, root.path(), warm.path()).await, 38);
                assert_eq!(current(&new(), format, root.path(), disk.path()).await, 38);

                // An unchanged hit after restart leaves the cache entry in place.
                let entry = super::super::scan::cache_files(disk.path()).pop().unwrap();
                let held = fs::File::open(&entry).unwrap();
                assert_eq!(current(&new(), format, root.path(), disk.path()).await, 38);
                assert_eq!(
                    held.metadata().unwrap().ino(),
                    entry.metadata().unwrap().ino()
                );
            }
        }
    }

    #[tokio::test]
    async fn provisional_requires_coverage_and_entry_from_the_same_file() {
        let root = tempfile::tempdir().unwrap();
        let state = tempfile::tempdir().unwrap();
        let path = root.path().join("one.jsonl");
        let allowed = || folders(&[(Format::Claude, root.path())]);
        let read = || async {
            Usage::new("host".into())
                .summary_offline_in(provisional(), allowed(), state.path())
                .await
                .unwrap()
        };
        write_lines(&path, &[line("1", "opus", 10)]);
        assert_eq!(output(&read().await), 10);
        let coverage = crate::cache::Store::new(state.path()).coverage_path();
        let old = fs::read(&coverage).unwrap();
        replace(&path, format!("{}\n", line("1", "opus", 11)).as_bytes());
        let saved = read().await;
        assert_eq!(saved.sources[0].refreshing, Some(true));
        assert_eq!(output(&saved), 10);
        assert_eq!(
            current(
                &Usage::new("host".into()),
                Format::Claude,
                root.path(),
                state.path()
            )
            .await,
            11
        );
        assert_ne!(fs::read(&coverage).unwrap(), old);

        // Simulate stopping after the entry was saved but before coverage was replaced.
        fs::write(coverage, old).unwrap();
        let exact = read().await;
        assert_eq!(exact.sources[0].refreshing, None);
        assert_eq!(output(&exact), 11);
    }

    #[tokio::test]
    async fn larger_replacement_with_the_same_resume_guard_starts_over() {
        let root = tempfile::tempdir().unwrap();
        let state = tempfile::tempdir().unwrap();
        let path = root.path().join("one.jsonl");
        let prefix = |n| format!("{}\n{}\n", line("1", "opus", n), " ".repeat(64));
        fs::write(&path, prefix(10)).unwrap();
        let usage = Usage::new("host".into());
        let read = || current(&usage, Format::Claude, root.path(), state.path());
        assert_eq!(read().await, 10);
        let larger = format!("{}{}\n", prefix(11), line("2", "opus", 5));
        replace(&path, larger.as_bytes());
        assert_eq!(read().await, 16);
    }
}
