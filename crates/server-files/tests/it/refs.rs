//! Rust's answers to `vcs.listRefs`, checked against frames recorded from a
//! real upstream server on the same repositories (`support::seed_refs`).

use std::path::{Path, PathBuf};

use crate::support;
use serde_json::Value;
use serde_json::value::RawValue;
use tern_server_files::{self as reads, Outcome, Read, Reads};

/// Builds the repositories under `TERN_SEED_DIR`, for recording fixtures.
#[test]
#[ignore = "writes to TERN_SEED_DIR, for recording fixtures"]
fn seed_for_recording() {
    let dir = std::env::var_os("TERN_SEED_DIR").expect("set TERN_SEED_DIR");
    support::seed_refs(Path::new(&dir)).unwrap();
}

fn answer(reads: &std::sync::Arc<Reads>, payload: &Value) -> std::io::Result<Outcome> {
    let payload = RawValue::from_string(payload.to_string())?;
    Ok(tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(reads::answer(Read::ListRefs, Some(&payload), reads)))
}

#[test]
fn ref_listings_answer_as_upstream() {
    let dir = tempfile::tempdir().unwrap();
    let seed = tern_server_files::canonicalize(dir.path()).unwrap();
    support::seed_refs(&seed).unwrap();
    // The recording names each folder right below it, such as `/SEED/app`.
    let seed = format!("{}{}", seed.display(), std::path::MAIN_SEPARATOR);
    let escaped = serde_json::to_string(&seed).unwrap();
    let escaped = &escaped[1..escaped.len() - 1];

    let path: PathBuf = [
        env!("CARGO_MANIFEST_DIR"),
        "../protocol/tests/fixtures/vcs-list-refs.jsonl",
    ]
    .iter()
    .collect();
    let frames: Vec<Value> = std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|line| {
            let line: Value = serde_json::from_str(line).unwrap();
            let frame = line["frame"].as_str().unwrap().replace("/SEED/", escaped);
            serde_json::from_str(&frame).unwrap()
        })
        .collect();
    assert!(
        !frames.is_empty(),
        "vcs-list-refs.jsonl holds no recorded calls"
    );
    let reads = Reads::with_paths("/HOME", None);
    for pair in frames.chunks(2) {
        let payload = &pair[0]["payload"];
        assert_eq!(pair[1]["exit"]["_tag"], "Success", "{payload}");
        let expected = Outcome::Value(pair[1]["exit"]["value"].clone());
        assert_eq!(answer(&reads, payload).unwrap(), expected, "{payload}");
    }
}
