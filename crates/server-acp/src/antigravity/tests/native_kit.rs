//! Ported from upstream's `AntigravityChildWork.testkit.ts`: a profile with a session database
//! and a child's transcript, as the agy 1.4.5 runtime writes them.

use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, params};
use serde_json::{Value, json};
use tempfile::TempDir;
use url::Url;

use crate::antigravity::native::AppDataDir;
use crate::antigravity::native::launches::ChildLaunch;

pub(super) const ROOT: &str = "7d40e54d-5977-4239-940b-246cdd81a12b";
pub(super) const CHILD: &str = "a357bf2720914589dd1ec49f7a816115";

pub(super) fn launch() -> ChildLaunch {
    ChildLaunch {
        role: "Readme Reader".to_owned(),
        prompt: "Read README.md and report the marker".to_owned(),
    }
}

pub(super) fn launch_of(role: &str, prompt: &str) -> ChildLaunch {
    ChildLaunch {
        role: role.to_owned(),
        prompt: prompt.to_owned(),
    }
}

// Mirrors the 1.4.5 runtime: Step{5: metadata{4: tool call{1 id, 2 name}}, 20: planner{7: calls},
// 143: invoke_subagent{9: specs{2 role, 3 prompt}, 10: results{1 conversation, 2 log uri}}}.
fn varint(mut value: u64) -> Vec<u8> {
    let mut bytes = Vec::new();
    while value >= 0x80 {
        bytes.push((value & 0x7f) as u8 | 0x80);
        value >>= 7;
    }
    bytes.push(value as u8);
    bytes
}

fn field(number: u64, value: &[u8]) -> Vec<u8> {
    let mut bytes = varint(number * 8 + 2);
    bytes.extend(varint(value.len() as u64));
    bytes.extend_from_slice(value);
    bytes
}

fn tool_call(id: &str) -> Vec<u8> {
    [field(1, id.as_bytes()), field(2, b"invoke_subagent")].concat()
}

/// An `INVOKE_SUBAGENT` step: the call's id, its launches and the children as `(id, log URI)`.
pub(super) fn invoke_step(
    call_id: &str,
    launches: &[ChildLaunch],
    children: &[(&str, &str)],
) -> Vec<u8> {
    let mut invoke = Vec::new();
    for launch in launches {
        let spec = [
            field(1, b"research"),
            field(2, launch.role.as_bytes()),
            field(3, launch.prompt.as_bytes()),
        ]
        .concat();
        invoke.extend(field(9, &spec));
    }
    for (id, log_uri) in children {
        let mut child = field(1, id.as_bytes());
        if !log_uri.is_empty() {
            child.extend(field(2, log_uri.as_bytes()));
        }
        invoke.extend(field(10, &child));
    }
    [
        [varint(8), varint(127)].concat(),
        field(5, &field(4, &tool_call(call_id))),
        field(143, &invoke),
    ]
    .concat()
}

pub(super) fn planner_step(call_ids: &[&str]) -> Vec<u8> {
    let calls: Vec<u8> = call_ids
        .iter()
        .flat_map(|id| field(7, &tool_call(id)))
        .collect();
    field(20, &calls)
}

pub(super) fn transcript_lines() -> Vec<Value> {
    vec![
        // Trimmed from 1.4.5: the launch envelope around the prompt the parent record already holds.
        json!({
            "step_index": 0,
            "type": "SYSTEM_MESSAGE",
            "status": "DONE",
            "content": format!(
                "<USER_REQUEST sender=\"{ROOT}\" timestamp=\"2026-10-31T18:00:00Z\">\n{}\n</USER_REQUEST>",
                launch().prompt
            ),
        }),
        // The runtime stores each argument value as JSON text.
        json!({
            "step_index": 1,
            "type": "PLANNER_RESPONSE",
            "status": "DONE",
            "tool_calls": [{ "name": "view_file", "args": { "AbsolutePath": "\"/project/README.md\"" } }],
        }),
        json!({ "step_index": 2, "type": "VIEW_FILE", "status": "DONE", "content": "2: child read marker 4242" }),
        json!({ "step_index": 3, "type": "PLANNER_RESPONSE", "status": "DONE", "content": "marker 4242 found" }),
    ]
}

/// Lines as `transcript.jsonl` holds them.
pub(super) fn jsonl(lines: &[Value]) -> String {
    lines.iter().map(|line| format!("{line}\n")).collect()
}

/// Session steps as `(idx, step_type, payload)`.
pub(super) type Steps = Vec<(i64, i64, Vec<u8>)>;

pub(super) struct Profile {
    pub dir: TempDir,
    pub transcript_path: PathBuf,
}

impl Profile {
    pub(super) fn path(&self) -> &Path {
        self.dir.path()
    }
}

/// Writes `body` at the segments below `root`, with the folders it needs.
pub(super) fn write_file(root: &Path, segments: &[&str], body: impl AsRef<[u8]>) -> PathBuf {
    let path = segments
        .iter()
        .fold(root.to_path_buf(), |path, segment| path.join(segment));
    fs::create_dir_all(path.parent().expect("a parent")).expect("folders");
    fs::write(&path, body).expect("a file");
    path
}

/// `makeProfile`: the child's transcript and the root's session database, whose steps name the
/// transcript's `file:` URL.
pub(super) fn make_profile(
    app_data: AppDataDir,
    steps: impl FnOnce(&str) -> Steps,
    transcript: Option<&str>,
) -> Profile {
    let dir = tempfile::Builder::new()
        .prefix("tern-agy-child-")
        .tempdir()
        .expect("a profile");
    let app = dir.path().join(app_data.name());
    fs::create_dir_all(app.join("conversations")).expect("conversations");
    let transcript_path = write_file(
        &app,
        &[
            "brain",
            CHILD,
            ".system_generated",
            "logs",
            "transcript.jsonl",
        ],
        transcript.map_or_else(|| jsonl(&transcript_lines()), str::to_owned),
    );
    let log_uri = Url::from_file_path(&transcript_path)
        .expect("a file URL")
        .to_string();
    let database =
        Connection::open(app.join("conversations").join(format!("{ROOT}.db"))).expect("a database");
    database
        .execute_batch(
            "CREATE TABLE steps (idx integer PRIMARY KEY, step_type integer NOT NULL DEFAULT 0, step_format integer NOT NULL DEFAULT 0, step_payload blob)",
        )
        .expect("the steps table");
    for (idx, step_type, payload) in steps(&log_uri) {
        database
            .execute(
                "INSERT INTO steps (idx, step_type, step_payload) VALUES (?, ?, ?)",
                params![idx, step_type, payload],
            )
            .expect("a step");
    }
    Profile {
        dir,
        transcript_path,
    }
}

/// `autoApproved`: a planner step whose one call launched the child.
pub(super) fn auto_approved(log_uri: &str) -> Steps {
    vec![
        (1, 15, planner_step(&["call-a"])),
        (
            2,
            127,
            invoke_step("call-a", &[launch()], &[(CHILD, log_uri)]),
        ),
    ]
}

/// Writes a JSON record below the profile's `brain` folder.
pub(super) fn write_brain(profile: &Path, segments: &[&str], value: &Value) {
    let mut path = vec!["antigravity-acp", "brain"];
    path.extend_from_slice(segments);
    write_file(profile, &path, value.to_string());
}

pub(super) fn write_transcript(profile: &Path, conversation_id: &str, lines: &[Value]) {
    write_file(
        profile,
        &[
            "antigravity-acp",
            "brain",
            conversation_id,
            ".system_generated",
            "logs",
            "transcript.jsonl",
        ],
        jsonl(lines),
    );
}

/// Writes a disk-backed swarm worker: its record, its launch message and its transcript.
pub(super) fn write_swarm_worker(
    profile: &Path,
    conversation_id: &str,
    name: &str,
    call_id: &str,
    args: &Value,
    reply: &str,
) {
    write_brain(
        profile,
        &[
            ROOT,
            ".system_generated",
            "subagents",
            &format!("{conversation_id}.json"),
        ],
        &json!({
            "conversationId": conversation_id,
            "subagentDescriptor": { "typeName": "self", "role": format!("Swarm Worker ({name})") },
            "state": "SUBAGENT_STATE_ALIVE",
        }),
    );
    write_brain(
        profile,
        &[
            conversation_id,
            ".system_generated",
            "messages",
            "launch.json",
        ],
        &json!({
            "sender": ROOT,
            "content": format!("Task for {name}"),
            "sourceMetadata": {
                "tool": {
                    "conversationId": ROOT,
                    "toolCall": { "id": call_id, "name": "swarm", "argumentsJson": args.to_string() },
                },
            },
        }),
    );
    write_transcript(
        profile,
        conversation_id,
        &[
            json!({ "step_index": 0, "type": "PLANNER_RESPONSE", "status": "DONE", "content": reply }),
        ],
    );
}
