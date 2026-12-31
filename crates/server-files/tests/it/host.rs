//! What the server says of its computer, checked against the fields of a frame recorded from a real
//! upstream server.

use std::sync::Arc;

use serde_json::Value;
use serde_json::value::RawValue;
use tern_server_files::{self as reads, Outcome, Read, Reads, ServerPaths};

const RECORDED: &str = include_str!("../../../protocol/tests/fixtures/reads-host-resources.jsonl");

fn answer(reads: &Arc<Reads>) -> std::io::Result<Outcome> {
    let payload = RawValue::from_string("{}".to_owned())?;
    Ok(tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(reads::answer(Read::HostResources, Some(&payload), reads)))
}

/// The value of the recorded answer.
fn recorded() -> serde_json::Result<Value> {
    let line: Value = serde_json::from_str(RECORDED.lines().nth(1).unwrap_or_default())?;
    let frame: Value = serde_json::from_str(line["frame"].as_str().unwrap_or_default())?;
    Ok(frame["exit"]["value"].clone())
}

#[test]
fn host_resources_carry_upstreams_fields() {
    let base = tempfile::tempdir().unwrap();
    let state = base.path().join("userdata");
    std::fs::create_dir(&state).unwrap();
    let paths = ServerPaths::own(base.path(), &state, None);
    let Outcome::Value(actual) = answer(&Reads::with_paths("/HOME", Some(paths))).unwrap() else {
        panic!("expected a sample");
    };
    let shape = |value: &Value| -> Vec<(String, bool)> {
        value
            .as_object()
            .unwrap()
            .iter()
            .map(|(key, value)| (key.clone(), value.is_number() || value.is_null()))
            .collect()
    };
    assert_eq!(shape(&actual), shape(&recorded().unwrap()));
    let bytes = |field: &str| {
        actual[field]
            .as_u64()
            .unwrap_or_else(|| panic!("{field} is no byte count: {}", actual[field]))
    };
    // A host whose CPU times cannot be read reports no utilization.
    let utilization = &actual["cpuUtilization"];
    assert!(
        utilization.is_null()
            || utilization
                .as_f64()
                .is_some_and(|share| (0.0..=1.0).contains(&share)),
        "cpuUtilization is {utilization}"
    );
    assert!(actual["cpuCount"].as_u64().unwrap() > 0);
    assert!(bytes("availableMemoryBytes") <= bytes("totalMemoryBytes"));
    // A disk that cannot be measured reports neither count.
    if !(actual["diskFreeBytes"].is_null() && actual["diskTotalBytes"].is_null()) {
        assert!(bytes("diskFreeBytes") <= bytes("diskTotalBytes"));
    }
}

#[test]
fn host_resources_are_not_answered_without_the_servers_folders() {
    let outcome = answer(&Reads::with_paths("/HOME", None)).unwrap();
    assert_eq!(outcome, Outcome::Unanswered);
}
