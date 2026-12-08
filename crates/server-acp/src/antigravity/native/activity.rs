//! What a session is still doing, by its records: detached children still at work
//! (`readAntigravityChildrenAtWork`), a reply agy has queued (`readAntigravityPendingReply`), and
//! the model it ran (`readAntigravityExecutedModel`). Each fails closed when the records are
//! missing, linked or unreadable.

use std::collections::HashMap;
use std::path::Path;

use super::paths::{
    EntryKind, managed_path, open_no_follow, profile_root, read_dir_names, read_range, read_text,
};
use super::records::{
    detached_launch_call, list_detached_child_ids, optional_object, optional_string, parse_object,
    read_detached_subagent, read_inbox,
};
use super::transcript::{TranscriptStep, decode_transcript_line};
use super::{AppDataDir, MAX_STEP_BYTES, TRANSCRIPT_BYTE_CAP, brain_segments, is_native_id};
use crate::model::js::js_trim;

const PENDING_REPLY_TAIL_BYTES: u64 = 64 * 1024;
const MAX_MESSAGE_FILES: usize = 256;
const HIGH_PRIORITY_MESSAGE: &str = "MESSAGE_PRIORITY_HIGH";
const LOW_PRIORITY_MESSAGE: &str = "MESSAGE_PRIORITY_LOW";

/// A swarm worker as the root's `swarm/members.json` lists it.
struct DiskSwarmMember {
    killed: bool,
    parked: bool,
}

/// `decodeSwarmRoster`'s members: `None` when the roster does not decode.
fn decode_swarm_members(text: &str) -> Option<Vec<(String, HashMap<&'static str, String>)>> {
    let object = parse_object(text).ok()?;
    let Some(members) = optional_object(&object, "members").ok()? else {
        return Some(Vec::new());
    };
    members
        .iter()
        .map(|(name, member)| {
            let member = member.as_object()?;
            let mut fields = HashMap::new();
            for key in [
                "conversation_id",
                "role",
                "desired_state",
                "phase",
                "wake_mode",
            ] {
                if let Some(value) = optional_string(member, key).ok()? {
                    fields.insert(key, value);
                }
            }
            Some((name.clone(), fields))
        })
        .collect()
}

/// `readDiskSwarmMembersByConversationId`: the root's swarm workers by conversation; none when
/// the roster is missing, linked, oversized or unreadable.
fn read_disk_swarm_members(
    profile_root: &Path,
    app_data: AppDataDir,
    root_session_id: &str,
) -> HashMap<String, DiskSwarmMember> {
    let segments = brain_segments(app_data, root_session_id, &["swarm", "members.json"]);
    let Some(file) = managed_path(profile_root, &segments, EntryKind::File)
        .filter(|file| file.info.len() <= MAX_STEP_BYTES)
    else {
        return HashMap::new();
    };
    let Some(members) = read_text(&file.path)
        .ok()
        .and_then(|text| decode_swarm_members(&text))
    else {
        return HashMap::new();
    };
    let mut by_conversation = HashMap::new();
    for (_, member) in members {
        let Some(conversation_id) = member.get("conversation_id").filter(|id| is_native_id(id))
        else {
            continue;
        };
        if member.get("role").map_or("worker", String::as_str) == "coordinator" {
            continue;
        }
        let is = |key: &str, values: &[&str]| {
            member
                .get(key)
                .is_some_and(|value| values.contains(&value.as_str()))
        };
        by_conversation.insert(
            conversation_id.clone(),
            DiskSwarmMember {
                killed: is("desired_state", &["KILLED"]) || is("phase", &["KILLED"]),
                parked: is("wake_mode", &["mentions", "anything"]),
            },
        );
    }
    by_conversation
}

/// `readAntigravityChildrenAtWork`. agy 1.5 children outlive their `invoke_subagent` call and the
/// agent reports no end for them: a child is done, or waits for guidance, once its message or
/// idle notice is in the parent's inbox or its record says it was killed. These are the launching
/// tool call ids, of `tool_call_ids`, of children with neither; none when the records prove
/// nothing.
#[allow(
    dead_code,
    reason = "Antigravity's flavor asks which subagents outlive a prompt"
)]
pub(crate) fn read_children_at_work(
    profile_directory: &Path,
    app_data: AppDataDir,
    root_session_id: &str,
    tool_call_ids: &[String],
) -> Vec<String> {
    if !is_native_id(root_session_id) {
        return Vec::new();
    }
    let read = || -> Result<Vec<String>, ()> {
        let profile_root = profile_root(profile_directory).ok_or(())?;
        let Some(child_ids) = list_detached_child_ids(&profile_root, app_data, root_session_id)
        else {
            return Ok(Vec::new());
        };
        // A child that ends its turn without send_message is reported by the runtime's "has
        // gone idle" notice, which names the child only in its metadata.
        let reported: Vec<Option<String>> = read_inbox(&profile_root, app_data, root_session_id)?
            .into_iter()
            .map(|message| {
                if message.sender == "system" {
                    message.source_conversation_id
                } else {
                    Some(message.sender)
                }
            })
            .collect();
        let swarm_members = read_disk_swarm_members(&profile_root, app_data, root_session_id);
        let mut at_work: Vec<String> = Vec::new();
        let mut add = |id: &str| {
            if !at_work.iter().any(|known| known == id) {
                at_work.push(id.to_owned());
            }
        };
        for child_id in &child_ids {
            if reported.iter().any(|id| id.as_deref() == Some(child_id)) {
                continue;
            }
            if swarm_members
                .get(child_id)
                .is_some_and(|member| member.killed || member.parked)
            {
                continue;
            }
            // `manage_subagents` kill only marks the record; a killed child never reports.
            let subagent =
                read_detached_subagent(&profile_root, app_data, root_session_id, child_id);
            if subagent.and_then(|subagent| subagent.state).as_deref()
                == Some("SUBAGENT_STATE_KILLED")
            {
                continue;
            }
            let direct_task_id = format!("swarm:{child_id}");
            if tool_call_ids.contains(&direct_task_id) {
                add(&direct_task_id);
            }
            for message in read_inbox(&profile_root, app_data, child_id)? {
                if let Some(launch) = detached_launch_call(&message, root_session_id)
                    && tool_call_ids.contains(&launch.id)
                {
                    add(&launch.id);
                }
            }
        }
        Ok(at_work)
    };
    read().unwrap_or_default()
}

/// `decodeReadReceipts`: which messages agy marked read.
fn decode_read_receipts(text: &str) -> Option<HashMap<String, bool>> {
    parse_object(text)
        .ok()?
        .into_iter()
        .map(|(id, read)| read.as_bool().map(|read| (id, read)))
        .collect()
}

/// `decodeInboxPriorityMessage`: a message's id and priority.
fn decode_priority_message(text: &str) -> Option<(Option<String>, Option<String>)> {
    let object = parse_object(text).ok()?;
    Some((
        optional_string(&object, "id").ok()?,
        optional_string(&object, "priority").ok()?,
    ))
}

/// `hasUnreadWakingInboxMessage`: an unread high priority message waits in the session's inbox.
fn has_unread_waking_inbox_message(
    profile_root: &Path,
    app_data: AppDataDir,
    session_id: &str,
) -> bool {
    let directory = brain_segments(app_data, session_id, &["messages"]);
    let Some(inbox) = managed_path(profile_root, &directory, EntryKind::Directory) else {
        return false;
    };
    let Ok(entries) = read_dir_names(&inbox.path) else {
        return false;
    };
    let message_names: Vec<&String> = entries
        .iter()
        .filter(|name| name.ends_with(".json") && *name != "read.json")
        .collect();
    if message_names.is_empty() || message_names.len() > MAX_MESSAGE_FILES {
        return false;
    }
    let file_at = |name: &str| {
        let mut segments = directory.clone();
        segments.push(name);
        managed_path(profile_root, &segments, EntryKind::File)
            .filter(|file| file.info.len() <= MAX_STEP_BYTES)
    };
    let mut receipts = HashMap::new();
    if entries.iter().any(|name| name == "read.json") {
        let Some(receipts_file) = file_at("read.json") else {
            return false;
        };
        let Some(decoded) = read_text(&receipts_file.path)
            .ok()
            .and_then(|text| decode_read_receipts(&text))
        else {
            return false;
        };
        receipts = decoded;
    }
    let is_read = |id: &str| receipts.get(id) == Some(&true);
    for name in message_names {
        let file_id = name.strip_suffix(".json").unwrap_or(name);
        if is_read(file_id) {
            continue;
        }
        let Some((id, priority)) = file_at(name)
            .and_then(|file| read_text(&file.path).ok())
            .and_then(|text| decode_priority_message(&text))
        else {
            continue;
        };
        if id.as_deref().is_some_and(is_read) {
            continue;
        }
        if priority.as_deref() == Some(HIGH_PRIORITY_MESSAGE) {
            return true;
        }
    }
    false
}

/// A session's own `transcript.jsonl`, opened without following a link.
fn open_transcript(
    profile_root: &Path,
    app_data: AppDataDir,
    session_id: &str,
) -> Option<(std::fs::File, u64)> {
    let segments = brain_segments(app_data, session_id, &["logs", "transcript.jsonl"]);
    let transcript = managed_path(profile_root, &segments, EntryKind::File)?;
    let file = open_no_follow(&transcript.path).ok()?;
    let info = file.metadata().ok()?;
    info.is_file().then_some((file, info.len()))
}

/// `readLastTranscriptLine`: the transcript's last step, from its last 64 KiB, else its last
/// 256 KiB.
fn read_last_transcript_line(
    profile_root: &Path,
    app_data: AppDataDir,
    session_id: &str,
) -> Option<TranscriptStep> {
    let (file, size) = open_transcript(profile_root, app_data, session_id)?;
    if size == 0 {
        return None;
    }
    for byte_cap in [PENDING_REPLY_TAIL_BYTES, TRANSCRIPT_BYTE_CAP] {
        let start = size.saturating_sub(byte_cap);
        let bytes = read_range(&file, start, size).ok()?;
        let end = bytes.len()
            - bytes
                .iter()
                .rev()
                .take_while(|&&byte| byte == b'\n' || byte == b'\r')
                .count();
        if end == 0 {
            if start == 0 {
                return None;
            }
            continue;
        }
        let trimmed = &bytes[..end];
        let last_newline = trimmed.iter().rposition(|&byte| byte == b'\n');
        if last_newline.is_none() && start > 0 {
            continue;
        }
        let line = &trimmed[last_newline.map_or(0, |at| at + 1)..];
        return decode_transcript_line(&String::from_utf8_lossy(line));
    }
    None
}

/// `readAntigravityPendingReply`: agy has a high priority wake queued in the session's inbox, or
/// already took it as the transcript's trailing `SYSTEM_MESSAGE` with no `PLANNER_RESPONSE` yet.
#[allow(
    dead_code,
    reason = "Antigravity's flavor asks whether a reply is pending"
)]
pub(crate) fn read_pending_reply(
    profile_directory: &Path,
    app_data: AppDataDir,
    session_id: &str,
) -> bool {
    if !is_native_id(session_id) {
        return false;
    }
    let Some(profile_root) = profile_root(profile_directory) else {
        return false;
    };
    if has_unread_waking_inbox_message(&profile_root, app_data, session_id) {
        return true;
    }
    let Some(last_step) = read_last_transcript_line(&profile_root, app_data, session_id) else {
        return false;
    };
    if last_step.step_type != "SYSTEM_MESSAGE" {
        return false;
    }
    last_step.content.is_none_or(|content| {
        content.contains(&format!("priority={HIGH_PRIORITY_MESSAGE}"))
            || !content.contains(&format!("priority={LOW_PRIORITY_MESSAGE}"))
    })
}

/// `readAntigravityExecutedModel`: the model the latest `PLANNER_RESPONSE` since the last user
/// prompt names, in the transcript's tail. agy reports the model it ran only there, not over ACP.
#[allow(
    dead_code,
    reason = "Antigravity's flavor reads the model a session ran"
)]
pub(crate) fn read_executed_model(
    profile_directory: &Path,
    app_data: AppDataDir,
    session_id: &str,
) -> Option<String> {
    if !is_native_id(session_id) {
        return None;
    }
    let profile_root = profile_root(profile_directory)?;
    let (file, size) = open_transcript(&profile_root, app_data, session_id)?;
    let bytes = read_range(&file, size.saturating_sub(TRANSCRIPT_BYTE_CAP), size).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    for line in text.split('\n').rev() {
        let Some(step) = decode_transcript_line(line) else {
            continue;
        };
        if step.step_type == "USER_INPUT" {
            return None;
        }
        if step.step_type == "PLANNER_RESPONSE"
            && let Some(model) = step.model.as_deref().map(js_trim)
            && !model.is_empty()
        {
            return Some(model.to_owned());
        }
    }
    None
}
