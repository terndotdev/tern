#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Rust's answers to the stateless reads, checked against frames recorded
//! from a real upstream server on the same workspace (`support::seed`).

mod support;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::Value;
use serde_json::value::RawValue;
use tern_server_files::{self as reads, Outcome, Read, Reads, ServerPaths};

/// Builds the seed under `TERN_SEED_DIR`, for recording fixtures.
#[test]
#[ignore = "writes to TERN_SEED_DIR, for recording fixtures"]
fn seed_for_recording() {
    let dir = std::env::var_os("TERN_SEED_DIR").expect("set TERN_SEED_DIR");
    support::seed(Path::new(&dir)).unwrap();
}

/// A seeded workspace and the server's base folder, as the recording had.
struct World {
    _dirs: [tempfile::TempDir; 2],
    seed: String,
    base: String,
    reads: Arc<Reads>,
}

impl World {
    fn new() -> std::io::Result<Self> {
        let seed_dir = tempfile::tempdir()?;
        let base_dir = tempfile::tempdir()?;
        let seed = real(seed_dir.path())?;
        let base = real(base_dir.path())?;
        support::seed(Path::new(&seed))?;
        let state = Path::new(&base).join("userdata");
        std::fs::create_dir_all(state.join("secrets"))?;
        std::fs::write(state.join("statev2.sqlite"), b"SQLite format 3\0")?;
        let paths = ServerPaths::own(Path::new(&base), &state);
        let reads = Reads::with_paths("/HOME", Some(paths));
        Ok(Self {
            _dirs: [seed_dir, base_dir],
            seed,
            base,
            reads,
        })
    }

    /// Puts this world's folders where a recorded frame names `/SEED` and
    /// `/BASE`.
    fn fill(&self, text: &str) -> std::io::Result<String> {
        let escape = |path: &str| -> serde_json::Result<String> {
            let quoted = serde_json::to_string(path)?;
            Ok(quoted[1..quoted.len() - 1].to_owned())
        };
        let platform = match std::env::consts::OS {
            "macos" => "darwin",
            other => other,
        };
        Ok(text
            .replace("/SEED", &escape(&self.seed)?)
            .replace("/BASE", &escape(&self.base)?)
            .replace("'darwin'", &format!("'{platform}'"))
            .replace(
                r#""platform":"darwin""#,
                &format!(r#""platform":"{platform}""#),
            ))
    }

    fn answer(&self, read: Read, payload: &Value) -> std::io::Result<Outcome> {
        let payload = RawValue::from_string(payload.to_string())?;
        Ok(tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(reads::answer(read, Some(&payload), &self.reads)))
    }
}

fn real(path: &Path) -> std::io::Result<String> {
    std::fs::canonicalize(path)?
        .into_os_string()
        .into_string()
        .map_err(|_| std::io::Error::other("non-UTF-8 fixture path"))
}

/// A recorded call: the method, its payload, and how upstream ended it.
struct Call {
    method: String,
    payload: Value,
    exit: Value,
}

/// The recorded calls of the fixture `name`, at least one.
fn recorded(name: &str, world: &World) -> std::io::Result<Vec<Call>> {
    let path: PathBuf = [
        env!("CARGO_MANIFEST_DIR"),
        "../protocol/tests/fixtures",
        name,
    ]
    .iter()
    .collect();
    let text = std::fs::read_to_string(path)?;
    let frames = text
        .lines()
        .map(|line| {
            let line: Value = serde_json::from_str(line)?;
            let frame = line["frame"]
                .as_str()
                .ok_or_else(|| std::io::Error::other("missing frame"))?;
            Ok(serde_json::from_str::<Value>(&world.fill(frame)?)?)
        })
        .collect::<std::io::Result<Vec<_>>>()?;
    if frames.is_empty() {
        return Err(std::io::Error::other(format!(
            "{name} holds no recorded calls"
        )));
    }
    frames
        .chunks(2)
        .map(|pair| {
            Ok(Call {
                method: pair[0]["tag"]
                    .as_str()
                    .ok_or_else(|| std::io::Error::other("missing method"))?
                    .to_owned(),
                payload: pair[0]["payload"].clone(),
                exit: pair
                    .get(1)
                    .ok_or_else(|| std::io::Error::other("missing exit"))?["exit"]
                    .clone(),
            })
        })
        .collect()
}

fn read_of(method: &str) -> std::io::Result<Read> {
    Ok(match method {
        "server.getHostResources" => Read::HostResources,
        "filesystem.browse" => Read::Browse,
        "filesystem.getMetadata" => Read::Metadata,
        "projects.readFile" => Read::ReadFile,
        "projects.listEntries" => Read::ListEntries,
        "projects.listIgnoredFiles" => Read::ListIgnoredFiles,
        "projects.searchEntries" => Read::SearchEntries,
        "projects.searchContents" => Read::SearchContents,
        other => return Err(std::io::Error::other(format!("{other} is not a read"))),
    })
}

/// The recorded exit as Rust's outcome would be.
fn expected(exit: &Value) -> Outcome {
    match exit["_tag"].as_str() {
        Some("Success") => Outcome::Value(exit["value"].clone()),
        _ => Outcome::Failure(exit["cause"][0]["error"].clone()),
    }
}

/// Checks every recorded call of a fixture.
fn check(name: &str) -> std::io::Result<()> {
    let world = World::new()?;
    for call in recorded(name, &world)? {
        let actual = world.answer(read_of(&call.method)?, &call.payload)?;
        assert_eq!(
            actual,
            expected(&call.exit),
            "{} {}",
            call.method,
            call.payload
        );
    }
    Ok(())
}

#[test]
fn host_resources_carry_upstreams_fields() {
    let world = World::new().unwrap();
    let calls = recorded("reads-host-resources.jsonl", &world).unwrap();
    let Outcome::Value(actual) = world
        .answer(Read::HostResources, &calls[0].payload)
        .unwrap()
    else {
        panic!("expected a sample");
    };
    let Outcome::Value(expected) = expected(&calls[0].exit) else {
        panic!("expected a recorded sample");
    };
    let shape = |value: &Value| -> Vec<(String, bool)> {
        value
            .as_object()
            .unwrap()
            .iter()
            .map(|(key, value)| (key.clone(), value.is_number() || value.is_null()))
            .collect()
    };
    assert_eq!(shape(&actual), shape(&expected));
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
    let reads = Reads::with_paths("/HOME", None);
    let payload = RawValue::from_string("{}".to_owned()).unwrap();
    let outcome = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(reads::answer(Read::HostResources, Some(&payload), &reads));
    assert_eq!(outcome, Outcome::Unanswered);
}

#[test]
fn browsing_and_metadata_answer_as_upstream() {
    check("reads-browse.jsonl").unwrap();
}

#[test]
fn file_reads_answer_as_upstream() {
    check("reads-read-file.jsonl").unwrap();
}

#[test]
fn listings_answer_as_upstream() {
    check("reads-listing.jsonl").unwrap();
}

#[test]
fn entry_searches_rank_and_filter_as_upstream() {
    check("reads-search-entries.jsonl").unwrap();
}

#[test]
fn content_searches_answer_as_upstream_once_indexed() {
    let world = World::new().unwrap();
    let calls = recorded("reads-search-contents.jsonl", &world).unwrap();
    // The recording warmed the content index first, so fff answered.
    let cwd = world.seed.clone() + "/demo";
    let warm = serde_json::json!({
        "cwd": cwd,
        "query": "warm",
        "limit": 50,
        "caseSensitive": false,
        "wholeWord": false,
        "useRegex": false,
    });
    world.answer(Read::SearchContents, &warm).unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    while !world.reads.content_index_ready(&cwd).unwrap() {
        assert!(
            Instant::now() < deadline,
            "the content index of {cwd} did not finish scanning and warming up in time"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    for call in calls {
        let actual = world
            .answer(read_of(&call.method).unwrap(), &call.payload)
            .unwrap();
        assert_eq!(actual, expected(&call.exit), "{}", call.payload);
    }
}
