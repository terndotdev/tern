#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

//! Rust's answers to `orchestration.getTurnItem`, checked byte for byte
//! against frames a scratch upstream server sent for the same rows
//! (`fixtures/record-turn-items.ts`), read from own mode's database
//! holding those rows.

use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::Value;
use tern_server_projection::turn_item::{self, Row as Read};
use tern_server_store::Source;
use tern_server_store::db::Database;
use tern_server_wire::envelope;

const ROWS: &str = include_str!("fixtures/turn-items.json");

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Row {
    thread_id: String,
    item_id: String,
    #[serde(rename = "type")]
    kind: String,
    payload: String,
}

/// Own mode's database in a scratch folder, holding the recorded rows.
fn database(dir: &Path) -> Result<Database, Box<dyn std::error::Error>> {
    let db = Database::open(dir)?;
    let rows: Vec<Row> = serde_json::from_str(ROWS)?;
    db.write(|transaction| {
        for (ordinal, row) in rows.iter().enumerate() {
            transaction.execute(
                "INSERT INTO orchestration_v2_projection_turn_items \
                 (turn_item_id, thread_id, ordinal, type, status, updated_at, payload_json) \
                 VALUES (?1, ?2, ?3, ?4, 'completed', '', ?5)",
                (
                    &row.item_id,
                    &row.thread_id,
                    ordinal as i64,
                    &row.kind,
                    &row.payload,
                ),
            )?;
        }
        Ok::<_, rusqlite::Error>(())
    })?;
    Ok(db)
}

/// The row a payload reads, or `None` for a payload upstream refuses.
fn read(db: &Database, payload: &str) -> Result<Option<Read>, Box<dyn std::error::Error>> {
    let Some(input) = turn_item::Input::read(&serde_json::from_str(payload)?) else {
        return Ok(None);
    };
    let row = db
        .view(|snapshot| turn_item::read(snapshot, &input))
        .map_err(|tern_server_store::ReadError::Sqlite(error)| error)?;
    Ok(Some(row))
}

/// The recorded calls: each request and the frame upstream answered it with.
fn recorded() -> Result<Vec<(String, String)>, Box<dyn std::error::Error>> {
    let path: PathBuf = [
        env!("CARGO_MANIFEST_DIR"),
        "../protocol/tests/fixtures/shadow-turn-items.jsonl",
    ]
    .iter()
    .collect();
    let frames: Vec<String> = std::fs::read_to_string(Path::new(&path))?
        .lines()
        .map(|line| -> Result<_, Box<dyn std::error::Error>> {
            let line: Value = serde_json::from_str(line)?;
            Ok(line["frame"].as_str().ok_or("missing frame")?.to_owned())
        })
        .collect::<Result<_, _>>()?;
    if !frames.len().is_multiple_of(2) {
        return Err("unpaired recorded turn item".into());
    }
    Ok(frames
        .chunks(2)
        .map(|pair| {
            // tern names the key its own way, and reads the stored row's as that.
            let exit = pair[1].replace("t3McpApp", "ternMcpApp");
            (pair[0].clone(), exit)
        })
        .collect())
}

#[test]
fn answers_every_turn_item_tern_fetches_as_upstream_sent_it() {
    let dir = tempfile::tempdir().unwrap();
    let db = database(dir.path()).unwrap();
    let mut answered = 0;
    for (request, exit) in recorded().unwrap() {
        let messages = envelope::read_frame(&request).unwrap();
        let (id, payload) = (
            messages[0].id.clone().unwrap(),
            messages[0].payload.unwrap().get(),
        );
        let input: Value = serde_json::from_str(payload).unwrap();
        let item = input["itemId"].as_str();
        match read(&db, payload).unwrap() {
            Some(row) => match turn_item::answer(&row) {
                Some(value) => {
                    assert_eq!(envelope::success_exit(&id, &value), exit, "{item:?}");
                    answered += 1;
                }
                // A type tern does not fetch is not ported.
                None => assert_eq!(item, Some("reasoning"), "{item:?} has no answer"),
            },
            // A payload upstream refuses.
            None => assert_eq!(item, None, "{item:?} was refused"),
        }
    }
    assert_eq!(answered, 12);
}

#[test]
fn a_thread_whose_transcript_is_still_to_import_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let db = database(dir.path()).unwrap();
    let payload = r#"{"threadId":"thread-shadow","itemId":"command-short"}"#;
    let import = |sql: &str| {
        db.write(|transaction| transaction.execute(sql, []).map(drop))
            .unwrap();
    };
    import(
        "INSERT INTO orchestration_v2_legacy_imports \
         (thread_id, source_updated_at, shell_imported_at) VALUES ('thread-shadow', '', '')",
    );
    let pending = read(&db, payload).unwrap().unwrap();
    assert!(matches!(pending, Read::ImportPending));
    assert_eq!(turn_item::answer(&pending), None);
    // Once imported, the item reads.
    import("UPDATE orchestration_v2_legacy_imports SET transcript_imported_at = 'now'");
    assert!(turn_item::answer(&read(&db, payload).unwrap().unwrap()).is_some());
}
