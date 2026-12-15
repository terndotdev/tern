//! The text an ACP content block shows (`acpContentBlockDisplayText` in upstream's
//! `runtimeModel.ts`), with binary payloads and `data:` URIs left out.

use serde_json::Value;

use super::js::{bounded_trimmed, js_prefix, str_field};

const MAX_ACP_CONTENT_TEXT_LENGTH: usize = 65_536;

fn bounded_content_text(value: &str) -> String {
    js_prefix(value, MAX_ACP_CONTENT_TEXT_LENGTH)
}

/// The URI at `key`, bounded, or `""` for none or a `data:` URI.
fn bounded_content_uri(content: &Value, key: &str) -> String {
    let uri = bounded_trimmed(str_field(Some(content), key), 4_096);
    if uri.to_lowercase().starts_with("data:") {
        String::new()
    } else {
        uri
    }
}

fn metadata(content: &Value, key: &str, max: usize) -> String {
    bounded_trimmed(str_field(Some(content), key), max)
}

fn or_default(value: String, default: &str) -> String {
    if value.is_empty() {
        default.to_owned()
    } else {
        value
    }
}

/// The text a content block shows: its text, or a placeholder naming a link, a binary resource,
/// an image, audio or content of a type this client does not know (`_tern_unknown`). `None` for a
/// block of no type upstream names.
pub fn acp_content_block_display_text(content: &Value) -> Option<String> {
    match content.get("type").and_then(Value::as_str)? {
        "text" => Some(bounded_content_text(
            str_field(Some(content), "text").unwrap_or(""),
        )),
        "resource_link" => {
            let mut label = metadata(content, "title", 512);
            if label.is_empty() {
                label = or_default(metadata(content, "name", 512), "resource");
            }
            let description = metadata(content, "description", 2_048);
            let uri = bounded_content_uri(content, "uri");
            let head = if description.is_empty() {
                label
            } else {
                format!("{label}: {description}")
            };
            Some(if uri.is_empty() {
                head
            } else {
                format!("{head}\n{uri}")
            })
        }
        "resource" => {
            let resource = content.get("resource").unwrap_or(&Value::Null);
            if let Some(text) = resource.get("text") {
                return Some(bounded_content_text(text.as_str().unwrap_or("")));
            }
            let mime_type = metadata(resource, "mimeType", 256);
            let uri = bounded_content_uri(resource, "uri");
            let mime_type = if mime_type.is_empty() {
                String::new()
            } else {
                format!(" ({mime_type})")
            };
            let uri = if uri.is_empty() {
                String::new()
            } else {
                format!(": {uri}")
            };
            Some(format!("[ACP binary resource{mime_type}{uri}]"))
        }
        "image" => {
            let mime_type = or_default(metadata(content, "mimeType", 256), "unknown type");
            let uri = bounded_content_uri(content, "uri");
            let uri = if uri.is_empty() {
                String::new()
            } else {
                format!(": {uri}")
            };
            Some(format!("[ACP image ({mime_type}){uri}]"))
        }
        "audio" => {
            let mime_type = or_default(metadata(content, "mimeType", 256), "unknown type");
            Some(format!("[ACP audio ({mime_type})]"))
        }
        "_tern_unknown" => {
            let original = or_default(metadata(content, "originalType", 128), "unknown");
            Some(format!("[Unsupported ACP content: {original}]"))
        }
        _ => None,
    }
}

/// Display text of a complete message, with a newline between its displayable blocks.
pub(crate) fn joined_display_text(content: &[Value]) -> String {
    content
        .iter()
        .filter_map(acp_content_block_display_text)
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn projects_binary_content_without_retaining_encoded_payloads() {
        let payload = "sensitive-base64-payload";
        let binary = acp_content_block_display_text(&json!({
            "type": "resource",
            "resource": {
                "blob": payload,
                "mimeType": "application/octet-stream",
                "uri": "file:///workspace/archive.bin",
            },
        }));
        let image = acp_content_block_display_text(&json!({
            "type": "image",
            "data": payload,
            "mimeType": "image/png",
            "uri": "file:///workspace/image.png",
        }));
        let audio = acp_content_block_display_text(&json!({
            "type": "audio",
            "data": payload,
            "mimeType": "audio/wav",
        }));
        assert_eq!(
            binary.as_deref(),
            Some("[ACP binary resource (application/octet-stream): file:///workspace/archive.bin]")
        );
        assert_eq!(
            image.as_deref(),
            Some("[ACP image (image/png): file:///workspace/image.png]")
        );
        assert_eq!(audio.as_deref(), Some("[ACP audio (audio/wav)]"));
        let image_with_data_uri = acp_content_block_display_text(&json!({
            "type": "image",
            "data": payload,
            "mimeType": "image/png",
            "uri": format!("data:image/png;base64,{payload}"),
        }));
        assert_eq!(
            image_with_data_uri.as_deref(),
            Some("[ACP image (image/png)]")
        );
    }

    #[test]
    fn labels_links_and_unknown_content() {
        let link = acp_content_block_display_text(&json!({
            "type": "resource_link",
            "name": "report.txt",
            "title": "Report",
            "description": "Generated artifact",
            "uri": "file:///workspace/report.txt",
        }));
        assert_eq!(
            link.as_deref(),
            Some("Report: Generated artifact\nfile:///workspace/report.txt")
        );
        let unknown = acp_content_block_display_text(&json!({
            "type": "_tern_unknown",
            "originalType": "chart",
            "raw": { "type": "chart", "points": [] },
        }));
        assert_eq!(unknown.as_deref(), Some("[Unsupported ACP content: chart]"));
    }
}
