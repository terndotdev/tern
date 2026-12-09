//! What a prompt may carry into Claude's session: its images and PDFs, within the budget a
//! session keeps for them (`makeClaudeAttachmentBudget`, `estimateClaudePdfPages`), and the
//! notes apps leave for the agent (`withClaudeAppContext`).
//!
//! Claude keeps every image and document it was sent until its history is compacted, so the
//! session counts what each one adds and leaves a file as a path once the budget is spent.

use base64::Engine;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

/// `CLAUDE_ATTACHMENT_MAX_BYTES`: room below Anthropic's 32 MB request limit, base64 included.
pub(crate) const MAX_BYTES: i64 = 28 * 1024 * 1024;
/// `CLAUDE_ATTACHMENT_MAX_PAGES`: the PDF page limit of models with less than a 1M context.
pub(crate) const MAX_PAGES: i64 = 100;
/// `PROVIDER_SEND_TURN_MAX_FILE_BYTES`.
pub(crate) const MAX_FILE_BYTES: i64 = 50 * 1024 * 1024;

/// Pages and bytes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Used {
    pub pages: i64,
    pub bytes: i64,
}

impl Used {
    fn add(&mut self, other: Used) {
        self.pages += other.pages;
        self.bytes += other.bytes;
    }

    fn sub(&mut self, other: Used) {
        self.pages -= other.pages;
        self.bytes -= other.bytes;
    }
}

/// A session's attachment budget (`makeClaudeAttachmentBudget`): what its history holds and what
/// prompts not yet delivered reserved.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Budget {
    pub committed: Used,
    pub pending: Used,
    /// What the history held when a compaction started (`compacting`): files offered while it
    /// runs are outside the history it removes.
    pub compacting: Option<Used>,
}

impl Budget {
    /// The budget a provider thread recorded (`nativeMetadata.claudeAttachmentBudget`). Older
    /// threads recorded none and start empty.
    pub(crate) fn recorded(provider_thread: &Value) -> Self {
        let recorded = &provider_thread["nativeMetadata"]["claudeAttachmentBudget"];
        Self {
            committed: Used {
                pages: recorded["pagesUsed"].as_i64().unwrap_or(0),
                bytes: recorded["bytesUsed"].as_i64().unwrap_or(0),
            },
            ..Self::default()
        }
    }

    pub(crate) fn remaining_pages(&self) -> i64 {
        MAX_PAGES - self.committed.pages - self.pending.pages
    }

    pub(crate) fn remaining_bytes(&self) -> i64 {
        MAX_BYTES - self.committed.bytes - self.pending.bytes
    }

    /// Holds `used` for a prompt on its way.
    pub(crate) fn reserve(&mut self, used: Used) {
        self.pending.add(used);
    }

    /// The prompt was delivered: what it reserved is in the history now.
    pub(crate) fn commit(&mut self, used: Used) {
        self.pending.sub(used);
        self.committed.add(used);
    }

    /// The prompt was never sent.
    pub(crate) fn release(&mut self, used: Used) {
        self.pending.sub(used);
    }

    /// Claude dropped a delivered prompt unread, so its files never entered the history.
    pub(crate) fn refund(&mut self, used: Used) {
        self.committed.sub(used);
    }

    /// A compaction started: what the history holds now is what it can remove.
    pub(crate) fn compaction_started(&mut self) {
        self.compacting = Some(self.committed);
    }

    /// A compaction ended. One that kept part of the history cannot say which files that part
    /// held, so their share stays counted.
    pub(crate) fn compaction_ended(&mut self, kept_part: bool) {
        let compacted = self.compacting.take().unwrap_or(self.committed);
        if !kept_part {
            self.committed.sub(compacted);
        }
    }

    /// A compaction failed or stopped: the history keeps everything.
    pub(crate) fn compaction_abandoned(&mut self) {
        self.compacting = None;
    }

    /// As `nativeMetadata.claudeAttachmentBudget`.
    pub(crate) fn recorded_value(&self) -> Value {
        json!({ "bytesUsed": self.committed.bytes, "pagesUsed": self.committed.pages })
    }
}

/// `Buffer.byteLength(encodeClaudeJson(value))`: what a value adds to the request.
pub(crate) fn encoded_bytes(value: &Value) -> i64 {
    serde_json::to_string(value).map_or(0, |text| text.len() as i64)
}

/// What a base64 copy of `length` bytes keeps in the history, with its framing.
pub(crate) fn retained_bytes(length: usize) -> i64 {
    4 * (length as u64).div_ceil(3) as i64 + 128
}

/// `SUPPORTED_CLAUDE_IMAGE_MIME_TYPES`.
pub(crate) fn is_supported_image(mime_type: &str) -> bool {
    matches!(
        mime_type,
        "image/gif" | "image/jpeg" | "image/png" | "image/webp"
    )
}

/// `imageMimeTypeFromBytes`.
pub(crate) fn image_mime_type_from_bytes(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]) {
        Some("image/png")
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("image/jpeg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        Some("image/webp")
    } else {
        None
    }
}

/// A base64 block of `bytes`.
pub(crate) fn base64_data(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn find(bytes: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    bytes
        .get(from..)?
        .windows(needle.len())
        .position(|window| window == needle)
        .map(|at| at + from)
}

fn is_delimiter(byte: u8) -> bool {
    byte <= 32 || b"()<>[]{}/%".contains(&byte)
}

/// `estimateClaudePdfPages`: a PDF's pages, read without decoding a stream. Only an explicit,
/// uncompressed page tree whose `/Count` agrees with the page objects it shows is counted;
/// anything else is `None` and the file goes as a path.
pub(crate) fn estimate_pdf_pages(bytes: &[u8]) -> Option<i64> {
    if bytes.len() > 20 * 1024 * 1024 || !bytes.starts_with(b"%PDF-") {
        return None;
    }
    let tail = &bytes[bytes.len().saturating_sub(1024)..];
    find(tail, b"%%EOF", 0)?;
    let mut pages = 0i64;
    let mut count = 0i64;
    let mut catalog = false;
    let mut page_tree = false;
    let mut previous: &[u8] = b"";
    let mut i = 0;
    while i < bytes.len() {
        let byte = bytes[i];
        if byte == b'%' {
            while i < bytes.len() && bytes[i] != b'\n' && bytes[i] != b'\r' {
                i += 1;
            }
            continue;
        }
        if byte <= 32 {
            i += 1;
            continue;
        }
        if previous == b"/Type" && byte != b'/' {
            return None;
        }
        if previous == b"/Kids" {
            if byte != b'[' {
                return None;
            }
            previous = b"";
        }
        if byte == b'(' {
            let mut depth = 1;
            i += 1;
            while i < bytes.len() && depth > 0 {
                match bytes[i] {
                    b'\\' => i += 1,
                    b'(' => depth += 1,
                    b')' => depth -= 1,
                    _ => {}
                }
                i += 1;
            }
            if depth != 0 {
                return None;
            }
            previous = b"";
            continue;
        }
        if byte == b'<' && bytes.get(i + 1) != Some(&b'<') {
            i = find(bytes, b">", i + 1)? + 1;
            previous = b"";
            continue;
        }
        if byte == b'<' {
            i += 2;
            previous = b"";
            continue;
        }
        if is_delimiter(byte) && byte != b'/' {
            i += 1;
            continue;
        }
        let start = i;
        i += 1;
        while i < bytes.len() && !is_delimiter(bytes[i]) {
            i += 1;
        }
        if i - start > 64 {
            return None;
        }
        let token = &bytes[start..i];
        if token.contains(&b'#')
            || [&b"/ObjStm"[..], b"/XRef", b"/Encrypt", b"/Prev"].contains(&token)
        {
            return None;
        }
        if token == b"stream" {
            i = find(bytes, b"endstream", i)? + 9;
            previous = b"";
            continue;
        }
        if previous == b"/Type" {
            match token {
                b"/Page" => pages += 1,
                b"/Catalog" => catalog = true,
                b"/Pages" => page_tree = true,
                _ => {}
            }
        }
        if previous == b"/Count" {
            let digits = std::str::from_utf8(token).ok()?;
            if digits.is_empty()
                || digits.len() > 9
                || digits.starts_with('0')
                || !digits.bytes().all(|digit| digit.is_ascii_digit())
            {
                return None;
            }
            let mut next = i;
            while next < bytes.len() {
                if bytes[next] <= 32 {
                    next += 1;
                } else if bytes[next] == b'%' {
                    while next < bytes.len() && bytes[next] != b'\n' && bytes[next] != b'\r' {
                        next += 1;
                    }
                } else {
                    break;
                }
            }
            // A second number is an indirect reference, not the page count itself.
            if next < bytes.len() && !is_delimiter(bytes[next]) {
                return None;
            }
            count = count.max(digits.parse().ok()?);
        }
        previous = token;
    }
    (catalog && page_tree && pages > 0 && count == pages).then_some(pages)
}

/// The notes apps left for the agent (`ClaudeAppContext`) as Claude was sent them: each key with
/// a sha256 digest of its text, in the notes' order (`claudeAppContextDigests`). A note can be
/// 16 KiB; its digest keeps the record a thread keeps small.
pub(crate) type Digests = Map<String, Value>;

/// `claudeAppContextDigests`.
pub(crate) fn app_context_digests(app_context: &[Value]) -> Digests {
    app_context
        .iter()
        .map(|entry| {
            let digest = Sha256::digest(entry["text"].as_str().unwrap_or_default().as_bytes());
            (
                entry["key"].as_str().unwrap_or_default().to_owned(),
                json!(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(digest)),
            )
        })
        .collect()
}

/// `unseenClaudeAppContext`: the notes Claude has not seen as they are now.
pub(crate) fn unseen_app_context(app_context: &[Value], seen: Option<&Digests>) -> Vec<Value> {
    let digests = app_context_digests(app_context);
    app_context
        .iter()
        .filter(|entry| {
            let key = entry["key"].as_str().unwrap_or_default();
            seen.and_then(|seen| seen.get(key)) != digests.get(key)
        })
        .cloned()
        .collect()
}

/// `withClaudeAppContext`: the notes as text blocks before the prompt, quoted as an app's input.
/// A slash command runs only when it opens a plain-text prompt, so its notes wait for the next
/// turn. `None` when it adds nothing; otherwise the message and the bytes the notes add.
pub(crate) fn with_app_context(message: &Value, app_context: &[Value]) -> Option<(Value, i64)> {
    let content = &message["message"]["content"];
    if app_context.is_empty() || content.as_str().is_some_and(|text| text.starts_with('/')) {
        return None;
    }
    let blocks: Vec<Value> = app_context
        .iter()
        .map(|entry| {
            let key = entry["key"].as_str().unwrap_or_default();
            let updated_at = entry["updatedAt"]
                .as_str()
                .map(|at| format!(" updated_at=\"{at}\""))
                .unwrap_or_default();
            let text = entry["text"].as_str().unwrap_or_default();
            json!({ "type": "text", "text": format!("<external_{key}{updated_at}>{text}</external_{key}>") })
        })
        .collect();
    let bytes = encoded_bytes(&Value::Array(blocks.clone()));
    let mut content_blocks = blocks;
    match content {
        Value::String(text) => content_blocks.push(json!({ "type": "text", "text": text })),
        Value::Array(existing) => content_blocks.extend(existing.iter().cloned()),
        _ => {}
    }
    let mut message = message.clone();
    message["message"]["content"] = Value::Array(content_blocks);
    Some((message, bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_compaction_frees_what_the_history_held_when_it_started() {
        let mut budget = Budget::default();
        budget.commit(Used {
            pages: 10,
            bytes: 1_000,
        });
        budget.compaction_started();
        // Offered while it runs, so outside what it removes.
        budget.commit(Used {
            pages: 2,
            bytes: 200,
        });
        budget.compaction_ended(false);
        assert_eq!(
            budget.committed,
            Used {
                pages: 2,
                bytes: 200
            }
        );

        // A compaction that kept part of the history frees nothing it cannot account for.
        budget.compaction_started();
        budget.compaction_ended(true);
        assert_eq!(
            budget.committed,
            Used {
                pages: 2,
                bytes: 200
            }
        );
        budget.compaction_started();
        budget.compaction_abandoned();
        assert_eq!(budget.compacting, None);
    }

    fn pdf(pages: usize, count: &str) -> Vec<u8> {
        let mut body = String::from("%PDF-1.4\n1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n");
        body.push_str(&format!(
            "2 0 obj << /Type /Pages /Kids [3 0 R] /Count {count} >> endobj\n"
        ));
        for page in 0..pages {
            body.push_str(&format!(
                "{} 0 obj << /Type /Page /Parent 2 0 R >> endobj\n",
                page + 3
            ));
        }
        body.push_str("trailer << /Root 1 0 R >>\n%%EOF\n");
        body.into_bytes()
    }

    #[test]
    fn a_pdf_counts_only_when_its_page_tree_agrees_with_its_pages() {
        assert_eq!(estimate_pdf_pages(&pdf(2, "2")), Some(2));
        assert_eq!(estimate_pdf_pages(&pdf(2, "3")), None);
        // An indirect count cannot be read without following it.
        assert_eq!(estimate_pdf_pages(&pdf(1, "4 0 R")), None);
        assert_eq!(estimate_pdf_pages(b"not a pdf"), None);
        let mut compressed = pdf(1, "1");
        compressed.splice(9..9, b"/ObjStm ".iter().copied());
        assert_eq!(estimate_pdf_pages(&compressed), None);
    }

    #[test]
    fn the_budget_counts_what_a_delivered_prompt_keeps() {
        let mut budget = Budget::recorded(&json!({
            "nativeMetadata": { "claudeAttachmentBudget": { "bytesUsed": 100, "pagesUsed": 4 } },
        }));
        let used = Used {
            pages: 6,
            bytes: 50,
        };
        budget.reserve(used);
        assert_eq!(budget.remaining_pages(), MAX_PAGES - 10);
        budget.commit(used);
        assert_eq!(
            budget.recorded_value(),
            json!({ "bytesUsed": 150, "pagesUsed": 10 })
        );
        // A steer Claude dropped unread gives its files back.
        budget.refund(used);
        assert_eq!(
            budget.recorded_value(),
            json!({ "bytesUsed": 100, "pagesUsed": 4 })
        );
    }

    #[test]
    fn notes_go_before_the_prompt_unless_it_runs_a_command() {
        let notes = [json!({ "key": "board", "text": "3 open cards", "updatedAt": "2026-12-09" })];
        let message = json!({ "type": "user", "message": { "role": "user", "content": "hi" } });
        let (with_notes, bytes) = with_app_context(&message, &notes).unwrap();
        assert_eq!(
            with_notes["message"]["content"],
            json!([
                { "type": "text", "text": "<external_board updated_at=\"2026-12-09\">3 open cards</external_board>" },
                { "type": "text", "text": "hi" },
            ])
        );
        assert!(bytes > 0);
        let command =
            json!({ "type": "user", "message": { "role": "user", "content": "/compact" } });
        assert_eq!(with_app_context(&command, &notes), None);
        // A note Claude saw as it is now is not sent again.
        let seen = app_context_digests(&notes);
        assert!(unseen_app_context(&notes, Some(&seen)).is_empty());
        let changed = [json!({ "key": "board", "text": "4 open cards" })];
        assert_eq!(unseen_app_context(&changed, Some(&seen)).len(), 1);
    }
}
