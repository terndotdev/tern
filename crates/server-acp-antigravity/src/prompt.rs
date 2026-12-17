//! `buildAntigravityPrompt`, from upstream's `AntigravityAcpSupport.ts`: the prompt blocks for a
//! message's text and attachments. Images, audio, PDFs and text files go to the agent natively
//! where it takes them and they fit; the rest stay as the paths the text already carries.

use std::io::Read;

use base64::Engine;
use serde_json::{Value, json};
use tern_server_acp_core::model::image_mime_type_from_bytes;
use tern_server_acp_core::model::js::js_trim;
use tern_server_acp_core::rpc::AcpError;
use tern_server_provider::tool_output::PROVIDER_SEND_TURN_MAX_IMAGE_BYTES;

use super::client_files::decode_utf8;

/// `PROVIDER_SEND_TURN_MAX_FILE_BYTES`: the native attachments one message may carry.
const MAX_TOTAL_ATTACHMENT_BYTES: u64 = 50 * 1024 * 1024;
const MAX_AUDIO_ATTACHMENT_BYTES: u64 = 20 * 1024 * 1024;
const MAX_TEXT_ATTACHMENT_BYTES: u64 = 1024 * 1024;

const IMAGE_MIME_TYPES: [&str; 4] = ["image/bmp", "image/jpeg", "image/png", "image/webp"];
const AUDIO_MIME_TYPES: [&str; 11] = [
    "audio/aac",
    "audio/flac",
    "audio/mp3",
    "audio/mpeg",
    "audio/mp4",
    "audio/m4a",
    "audio/x-m4a",
    "audio/ogg",
    "audio/wav",
    "audio/x-wav",
    "audio/webm",
];
const TEXT_MIME_TYPES: [&str; 8] = [
    "application/json",
    "application/ld+json",
    "application/javascript",
    "application/typescript",
    "application/xml",
    "application/yaml",
    "application/x-yaml",
    "application/x-sh",
];
const TEXT_FILE_EXTENSIONS: [&str; 47] = [
    ".txt", ".md", ".mdx", ".json", ".jsonl", ".yaml", ".yml", ".toml", ".xml", ".csv", ".tsv",
    ".js", ".jsx", ".mjs", ".cjs", ".ts", ".tsx", ".html", ".css", ".scss", ".less", ".py", ".rs",
    ".go", ".java", ".kt", ".swift", ".c", ".h", ".cc", ".cpp", ".hpp", ".cs", ".rb", ".php",
    ".sh", ".bash", ".zsh", ".sql", ".graphql", ".svelte", ".vue", ".log", ".diff", ".patch",
    ".ini", ".conf",
];

/// What a prompt reads of the attachments folder; tests stand in for the disk.
pub trait AttachmentFiles {
    /// The file's size, `None` when it is not a regular file; `Err` when it cannot be read.
    fn file_size(&self, path: &str) -> std::io::Result<Option<u64>>;
    /// Up to `max` bytes of the file.
    fn read(&self, path: &str, max: u64) -> std::io::Result<Vec<u8>>;
}

/// The attachments on disk.
pub struct DiskAttachments;

impl AttachmentFiles for DiskAttachments {
    fn file_size(&self, path: &str) -> std::io::Result<Option<u64>> {
        let metadata = std::fs::metadata(path)?;
        Ok(metadata.is_file().then_some(metadata.len()))
    }

    fn read(&self, path: &str, max: u64) -> std::io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        std::fs::File::open(path)?
            .take(max)
            .read_to_end(&mut bytes)?;
        Ok(bytes)
    }
}

/// `path.extname(name)`: the last part's extension, empty for a dotfile.
fn extname(name: &str) -> &str {
    let base = name.trim_end_matches('/').rsplit('/').next().unwrap_or("");
    match base.rfind('.') {
        Some(dot) if base[..dot].chars().any(|c| c != '.') => &base[dot..],
        _ => "",
    }
}

/// `TextDecoder` with `fatal: true` for the encoding the byte order mark names.
fn decode_text(bytes: &[u8]) -> Option<String> {
    let units = |big_endian: bool| -> Option<String> {
        if !bytes.len().is_multiple_of(2) {
            return None;
        }
        let units = bytes[2..].as_chunks::<2>().0.iter().map(|&pair| {
            if big_endian {
                u16::from_be_bytes(pair)
            } else {
                u16::from_le_bytes(pair)
            }
        });
        char::decode_utf16(units)
            .collect::<Result<String, _>>()
            .ok()
    };
    match bytes {
        [0xFF, 0xFE, ..] => units(false),
        [0xFE, 0xFF, ..] => units(true),
        _ => decode_utf8(bytes),
    }
}

fn file_uri(path: &str, name: &str) -> Result<String, AcpError> {
    url::Url::from_file_path(path)
        .map(String::from)
        .map_err(|()| AcpError::invalid_params(format!("Invalid attachment '{name}'.")))
}

/// `buildAntigravityPrompt`. `text` is the message's text, `attachments` its `ChatAttachment`s,
/// `resolve_attachment_path` where one is saved, and `prompt_capabilities` the agent's.
pub fn build_antigravity_prompt(
    files: &dyn AttachmentFiles,
    text: Option<&str>,
    attachments: &[Value],
    resolve_attachment_path: &dyn Fn(&Value) -> Option<String>,
    prompt_capabilities: &Value,
) -> Result<Vec<Value>, AcpError> {
    let mut blocks = Vec::new();
    let text = text.map(js_trim).unwrap_or("");
    if !text.is_empty() {
        blocks.push(json!({ "type": "text", "text": text }));
    }
    let takes = |capability: &str| prompt_capabilities[capability] == true;
    let mut total: u64 = 0;
    for attachment in attachments {
        let name = attachment["name"].as_str().unwrap_or("");
        let kind = attachment["type"].as_str().unwrap_or("");
        let is_file = kind == "file";
        let pasted_text = is_file && attachment["source"]["_tag"] == "pasted-text";
        // The text already carries the path; folded pastes stay lazy so agents can search without
        // embedding the whole file.
        let declared = attachment["mimeType"].as_str().unwrap_or("");
        let mime_type = js_trim(declared.split(';').next().unwrap_or("")).to_lowercase();
        let image = kind == "image" && IMAGE_MIME_TYPES.contains(&mime_type.as_str());
        let audio = is_file && AUDIO_MIME_TYPES.contains(&mime_type.as_str());
        let pdf = is_file && mime_type == "application/pdf";
        let text_file = is_file
            && (mime_type.starts_with("text/")
                || TEXT_MIME_TYPES.contains(&mime_type.as_str())
                || TEXT_FILE_EXTENSIONS.contains(&extname(name).to_lowercase().as_str()));
        let path_only = (kind == "image" && (!image || !takes("image")))
            || (is_file
                && (pasted_text
                    || if audio {
                        !takes("audio")
                    } else {
                        !(pdf || text_file) || !takes("embeddedContext")
                    }));
        let invalid = || AcpError::invalid_params(format!("Invalid attachment '{name}'."));
        let unreadable =
            || AcpError::invalid_params(format!("Could not read attachment '{name}'."));
        let path = resolve_attachment_path(attachment)
            .filter(|path| !path.is_empty())
            .ok_or_else(invalid)?;
        let size = files
            .file_size(&path)
            .ok()
            .flatten()
            .ok_or_else(unreadable)?;
        if path_only {
            continue;
        }
        let limit = if image {
            PROVIDER_SEND_TURN_MAX_IMAGE_BYTES as u64
        } else if audio {
            MAX_AUDIO_ATTACHMENT_BYTES
        } else if pdf {
            MAX_TOTAL_ATTACHMENT_BYTES
        } else {
            MAX_TEXT_ATTACHMENT_BYTES
        };
        if is_file && (size > limit || total + size > MAX_TOTAL_ATTACHMENT_BYTES) {
            continue;
        }
        total += size;
        if size > limit || total > MAX_TOTAL_ATTACHMENT_BYTES {
            return Err(AcpError::invalid_params(format!(
                "Image '{name}' is too large. Antigravity accepts images up to 10 MiB and 50 MiB \
                 of native attachments per message."
            )));
        }
        let uri = file_uri(&path, name)?;
        if pdf {
            blocks.push(json!({
                "type": "resource_link",
                "uri": uri,
                "name": name,
                "mimeType": mime_type,
                "size": size,
            }));
            continue;
        }
        let bytes = files.read(&path, limit + 1).map_err(|_| unreadable())?;
        let read = bytes.len() as u64;
        // Upstream's `totalBytes += bytes.length - size`, without going below zero in between.
        total = total + read - size;
        if read > limit || total > MAX_TOTAL_ATTACHMENT_BYTES {
            return Err(AcpError::invalid_params(format!(
                "Attachment '{name}' changed while being read and is too large."
            )));
        }
        let base64 = || base64::engine::general_purpose::STANDARD.encode(&bytes);
        if image {
            let sniffed = image_mime_type_from_bytes(&bytes).map(str::to_owned);
            blocks.push(json!({
                "type": "image",
                "data": base64(),
                "mimeType": sniffed.unwrap_or(mime_type),
            }));
        } else if audio {
            blocks.push(json!({ "type": "audio", "data": base64(), "mimeType": mime_type }));
        } else {
            // Other encodings and binary data stay path-only so the agent reads them with its own
            // tools.
            match decode_text(&bytes).filter(|text| !text.contains('\0')) {
                None => total -= read,
                Some(text) => blocks.push(json!({
                    "type": "resource",
                    "resource": { "uri": uri, "mimeType": mime_type, "text": text },
                })),
            }
        }
    }
    if blocks.is_empty() {
        return Err(AcpError::invalid_params(
            "A turn requires text or supported attachments.",
        ));
    }
    Ok(blocks)
}
