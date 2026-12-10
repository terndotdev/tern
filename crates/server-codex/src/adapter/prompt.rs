//! Build Codex inputs from the server's stored attachments and message text.

use std::collections::HashMap;

use base64::Engine;
use serde_json::Value;
use tern_server_provider::AdapterError;
use tern_server_provider::adapter_error::{protocol, protocol_with};
use tern_server_provider::attachment_prompt::{
    image_mime_type_from_bytes, is_provider_native_image_attachment,
    provider_message_text_with_attachment_paths,
};

use crate::methods::UserInput;

use super::{NAME, ResolveAttachment};

const EXTRACTED_TEXT_EXTENSIONS: [&str; 9] = [
    "docx", "xlsx", "pptx", "odt", "ods", "odp", "rtf", "epub", "ipynb",
];

pub(super) async fn build(
    message: &Value,
    resolve: &ResolveAttachment,
) -> Result<Vec<UserInput>, AdapterError> {
    let attachments = message["attachments"]
        .as_array()
        .map_or(&[][..], Vec::as_slice);
    let mut extracted = HashMap::new();
    for attachment in attachments {
        let Some(path) = resolve(attachment) else {
            continue;
        };
        let extension = path
            .rsplit('.')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        if EXTRACTED_TEXT_EXTENSIONS.contains(&extension.as_str()) {
            let text_path = format!("{path}.txt");
            if tokio::fs::try_exists(&text_path).await.unwrap_or(false) {
                extracted.insert(path, text_path);
            }
        }
    }
    let text = provider_message_text_with_attachment_paths(
        message["text"].as_str().unwrap_or_default(),
        attachments,
        &**resolve,
        Some(&|path| extracted.get(path).cloned()),
    );
    let mut inputs = Vec::new();
    if !text.is_empty() {
        inputs.push(UserInput::Text { text });
    }
    for attachment in attachments
        .iter()
        .filter(|file| is_provider_native_image_attachment(file))
    {
        let id = attachment["id"].as_str().unwrap_or_default();
        let path = resolve(attachment).ok_or_else(|| {
            protocol(NAME, format!("Invalid attachment id '{id}'")).into_adapter_error()
        })?;
        let bytes = tokio::fs::read(path).await.map_err(|_| {
            protocol_with(
                NAME,
                format!("Failed to read attachment '{id}'"),
                Some("attachment_unreadable"),
                None,
            )
            .into_adapter_error()
        })?;
        let mime = image_mime_type_from_bytes(&bytes)
            .unwrap_or_else(|| attachment["mimeType"].as_str().unwrap_or_default());
        let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
        inputs.push(UserInput::Image {
            url: format!("data:{mime};base64,{encoded}"),
        });
    }
    if inputs.is_empty() {
        return Err(
            protocol(NAME, "Turn requires non-empty text or attachments").into_adapter_error(),
        );
    }
    Ok(inputs)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use serde_json::json;

    use super::*;

    #[tokio::test]
    async fn sends_stored_images_and_preserves_document_sidecar_paths() {
        let scratch = tempfile::tempdir().unwrap();
        let image = scratch.path().join("pixel.png");
        let document = scratch.path().join("notes.docx");
        let sidecar = scratch.path().join("notes.docx.txt");
        tokio::fs::write(&image, b"\x89PNG\r\n\x1a\n")
            .await
            .unwrap();
        tokio::fs::write(&sidecar, "Extracted notes").await.unwrap();
        let resolve: ResolveAttachment = Arc::new(move |file| match file["id"].as_str()? {
            "image" => Some(image.display().to_string()),
            "document" => Some(document.display().to_string()),
            _ => None,
        });
        let message = json!({
            "text": "Review this.",
            "attachments": [
                { "id": "image", "type": "image", "name": "pixel.png", "mimeType": "image/jpeg" },
                { "id": "document", "type": "file", "name": "notes.docx" },
            ],
        });
        let inputs = build(&message, &resolve).await.unwrap();
        let [UserInput::Text { text }, UserInput::Image { url }] = inputs.as_slice() else {
            panic!("expected message text and a native image");
        };
        assert!(text.contains("Review this."));
        assert!(text.contains(sidecar.to_str().unwrap()));
        assert_eq!(url, "data:image/png;base64,iVBORw0KGgo=");
    }
}
