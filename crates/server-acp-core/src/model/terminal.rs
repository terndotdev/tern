//! Agent-owned ACP terminals (`terminal_update` and `terminal_output_chunk`), ported from
//! upstream's `runtimeModel.ts` (`applyAcpAgentTerminalUpdate`): their command, folder, output
//! tail and exit status.

use serde_json::Value;

/// The terminal output the projection reads, in UTF-16 code units. CommandOutputHub reads the last
/// 256 KiB; more is retained so its display cut stays unchanged.
pub const MAX_AGENT_TERMINAL_OUTPUT_CHARS: usize = 320 * 1024;
/// A UTF-16 code unit is at most 3 UTF-8 bytes, so the post-trim floor still holds the projected
/// tail.
const MAX_ACP_TERMINAL_OUTPUT_BYTES: usize = 4 * MAX_AGENT_TERMINAL_OUTPUT_CHARS;
const ACP_TERMINAL_OUTPUT_TRIM_BYTES: usize = 256 * 1024;
const MAX_ACP_TERMINAL_FRAME_BYTES: usize = 16 * 1024 * 1024;

/// An agent-owned terminal as tern keeps it (`AcpAgentTerminalState`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AcpAgentTerminalState {
    /// The command it runs.
    pub command: Option<String>,
    /// The folder it runs in.
    pub cwd: Option<String>,
    /// The tail of its output.
    pub output: String,
    /// UTF-8 byte length of `output`.
    pub output_bytes: usize,
    /// Its ACP `TerminalExitStatus`, once it exited.
    pub exit_status: Option<Value>,
    /// The bytes of a character the last chunk cut short.
    pub pending_output_bytes: Option<Vec<u8>>,
}

fn base64_value(code: u8) -> Option<u8> {
    match code {
        b'A'..=b'Z' => Some(code - b'A'),
        b'a'..=b'z' => Some(code - b'a' + 26),
        b'0'..=b'9' => Some(code - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

/// The bytes of a base64 frame, or `None` for one that is malformed or larger than 16 MiB.
fn decode_base64_terminal_frame(encoded: &str) -> Option<Vec<u8>> {
    if encoded.len() > MAX_ACP_TERMINAL_FRAME_BYTES.div_ceil(3) * 4 {
        return None;
    }
    let padding = if encoded.ends_with("==") {
        2
    } else if encoded.ends_with('=') {
        1
    } else {
        0
    };
    let data_length = encoded.len() - padding;
    if encoded.len() % 4 == 1
        || (padding > 0 && !encoded.len().is_multiple_of(4))
        || (padding == 1 && data_length % 4 != 3)
        || (padding == 2 && data_length % 4 != 2)
    {
        return None;
    }
    let values = encoded.as_bytes()[..data_length]
        .iter()
        .map(|code| base64_value(*code))
        .collect::<Option<Vec<u8>>>()?;
    let mut decoded = Vec::with_capacity(values.len() * 3 / 4);
    for group in values.chunks(4) {
        let bits = group.iter().enumerate().fold(0u32, |bits, (index, value)| {
            bits | (u32::from(*value) << (18 - 6 * index))
        });
        let bytes = bits.to_be_bytes();
        decoded.extend_from_slice(&bytes[1..group.len()]);
    }
    (decoded.len() <= MAX_ACP_TERMINAL_FRAME_BYTES).then_some(decoded)
}

/// Where a UTF-8 sequence the bytes end inside of starts, or their length when they end whole.
fn trailing_incomplete_utf8_start(bytes: &[u8]) -> usize {
    let Some(lead_index) = bytes.iter().rposition(|byte| byte & 0xc0 != 0x80) else {
        return bytes.len();
    };
    let expected = match bytes[lead_index] {
        0xc2..=0xdf => 2,
        0xe0..=0xef => 3,
        0xf0..=0xf4 => 4,
        _ => 1,
    };
    if bytes.len() - lead_index < expected {
        lead_index
    } else {
        bytes.len()
    }
}

/// The text of a chunk after the bytes left over from the last one, and the bytes of a character
/// it cuts short.
fn decode_terminal_output_chunk(
    pending: Option<&[u8]>,
    encoded: &str,
) -> Option<(String, Option<Vec<u8>>)> {
    let frame = decode_base64_terminal_frame(encoded)?;
    let mut bytes = pending.map(<[u8]>::to_vec).unwrap_or_default();
    bytes.extend_from_slice(&frame);
    let complete_end = trailing_incomplete_utf8_start(&bytes);
    let text = String::from_utf8_lossy(&bytes[..complete_end]).into_owned();
    let pending = (complete_end != bytes.len()).then(|| bytes[complete_end..].to_vec());
    Some((text, pending))
}

/// The output with `text` appended, past the cap cut by a further 256 KiB at a character boundary
/// so flattening the retained string is amortized; and its byte length.
fn append_terminal_output(output: &str, output_bytes: usize, text: &str) -> (String, usize) {
    let combined = format!("{output}{text}");
    let combined_bytes = output_bytes + text.len();
    if combined_bytes <= MAX_ACP_TERMINAL_OUTPUT_BYTES {
        return (combined, combined_bytes);
    }
    let excess = combined_bytes - MAX_ACP_TERMINAL_OUTPUT_BYTES;
    let mut start = 0;
    let mut dropped = 0;
    let mut chars = combined.chars();
    while dropped < excess + ACP_TERMINAL_OUTPUT_TRIM_BYTES {
        let Some(c) = chars.next() else {
            break;
        };
        dropped += c.len_utf8();
        start += c.len_utf8();
    }
    (combined[start..].to_owned(), combined_bytes - dropped)
}

/// The terminal after an ACP `terminal_update` or `terminal_output_chunk` update
/// (`applyAcpAgentTerminalUpdate`). A malformed or oversized frame leaves it as it was.
pub fn apply_acp_agent_terminal_update(
    previous: Option<&AcpAgentTerminalState>,
    update: &Value,
) -> AcpAgentTerminalState {
    let mut next = previous.cloned().unwrap_or_default();
    if update.get("sessionUpdate").and_then(Value::as_str) == Some("terminal_output_chunk") {
        let Some(encoded) = update.get("data").and_then(Value::as_str) else {
            return next;
        };
        let Some((text, pending)) =
            decode_terminal_output_chunk(next.pending_output_bytes.as_deref(), encoded)
        else {
            return next;
        };
        (next.output, next.output_bytes) =
            append_terminal_output(&next.output, next.output_bytes, &text);
        next.pending_output_bytes = pending;
        return next;
    }
    match update.get("command") {
        Some(Value::Null) => next.command = None,
        Some(Value::String(command)) => next.command = Some(command.clone()),
        _ => {}
    }
    match update.get("cwd") {
        Some(Value::Null) => next.cwd = None,
        Some(Value::String(cwd)) => next.cwd = Some(cwd.clone()),
        _ => {}
    }
    let decoded = match update.get("output") {
        None => None,
        Some(Value::Null) => Some((String::new(), None)),
        Some(output) => output
            .get("data")
            .and_then(Value::as_str)
            .and_then(|encoded| decode_terminal_output_chunk(None, encoded)),
    };
    if let Some((text, pending)) = decoded {
        (next.output, next.output_bytes) = append_terminal_output("", 0, &text);
        next.pending_output_bytes = pending;
    }
    match update.get("exitStatus") {
        None => {}
        Some(Value::Null) => next.exit_status = None,
        Some(exit_status) => {
            let pending_text = next
                .pending_output_bytes
                .take()
                .map(|pending| String::from_utf8_lossy(&pending).into_owned())
                .unwrap_or_default();
            (next.output, next.output_bytes) =
                append_terminal_output(&next.output, next.output_bytes, &pending_text);
            next.exit_status = Some(exit_status.clone());
        }
    }
    next
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::model::js::{js_slice, utf16_len};

    fn base64(bytes: &[u8]) -> String {
        const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for group in bytes.chunks(3) {
            let bits = group.iter().enumerate().fold(0u32, |bits, (index, byte)| {
                bits | (u32::from(*byte) << (16 - 8 * index))
            });
            for index in 0..4 {
                if index <= group.len() {
                    out.push(ALPHABET[(bits >> (18 - 6 * index) & 63) as usize] as char);
                } else {
                    out.push('=');
                }
            }
        }
        out
    }

    fn chunk(bytes: &[u8]) -> Value {
        json!({ "sessionUpdate": "terminal_output_chunk", "terminalId": "t", "data": base64(bytes) })
    }

    fn tail(value: &str, units: usize) -> String {
        let length = utf16_len(value);
        js_slice(value, length.saturating_sub(units), length)
    }

    #[test]
    fn applies_snapshots_and_output_chunks() {
        let snapshot = apply_acp_agent_terminal_update(
            None,
            &json!({
                "sessionUpdate": "terminal_update",
                "terminalId": "terminal-1",
                "command": "pnpm test",
                "cwd": "/workspace",
                "output": { "data": base64(b"first line\n") },
            }),
        );
        let chunked = apply_acp_agent_terminal_update(Some(&snapshot), &chunk(b"second line\n"));
        let completed = apply_acp_agent_terminal_update(
            Some(&chunked),
            &json!({ "sessionUpdate": "terminal_update", "terminalId": "terminal-1", "exitStatus": { "exitCode": 0 } }),
        );
        assert_eq!(
            completed,
            AcpAgentTerminalState {
                command: Some("pnpm test".to_owned()),
                cwd: Some("/workspace".to_owned()),
                output: "first line\nsecond line\n".to_owned(),
                output_bytes: 23,
                exit_status: Some(json!({ "exitCode": 0 })),
                pending_output_bytes: None,
            }
        );
    }

    #[test]
    fn keeps_characters_split_across_chunks() {
        let bytes = "A🙂B".as_bytes();
        let first = apply_acp_agent_terminal_update(None, &chunk(&bytes[..3]));
        let second = apply_acp_agent_terminal_update(Some(&first), &chunk(&bytes[3..]));
        assert_eq!(first.output, "A");
        assert!(first.pending_output_bytes.is_some());
        assert_eq!(second.output, "A🙂B");
        assert_eq!(second.pending_output_bytes, None);
    }

    #[test]
    fn retains_only_the_tail_the_projection_reads() {
        let projected = 320 * 1024;
        let mut state = None;
        let mut full = String::new();
        for index in 0..64 {
            let text = format!("{}é", (index % 10).to_string().repeat(64 * 1024 - 1));
            full.push_str(&text);
            state = Some(apply_acp_agent_terminal_update(
                state.as_ref(),
                &chunk(text.as_bytes()),
            ));
        }
        let state = state.unwrap();
        assert!(state.output_bytes <= 4 * projected);
        assert_eq!(state.output_bytes, state.output.len());
        assert_eq!(tail(&state.output, projected), tail(&full, projected));
    }

    #[test]
    fn trims_full_output_by_a_further_256_kib_at_a_character_boundary() {
        let cap = 1280 * 1024;
        let step = 256 * 1024;
        let seeded = apply_acp_agent_terminal_update(
            None,
            &json!({
                "sessionUpdate": "terminal_update",
                "terminalId": "terminal-cap",
                "output": { "data": base64(format!("{}é{}", "a".repeat(step), "a".repeat(cap - step - 3)).as_bytes()) },
            }),
        );
        assert_eq!(seeded.output_bytes, cap - 1);
        let full = apply_acp_agent_terminal_update(Some(&seeded), &chunk(b"b"));
        assert_eq!(full.output_bytes, cap);
        assert_eq!(utf16_len(&full.output), cap - 1);
        // The cut at one byte past the cap plus 256 KiB falls inside "é", so the whole character
        // goes.
        let trimmed = apply_acp_agent_terminal_update(Some(&full), &chunk(b"c"));
        assert_eq!(trimmed.output_bytes, cap - step - 1);
        assert_eq!(utf16_len(&trimmed.output), cap - step - 1);
        assert!(trimmed.output.starts_with("aa"));
        assert!(trimmed.output.ends_with("abc"));
        let appended = apply_acp_agent_terminal_update(Some(&trimmed), &chunk("🙂".as_bytes()));
        assert!(appended.output.ends_with("abc🙂"));
        assert_eq!(appended.output_bytes, cap - step + 3);
        let refilled = apply_acp_agent_terminal_update(
            Some(&appended),
            &chunk("x".repeat(step - 3).as_bytes()),
        );
        assert_eq!(refilled.output_bytes, cap);
        let pending =
            apply_acp_agent_terminal_update(Some(&refilled), &chunk(&"🙂".as_bytes()[..2]));
        let exited = apply_acp_agent_terminal_update(
            Some(&pending),
            &json!({ "sessionUpdate": "terminal_update", "terminalId": "terminal-cap", "exitStatus": { "exitCode": 1 } }),
        );
        assert!(exited.output.ends_with("xxx\u{FFFD}"));
        assert_eq!(exited.output_bytes, cap - step);
        assert_eq!(exited.output_bytes, exited.output.len());
        let cleared = apply_acp_agent_terminal_update(
            Some(&exited),
            &json!({ "sessionUpdate": "terminal_update", "terminalId": "terminal-cap", "output": null }),
        );
        assert_eq!(cleared.output, "");
        assert_eq!(cleared.output_bytes, 0);
        assert_eq!(cleared.exit_status, Some(json!({ "exitCode": 1 })));
    }

    #[test]
    fn drops_malformed_and_oversized_frames() {
        let seeded = apply_acp_agent_terminal_update(None, &chunk(b"kept"));
        let malformed = json!({ "sessionUpdate": "terminal_output_chunk", "terminalId": "t", "data": "not base64!" });
        assert_eq!(
            apply_acp_agent_terminal_update(Some(&seeded), &malformed),
            seeded
        );
        let oversized = chunk(&vec![0; 16 * 1024 * 1024 + 1]);
        assert_eq!(
            apply_acp_agent_terminal_update(Some(&seeded), &oversized),
            seeded
        );
        assert_eq!(decode_base64_terminal_frame("YQ"), Some(b"a".to_vec()));
        assert_eq!(decode_base64_terminal_frame("YQ="), None);
        assert_eq!(decode_base64_terminal_frame("YWI="), Some(b"ab".to_vec()));
    }
}
