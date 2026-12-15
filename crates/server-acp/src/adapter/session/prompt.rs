//! The prompt a turn sends (`resolvePromptParts`): the message with its attachments' paths and
//! images, tern's instructions when they changed, and the app context the agent does not have.

use std::collections::HashMap;

use base64::Engine;
use serde_json::{Value, json};
use tern_server_provider::attachment_prompt::{
    is_provider_native_image_attachment, provider_message_text_with_attachment_paths,
};
use tern_server_provider::instructions::orchestration::{
    TernAcpInstructionState, tern_acp_prompt_with_instructions,
};
use tern_server_provider::instructions::runtime::{
    RuntimeInstructionsInput, build_runtime_instructions,
};

use super::Session;
use super::state::InstructionState;
use crate::adapter::errors::{self, Failure};
use crate::adapter::flavor::AttachmentPromptInput;

/// The documents whose extracted text sits beside them (`DocumentText`'s extensions).
const EXTRACTED_TEXT_EXTENSIONS: [&str; 9] = [
    "docx", "xlsx", "pptx", "odt", "ods", "odp", "rtf", "epub", "ipynb",
];

/// What `resolvePromptParts` gives the prompt.
pub(crate) struct PromptParts {
    pub prompt: Vec<Value>,
    pub instruction_state: Option<InstructionState>,
    pub runtime_instructions: Option<String>,
    pub app_context: Vec<(String, String)>,
    pub compaction_marker: Option<u64>,
}

impl PromptParts {
    /// A continuation run's: it sends no prompt.
    pub(crate) fn none() -> Self {
        Self {
            prompt: Vec::new(),
            instruction_state: None,
            runtime_instructions: None,
            app_context: Vec::new(),
            compaction_marker: None,
        }
    }
}

/// `unsentAcpAppContext`: the entries the agent has not seen as they are now. A native slash
/// command carries none.
pub(crate) fn unsent_app_context(
    app_context: &Value,
    seen: Option<&HashMap<String, String>>,
    is_slash_command: bool,
) -> Vec<Value> {
    if is_slash_command {
        return Vec::new();
    }
    app_context
        .as_array()
        .into_iter()
        .flatten()
        .filter(|entry| {
            let key = entry["key"].as_str().unwrap_or_default();
            seen.and_then(|seen| seen.get(key)).map(String::as_str) != entry["text"].as_str()
        })
        .cloned()
        .collect()
}

/// An entry as the prompt keeps it: its key and text.
pub(crate) fn app_context_pair(entry: &Value) -> (String, String) {
    (
        entry["key"].as_str().unwrap_or_default().to_owned(),
        entry["text"].as_str().unwrap_or_default().to_owned(),
    )
}

/// `formatAcpAppContextEntry`.
pub(crate) fn format_app_context_entry(entry: &Value) -> String {
    let key = entry["key"].as_str().unwrap_or_default();
    let updated_at = entry["updatedAt"]
        .as_str()
        .map(|at| format!(" updated_at=\"{at}\""))
        .unwrap_or_default();
    let text = entry["text"].as_str().unwrap_or_default();
    format!("<external_{key}{updated_at}>{text}</external_{key}>")
}

fn borrowed(state: &InstructionState) -> TernAcpInstructionState<'_> {
    TernAcpInstructionState {
        interaction_mode: &state.interaction_mode,
        has_tern_mcp: state.has_tern_mcp,
        has_device_tools: state.has_device_tools,
        tool_exposure: state.tool_exposure.map(|mode| mode.as_str()),
    }
}

impl Session {
    /// `resolvePromptParts`.
    pub(crate) async fn resolve_prompt_parts(
        &self,
        input: &Value,
        session_id: &str,
    ) -> Result<PromptParts, Failure> {
        let mcp = self
            .host
            .mcp
            .read(input["threadId"].as_str().unwrap_or_default());
        let interaction_mode = input["runtimePolicy"]["interactionMode"]
            .as_str()
            .unwrap_or("default")
            .to_owned();
        let instruction_state = InstructionState {
            interaction_mode,
            has_tern_mcp: mcp.is_some(),
            has_device_tools: mcp
                .as_ref()
                .is_some_and(|mcp| mcp.capabilities.iter().any(|c| c == "device")),
            tool_exposure: self.flavor.defer_mcp_tools(),
        };
        let message = &input["message"];
        let user_text = message["text"].as_str().unwrap_or_default();
        let attachments: Vec<Value> = message["attachments"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let message_text = self
            .message_text_with_attachment_paths(user_text, &attachments)
            .await;
        let is_slash_command = user_text.trim_start().starts_with('/');
        let attachment_blocks = self
            .prompt_attachment_blocks(&message_text, attachments)
            .await?;
        let model = input["modelSelection"]["model"].as_str();
        let state = self.lock();
        // `sessionCarriesPullRequestLinking`, against the session the instructions went with.
        let carries_linking = state.active_setup.as_ref().is_some_and(|setup| {
            self.flavor
                .session_carries_pull_request_linking(&setup.initialize_result)
        });
        let previous = state.prompt_instruction_states.get(session_id);
        let compaction_marker = state.compaction_markers.get(session_id).copied();
        let delivered = state.delivered_app_context.get(session_id);
        let app_context = unsent_app_context(&input["appContext"], delivered, is_slash_command);
        let previous = previous
            .filter(|_| compaction_marker.is_none())
            .map(borrowed);
        let text = tern_acp_prompt_with_instructions(
            &message_text,
            &borrowed(&instruction_state),
            previous.as_ref(),
        );
        let runtime_instructions = build_runtime_instructions(&RuntimeInstructionsInput {
            harness: self.flavor.harness_name().unwrap_or(self.driver),
            agent_feedback: Some(if instruction_state.has_tern_mcp {
                input["agentFeedback"].as_str().unwrap_or("off")
            } else {
                "off"
            }),
            model,
            pull_request_linking: Some(!carries_linking),
            runtime_policy: Some(&input["runtimePolicy"]),
            ..RuntimeInstructionsInput::default()
        });
        let send_runtime_instructions = !is_slash_command
            && (compaction_marker.is_some()
                || state.prompt_runtime_instructions.get(session_id)
                    != Some(&runtime_instructions));
        drop(state);
        let mut prompt = Vec::new();
        // A flavor's own attachment prompt leaves the blank lines around the text out.
        let prompt_text = if self.flavor.builds_attachment_prompt() {
            text.trim()
        } else {
            text.as_str()
        };
        if !prompt_text.is_empty() {
            prompt.push(json!({ "type": "text", "text": prompt_text }));
        }
        prompt.extend(attachment_blocks);
        if prompt.is_empty() {
            return Err(errors::protocol(
                self.driver,
                "ACP turn requires non-empty text or attachments",
            )
            .into());
        }
        if !app_context.is_empty() {
            let entries = app_context
                .iter()
                .map(|entry| json!({ "type": "text", "text": format_app_context_entry(entry) }));
            prompt.splice(0..0, entries);
        }
        if send_runtime_instructions {
            prompt.push(json!({ "type": "text", "text": runtime_instructions }));
        }
        Ok(PromptParts {
            prompt,
            instruction_state: (text != message_text).then_some(instruction_state),
            runtime_instructions: send_runtime_instructions.then_some(runtime_instructions),
            app_context: app_context.iter().map(app_context_pair).collect(),
            compaction_marker,
        })
    }

    /// `providerMessageTextWithAttachmentPaths`, with the extracted text files found first.
    pub(crate) async fn message_text_with_attachment_paths(
        &self,
        text: &str,
        attachments: &[Value],
    ) -> String {
        let mut extracted = HashMap::new();
        for attachment in attachments {
            let Some(path) = (self.host.resolve_attachment_path)(attachment) else {
                continue;
            };
            let extension = path.rsplit('.').next().unwrap_or_default().to_lowercase();
            if !EXTRACTED_TEXT_EXTENSIONS.contains(&extension.as_str()) {
                continue;
            }
            let text_path = format!("{path}.txt");
            if tokio::fs::try_exists(&text_path).await.unwrap_or(false) {
                extracted.insert(path, text_path);
            }
        }
        let resolve = |attachment: &Value| (self.host.resolve_attachment_path)(attachment);
        let resolve_extracted = |path: &str| extracted.get(path).cloned();
        provider_message_text_with_attachment_paths(
            text,
            attachments,
            &resolve,
            Some(&resolve_extracted),
        )
    }

    /// `promptAttachmentBlocks`: the flavor's own blocks for the attachments, or their images
    /// when the agent takes them. Without images, the saved path in the text is how the agent
    /// reaches one.
    pub(crate) async fn prompt_attachment_blocks(
        &self,
        message_text: &str,
        attachments: Vec<Value>,
    ) -> Result<Vec<Value>, Failure> {
        if !self.flavor.builds_attachment_prompt() {
            return self.image_attachment_blocks(&attachments).await;
        }
        let prompt_capabilities = self
            .lock()
            .active_setup
            .as_ref()
            .map(|setup| setup.initialize_result["agentCapabilities"]["promptCapabilities"].clone())
            .unwrap_or(Value::Null);
        let input = AttachmentPromptInput {
            text: message_text.to_owned(),
            attachments,
            resolve_attachment_path: self.host.resolve_attachment_path.clone(),
            prompt_capabilities,
        };
        self.flavor
            .build_attachment_prompt(input)
            .await
            .map_err(|cause| {
                errors::protocol_with(
                    self.driver,
                    "Failed to build ACP attachment prompt",
                    None,
                    Some(Value::String(cause)),
                )
                .into()
            })
    }

    /// `imageAttachmentBlocks`, when the agent takes images.
    async fn image_attachment_blocks(&self, attachments: &[Value]) -> Result<Vec<Value>, Failure> {
        if !self.negotiated.get().is_some_and(|n| n.image_prompts) {
            return Ok(Vec::new());
        }
        let mut blocks = Vec::new();
        for attachment in attachments
            .iter()
            .filter(|attachment| is_provider_native_image_attachment(attachment))
        {
            let id = attachment["id"].as_str().unwrap_or_default();
            let Some(path) = (self.host.resolve_attachment_path)(attachment) else {
                return Err(
                    errors::protocol(self.driver, format!("Invalid attachment id '{id}'")).into(),
                );
            };
            let bytes = tokio::fs::read(&path).await.map_err(|_| {
                Failure::from(errors::protocol_with(
                    self.driver,
                    format!("Failed to read attachment '{id}'"),
                    Some("attachment_unreadable"),
                    None,
                ))
            })?;
            let mime_type = image_mime_type_from_bytes(&bytes)
                .map(str::to_owned)
                .unwrap_or_else(|| {
                    attachment["mimeType"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned()
                });
            blocks.push(json!({
                "type": "image",
                "data": base64::engine::general_purpose::STANDARD.encode(&bytes),
                "mimeType": mime_type,
            }));
        }
        Ok(blocks)
    }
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
