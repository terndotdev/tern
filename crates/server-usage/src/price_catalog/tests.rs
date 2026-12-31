use std::future::ready;

use serde_json::json;

use super::*;

fn saved(fetched_at_ms: i64) -> Saved {
    Saved {
        fetched_at_ms,
        document: json!({
            "test-model": { "input_cost_per_token": 0.000001, "output_cost_per_token": 0.000002 }
        }),
    }
}

#[tokio::test]
async fn public_catalog_is_cached_for_another_process() {
    let dir = tempfile::tempdir().unwrap();
    let now = Timestamp::now().as_millisecond();
    let downloaded = saved(now);
    let parsed = entry(&downloaded).unwrap();
    let fetched = Catalog::default()
        .read_with(dir.path(), Instant::now, ready(Some((downloaded, parsed))))
        .await
        .pricing();
    assert_eq!(fetched.status, PRICING_FRESH);
    assert_eq!(fetched.known_models, 1);

    let read = Catalog::default()
        .read_with(dir.path(), Instant::now, async {
            panic!("recent cache must avoid the download")
        })
        .await
        .pricing();
    assert_eq!(read.status, PRICING_CACHED);
    assert_eq!(read.fetched_at, fetched.fetched_at);
    assert_eq!(read.known_models, fetched.known_models);
}

#[tokio::test]
async fn offline_reuses_a_stale_catalog_and_backs_off() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(FILE);
    let old = saved(0);
    write_saved(&path, &old).unwrap();
    let catalog = Catalog::default();
    let failed = Instant::now();

    let status = catalog
        .read_with(
            dir.path(),
            || failed,
            ready(parse_download(b"{\"bad-model\": {}}")),
        )
        .await
        .pricing();
    assert_eq!(status.status, PRICING_CACHED);
    assert_eq!(
        status.fetched_at.as_deref(),
        Some("1970-01-01T00:00:00.000Z")
    );
    assert_eq!(status.known_models, 1);
    assert_eq!(status.source, SOURCE);

    let try_again = failed + RETRY;
    let just_before = try_again - Duration::from_nanos(1);
    catalog
        .read_with(dir.path(), || just_before, async {
            panic!("immediate retry must back off")
        })
        .await;
    assert!(read_saved(&path).is_some());

    let now = saved(Timestamp::now().as_millisecond());
    let parsed = entry(&now).unwrap();
    let status = catalog
        .read_with(dir.path(), || try_again, ready(Some((now, parsed))))
        .await
        .pricing();
    assert_eq!(status.status, PRICING_FRESH);
}

#[tokio::test]
async fn a_cold_offline_start_uses_only_the_built_in_rates() {
    let dir = tempfile::tempdir().unwrap();
    let snapshot = Catalog::default()
        .read_with(dir.path(), Instant::now, ready(None))
        .await;
    let pricing = snapshot.pricing();
    assert_eq!(pricing.status, PRICING_CACHED);
    assert_eq!(pricing.source, baseline::SOURCE);
    assert_eq!(pricing.fetched_at, None);
    assert_eq!(pricing.known_models, 5);
    assert!(!dir.path().join(FILE).exists());
}

#[tokio::test]
async fn invalid_saved_catalog_and_invalid_download_use_the_built_in_rates() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(FILE), b"{\"document\":{}}").unwrap();
    let pricing = Catalog::default()
        .read_with(dir.path(), Instant::now, ready(parse_download(b"null")))
        .await
        .pricing();
    assert_eq!(pricing.status, PRICING_CACHED);
    assert_eq!(pricing.source, baseline::SOURCE);
    assert_eq!(pricing.fetched_at, None);
    assert_eq!(pricing.known_models, 5);
}

#[tokio::test]
async fn provisional_pricing_does_not_wait_for_a_download_or_use_another_servers_rates() {
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    let catalog = Catalog::default();
    let now = Timestamp::now().as_millisecond();
    write_saved(&first.path().join(FILE), &saved(now)).unwrap();
    let pending = catalog.0.lock().await;
    let cached = tokio::time::timeout(crate::PATIENCE, catalog.saved(first.path()))
        .await
        .expect("no download lock")
        .pricing();
    assert_eq!(cached.known_models, 1);
    drop(pending);
    catalog
        .read_with(first.path(), Instant::now, ready(None))
        .await;
    assert_eq!(
        catalog.saved(second.path()).await.pricing().source,
        baseline::SOURCE
    );
    assert_eq!(
        catalog
            .read_with(second.path(), Instant::now, ready(None))
            .await
            .pricing()
            .source,
        baseline::SOURCE
    );
}

#[test]
fn price_cache_needs_a_parent_directory() {
    let error = write_saved(Path::new(""), &saved(0)).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
}
