//! What a subagent call's children did: the subagent timeline's entries
//! (`readAntigravitySubagentTranscript`) and the child work view (`readAntigravityChildWork`),
//! read from each child's own `transcript.jsonl`.

use std::fmt;
use std::path::{Path, PathBuf};

use serde::Serialize;
use tern_server_provider::failure::date_millis;
use url::Url;

use super::entries::{EntryOptions, transcript_to_subagent_entries};
use super::launches::BatchLaunch;
use super::paths::{EntryKind, managed_path, open_no_follow, profile_root, read_range};
use super::proto::{InvokeChild, InvokeRecord};
use super::records::{InvokeQuery, resolve_invoke_record};
use super::transcript::{NativeChildStep, transcript_steps};
use super::{AppDataDir, TRANSCRIPT_BYTE_CAP, brain_segments, is_native_id};
use crate::adapter::flavor::{Sibling, TranscriptEntry, TranscriptRequest};

/// The transcript budget of a whole batch, so a read stays small however many children ran.
const BATCH_TRANSCRIPT_BYTES: u64 = 512 * 1024;

/// `AntigravityChildWorkReadError`: the records could not be read.
#[derive(Debug)]
pub struct ChildWorkReadError {
    pub cause: String,
}

impl fmt::Display for ChildWorkReadError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("Could not read Antigravity subagent records.")
    }
}

impl std::error::Error for ChildWorkReadError {}

/// `OrchestrationV2NativeChildWork`: one child's work, read only.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeChildWork {
    pub conversation_id: String,
    pub role: String,
    pub prompt: String,
    /// `None` when the child has no readable transcript.
    pub steps: Option<Vec<NativeChildStep>>,
    /// Earlier steps were left out to keep the read bounded.
    pub truncated: bool,
}

/// A transcript's retained tail.
struct RawTranscript {
    contents: String,
    truncated: bool,
}

/// Node's `fileURLToPath` on POSIX: a `file:` URL without a host, whose path names no encoded
/// slash and decodes as UTF-8.
fn file_url_to_path(uri: &str) -> Option<PathBuf> {
    let url = Url::parse(uri).ok()?;
    if url.scheme() != "file" || url.host_str().is_some_and(|host| !host.is_empty()) {
        return None;
    }
    let path = url.path();
    if path.to_ascii_lowercase().contains("%2f") {
        return None;
    }
    let bytes = path.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let hex = bytes.get(index + 1..index + 3)?;
            let hex = std::str::from_utf8(hex).ok()?;
            decoded.push(u8::from_str_radix(hex, 16).ok()?);
            index += 3;
        } else {
            decoded.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(decoded).ok().map(PathBuf::from)
}

/// `readChildTranscriptRaw`: the tail of the transcript at the child's own unlinked profile
/// path, starting on a line; `None` when it is not there or a record names another file.
fn read_child_transcript_raw(
    profile_root: &Path,
    app_data: AppDataDir,
    child: &InvokeChild,
    byte_cap: u64,
) -> Option<RawTranscript> {
    let segments = brain_segments(
        app_data,
        &child.conversation_id,
        &["logs", "transcript.jsonl"],
    );
    let expected = managed_path(profile_root, &segments, EntryKind::File)?.path;
    if let Some(log_uri) = &child.log_uri {
        let named = file_url_to_path(log_uri)?;
        if std::fs::canonicalize(named).ok()? != expected {
            return None;
        }
    }
    let file = open_no_follow(&expected).ok()?;
    let info = file.metadata().ok()?;
    if !info.is_file() {
        return None;
    }
    let size = info.len();
    let tail_start = size.saturating_sub(byte_cap);
    // One extra byte tells whether the retained tail starts on a line boundary.
    let read_start = tail_start.saturating_sub(1);
    let bytes = read_range(&file, read_start, size).ok()?;
    let mut line_start = 0;
    if tail_start > 0 {
        let Some(newline) = bytes.iter().position(|&byte| byte == b'\n') else {
            return Some(RawTranscript {
                contents: String::new(),
                truncated: true,
            });
        };
        line_start = newline + 1;
    }
    Some(RawTranscript {
        contents: String::from_utf8_lossy(&bytes[line_start..]).into_owned(),
        truncated: tail_start > 0,
    })
}

/// Each child's share of the batch's transcript budget.
fn byte_cap(record: &InvokeRecord) -> u64 {
    TRANSCRIPT_BYTE_CAP.min(BATCH_TRANSCRIPT_BYTES / record.children.len().max(1) as u64)
}

/// `readAntigravitySubagentTranscript`: the timeline entries (thinking, typed tool calls,
/// messages, errors) of the children a subagent call launched. Empty when the records prove
/// nothing or cannot be read.
#[allow(dead_code, reason = "Antigravity's flavor reads subagent transcripts")]
pub(crate) fn read_subagent_transcript(
    profile_directory: &Path,
    app_data: AppDataDir,
    request: &TranscriptRequest,
) -> Vec<TranscriptEntry> {
    if !is_native_id(&request.session_id) {
        return Vec::new();
    }
    let Some(profile_root) = profile_root(profile_directory) else {
        return Vec::new();
    };
    let launch = BatchLaunch {
        title: request.launch_title.clone(),
        prompt: request.launch_prompt.clone(),
    };
    let query = InvokeQuery {
        root_session_id: &request.session_id,
        native_task_id: &request.native_task_id,
        child_session_id: request.child_session_id.as_deref(),
        launch: &launch,
        siblings: &request.siblings,
    };
    let Ok(Some(record)) = resolve_invoke_record(&profile_root, app_data, &query) else {
        return Vec::new();
    };
    let byte_cap = byte_cap(&record);
    let multi_child = record.children.len() > 1;
    let per_child: Vec<Vec<TranscriptEntry>> = record
        .children
        .iter()
        .enumerate()
        .map(|(index, child)| {
            let Some(raw) = read_child_transcript_raw(&profile_root, app_data, child, byte_cap)
                .filter(|raw| !raw.contents.is_empty())
            else {
                return Vec::new();
            };
            let launch = record.launches.get(index);
            // Prefix even a lone child, so its item ids hold when a sibling appears later.
            let prefix = format!("{}:", child.conversation_id);
            let label = launch
                .map(|launch| launch.role.as_str())
                .filter(|role| !role.is_empty())
                .unwrap_or(&child.conversation_id);
            transcript_to_subagent_entries(
                &raw.contents,
                EntryOptions {
                    prompt: launch.map_or(&request.launch_prompt, |launch| &launch.prompt),
                    child_prefix: &prefix,
                    child_label: multi_child.then_some(label),
                    finalize: request.finalize,
                },
            )
            .into_iter()
            .map(|entry| TranscriptEntry {
                child_key: Some(child.conversation_id.clone()),
                ..entry
            })
            .collect()
        })
        .collect();
    if !multi_child {
        return per_child.into_iter().flatten().collect();
    }
    // Undated entries take their child's previous time, so the order stays total.
    let mut keyed: Vec<(i64, TranscriptEntry)> = per_child
        .into_iter()
        .flat_map(|entries| {
            let mut last_ms = 0;
            entries.into_iter().map(move |entry| {
                if let Some(ms) = entry.created_at.as_deref().and_then(date_millis) {
                    last_ms = ms;
                }
                (last_ms, entry)
            })
        })
        .collect();
    // A stable sort keeps each entry's position among equal times.
    keyed.sort_by_key(|(ms, _)| *ms);
    keyed.into_iter().map(|(_, entry)| entry).collect()
}

/// `readAntigravityChildWork`: the children a subagent call launched, proven by the parent's own
/// session record, with the steps of each one's transcript. `siblings` are the thread's other
/// Antigravity batches from this instance.
#[allow(dead_code, reason = "Antigravity's flavor reads child work")]
pub(crate) fn read_child_work(
    profile_directory: &Path,
    app_data: AppDataDir,
    root_session_id: &str,
    native_task_id: &str,
    launch: &BatchLaunch,
    siblings: &[Sibling],
) -> Result<Vec<NativeChildWork>, ChildWorkReadError> {
    if !is_native_id(root_session_id) {
        return Ok(Vec::new());
    }
    let Some(profile_root) = profile_root(profile_directory) else {
        return Ok(Vec::new());
    };
    let query = InvokeQuery {
        root_session_id,
        native_task_id,
        child_session_id: None,
        launch,
        siblings,
    };
    let record = resolve_invoke_record(&profile_root, app_data, &query).map_err(|error| {
        ChildWorkReadError {
            cause: error.to_string(),
        }
    })?;
    let Some(record) = record else {
        return Ok(Vec::new());
    };
    let byte_cap = byte_cap(&record);
    Ok(record
        .children
        .iter()
        .enumerate()
        .map(|(index, child)| {
            let launch = record.launches.get(index);
            let prompt = launch.map_or("", |launch| launch.prompt.as_str());
            let transcript = read_child_transcript_raw(&profile_root, app_data, child, byte_cap);
            NativeChildWork {
                conversation_id: child.conversation_id.clone(),
                role: launch.map(|launch| launch.role.clone()).unwrap_or_default(),
                prompt: prompt.to_owned(),
                truncated: transcript.as_ref().is_some_and(|raw| raw.truncated),
                steps: transcript.map(|raw| {
                    if raw.contents.is_empty() {
                        Vec::new()
                    } else {
                        transcript_steps(&raw.contents, prompt)
                    }
                }),
            }
        })
        .collect())
}
