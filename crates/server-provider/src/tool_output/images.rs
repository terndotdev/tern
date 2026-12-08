//! The raster images a tool's result carries, in MCP's `{type: "image", data, mimeType}` and
//! Claude's `{type: "image", source: {type: "base64", media_type, data}}` forms.

use serde::Serialize;
use serde_json::{Map, Value, json};

/// `PROVIDER_SEND_TURN_MAX_IMAGE_BYTES` in `packages/contracts/src/chatAttachment.ts`.
pub const PROVIDER_SEND_TURN_MAX_IMAGE_BYTES: usize = 10 * 1024 * 1024;
/// `MAX_TOOL_OUTPUT_IMAGES`.
pub const MAX_TOOL_OUTPUT_IMAGES: usize = 8;
/// `MAX_TOOL_OUTPUT_IMAGE_BASE64_LENGTH`.
pub const MAX_TOOL_OUTPUT_IMAGE_BASE64_LENGTH: usize =
    PROVIDER_SEND_TURN_MAX_IMAGE_BYTES.div_ceil(3) * 4;

const SUPPORTED_IMAGE_MIME_TYPES: &[&str] = &["image/gif", "image/jpeg", "image/png", "image/webp"];

/// `isProviderSendTurnSupportedImageMimeType`.
pub fn is_provider_send_turn_supported_image_mime_type(mime_type: &str) -> bool {
    SUPPORTED_IMAGE_MIME_TYPES.contains(&mime_type.to_lowercase().as_str())
}

/// `ToolOutputImage`: an image's lowercased type and, when the block holds it, its base64 data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolOutputImage {
    pub mime_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<String>,
}

/// `readToolOutputImage`: raster types only, so an agent's SVG or HTML cannot be served inline.
pub fn read_tool_output_image(block: &Value) -> Option<ToolOutputImage> {
    let block = block.as_object()?;
    if block.get("type").and_then(Value::as_str) != Some("image") {
        return None;
    }
    let source = block.get("source").and_then(Value::as_object);
    if let Some(source) = source
        && source.get("type").and_then(Value::as_str) != Some("base64")
    {
        return None;
    }
    let (mime_type, data) = match source {
        Some(source) => (source.get("media_type"), source.get("data")),
        None => (block.get("mimeType"), block.get("data")),
    };
    let mime_type = mime_type?.as_str()?;
    if !is_provider_send_turn_supported_image_mime_type(mime_type) {
        return None;
    }
    Some(ToolOutputImage {
        mime_type: mime_type.to_lowercase(),
        data: data.and_then(Value::as_str).map(str::to_owned),
    })
}

/// `outputBlocks`.
fn output_blocks(value: &Value) -> &[Value] {
    match value {
        Value::Array(blocks) => blocks,
        Value::Object(object) => match object.get("content") {
            Some(Value::Array(blocks)) => blocks,
            _ => std::slice::from_ref(value),
        },
        _ => std::slice::from_ref(value),
    }
}

/// `toolOutputImageBlocks`: the first eight image blocks, as the result holds them.
pub fn tool_output_image_blocks(value: &Value) -> Vec<Value> {
    output_blocks(value)
        .iter()
        .filter(|block| read_tool_output_image(block).is_some())
        .take(MAX_TOOL_OUTPUT_IMAGES)
        .cloned()
        .collect()
}

/// `toolOutputImages`. Their order is the shared tool-output-image asset index.
pub fn tool_output_images(value: &Value) -> Vec<ToolOutputImage> {
    output_blocks(value)
        .iter()
        .filter_map(read_tool_output_image)
        .take(MAX_TOOL_OUTPUT_IMAGES)
        .collect()
}

/// `mcpToolResultOutput`: an MCP result's structured content, or its content blocks, or both
/// when the structured content would hide the images the blocks carry. `None` is `undefined`.
pub fn mcp_tool_result_output(
    content: Option<&Value>,
    structured_content: Option<&Value>,
) -> Option<Value> {
    let structured_content = structured_content.filter(|value| match value {
        Value::Array(values) => !values.is_empty(),
        Value::Object(object) => !object.is_empty(),
        _ => true,
    });
    if let Some(structured) = structured_content.filter(|value| !value.is_null())
        && content.is_some_and(|content| !tool_output_images(content).is_empty())
    {
        let mut output = Map::new();
        output.insert(
            "content".to_owned(),
            content.cloned().expect("checked above"),
        );
        output.insert("structuredContent".to_owned(), structured.clone());
        return Some(Value::Object(output));
    }
    match structured_content {
        Some(structured) if !structured.is_null() => Some(structured.clone()),
        _ => content.cloned(),
    }
}

/// `omitToolOutputImageData`: image blocks without their data, everything else as it was.
pub fn omit_tool_output_image_data(value: &Value) -> Value {
    let omit = |block: &Value| match read_tool_output_image(block) {
        Some(ToolOutputImage {
            mime_type,
            data: Some(_),
        }) => json!({ "type": "image", "mimeType": mime_type }),
        _ => block.clone(),
    };
    match value {
        Value::Array(blocks) => Value::Array(blocks.iter().map(omit).collect()),
        Value::Object(object) if object.get("content").is_some_and(Value::is_array) => {
            let mut object = object.clone();
            let content = object["content"].as_array().expect("checked above");
            let content = Value::Array(content.iter().map(omit).collect());
            // `{ ...value, content }` keeps `content` where it was.
            object.insert("content".to_owned(), content);
            Value::Object(object)
        }
        other => omit(other),
    }
}
