//! The prompt a turn or a steer sends (`makeClaudeUserMessageWithAttachments`,
//! `withClaudeAppContext` and `applyClaudePromptEffortPrefix`): its text with the attachments'
//! paths, the skill it names, its images and PDFs while the session's attachment budget lasts, and
//! the app notes Claude has not seen.

use std::collections::HashMap;

use serde_json::{Value, json};
use tern_server_provider::adapter_error::{self, Tagged};
use tern_server_provider::attachment_prompt::provider_message_text_with_attachment_paths;

use super::Session;
use crate::adapter::attachments::{
    self, Budget, MAX_FILE_BYTES, Used, encoded_bytes, retained_bytes,
};
use crate::adapter::instance::DRIVER;
use crate::adapter::skills::{self, SkillTarget};

/// The documents whose extracted text sits beside them (`DocumentText`'s extensions).
const EXTRACTED_TEXT_EXTENSIONS: [&str; 9] = [
    "docx", "xlsx", "pptx", "odt", "ods", "odp", "rtf", "epub", "ipynb",
];

/// The largest PDF Claude is sent whole; a larger one goes as its path.
const MAX_PDF_BYTES: i64 = 20 * 1024 * 1024;

/// `isClaudeProviderContinuationTurn`: a turn Claude started on its own, which sends no prompt.
pub(crate) fn is_continuation(input: &Value) -> bool {
    input["message"]["createdBy"] == "agent" && input["message"]["creationSource"] == "provider"
}

/// `applyClaudePromptEffortPrefix`: Ultrathink rides in the prompt, except before a slash
/// command, which the prefix would stop Claude from running.
pub(crate) fn with_effort_prefix(text: &str, effort: Option<&str>) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() || effort != Some("ultrathink") || is_slash_command(trimmed) {
        return trimmed.to_owned();
    }
    if trimmed.starts_with("Ultrathink:") {
        return trimmed.to_owned();
    }
    format!("Ultrathink:\n{trimmed}")
}

/// `/name` followed by whitespace or the end, the name holding no second slash.
fn is_slash_command(text: &str) -> bool {
    let Some(rest) = text.strip_prefix('/') else {
        return false;
    };
    let name_end = rest.find(char::is_whitespace).unwrap_or(rest.len());
    let name = &rest[..name_end];
    !name.is_empty() && !name.contains('/')
}

/// The empty prompt that resumes an interrupted turn: Claude replays the turn itself.
pub(crate) fn resume_message(uuid: &str) -> Value {
    json!({
        "type": "user",
        "message": { "role": "user", "content": [] },
        "parent_tool_use_id": null,
        "uuid": uuid,
    })
}

/// What a prompt is made of.
pub(crate) struct Request<'a> {
    pub native_thread_id: &'a str,
    /// The text, with any effort prefix.
    pub text: &'a str,
    pub attachments: &'a [Value],
    pub cwd: Option<&'a str>,
    /// Skill mentions before this byte offset, such as handed-off history, stay text.
    pub mentions_from: usize,
    /// `next` for a steer.
    pub priority: Option<&'a str>,
    pub uuid: &'a str,
    /// The app notes Claude has not seen.
    pub app_context: Vec<Value>,
}

/// A prompt ready to send, with what it reserved of the session's attachment budget.
pub(crate) struct Built {
    pub message: Value,
    pub reserved: Used,
    /// Whether it carries app notes.
    pub app_context_sent: bool,
}

/// A prompt message.
fn envelope(content: Value, priority: Option<&str>, uuid: &str) -> Value {
    let mut message = json!({
        "type": "user",
        "message": { "role": "user", "content": content },
        "parent_tool_use_id": null,
    });
    if let Some(priority) = priority {
        message["priority"] = json!(priority);
    }
    message["uuid"] = json!(uuid);
    message
}

/// The dispatch's text blocks: the whole prompt when the skill does not open it, then `/name`.
fn dispatch_blocks(dispatch: &skills::Dispatch) -> Vec<Value> {
    let mut blocks = Vec::new();
    if let Some(leading) = &dispatch.leading_text {
        blocks.push(json!({ "type": "text", "text": leading }));
    }
    blocks.push(json!({ "type": "text", "text": dispatch.command_text }));
    blocks
}

/// `makeClaudeUserMessage`: a prompt without attachments. A skill it names is run from its last
/// text block; `/goal` stays one block, since Claude runs it only when it opens the prompt.
fn plain_content(text: &str, dispatch: Option<&skills::Dispatch>) -> Value {
    if skills::is_goal_command(text) {
        return json!(
            dispatch
                .and_then(|dispatch| dispatch.leading_text.as_deref())
                .unwrap_or(text)
        );
    }
    match dispatch {
        Some(dispatch) => Value::Array(dispatch_blocks(dispatch)),
        None => json!(text),
    }
}

/// The byte offset in `prompt_text` where skill mentions count, given the turn's
/// `inlineContextLength` (UTF-16 units of `message_text` that are handed-off history).
pub(crate) fn mentions_from(
    prompt_text: &str,
    message_text: &str,
    inline_context_length: Option<u64>,
) -> usize {
    let Some(length) = inline_context_length else {
        return 0;
    };
    let tail = &message_text[skills::byte_offset(message_text, length as usize)..];
    let tail_units = tail.trim_end().encode_utf16().count();
    let prompt_units = prompt_text.encode_utf16().count();
    skills::byte_offset(prompt_text, prompt_units.saturating_sub(tail_units))
}

impl Session {
    /// The skills a person can run in `cwd`, by name (`userInvocableSkills`).
    fn skill_targets(&self, cwd: Option<&str>) -> HashMap<String, SkillTarget> {
        self.host
            .skills(&self.instance().instance_id, cwd)
            .into_iter()
            .filter(|skill| skill["enabled"] == true && skill["userInvocable"] != false)
            .filter_map(|skill| {
                Some((
                    skill["name"].as_str()?.to_owned(),
                    SkillTarget {
                        path: skill["path"].as_str()?.to_owned(),
                        user_invocation_only: skill["userInvocationOnly"] == true,
                    },
                ))
            })
            .collect()
    }

    /// `providerMessageTextWithAttachmentPaths`, with the extracted text files found first.
    async fn text_with_attachment_paths(&self, text: &str, attachments: &[Value]) -> String {
        let mut extracted = HashMap::new();
        for attachment in attachments {
            let Some(path) = self.host.resolve_attachment_path(attachment) else {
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
        let resolve = |attachment: &Value| self.host.resolve_attachment_path(attachment);
        let resolve_extracted = |path: &str| extracted.get(path).cloned();
        provider_message_text_with_attachment_paths(
            text,
            attachments,
            &resolve,
            Some(&resolve_extracted),
        )
    }

    /// The prompt for `request`, its files and notes reserved in the session's attachment
    /// budget. The caller commits the reservation once Claude has the prompt, or releases it.
    pub(crate) async fn build_prompt(&self, request: Request<'_>) -> Result<Built, Box<Tagged>> {
        let skills = self.skill_targets(request.cwd);
        // The budget as it stands; what this prompt takes joins it at the end.
        let budget = self
            .lock()
            .attachment_budgets
            .get(request.native_thread_id)
            .cloned()
            .unwrap_or_default();
        let mut reserved = Used::default();
        let message = if request.attachments.is_empty() {
            let dispatch = skills::plan_dispatch(request.text, &skills, request.mentions_from);
            let content = plain_content(request.text, dispatch.as_ref());
            reserved.bytes += encoded_bytes(&content);
            envelope(content, request.priority, request.uuid)
        } else {
            let content = self
                .attachment_content(&request, &skills, &budget, &mut reserved)
                .await?;
            envelope(Value::Array(content), request.priority, request.uuid)
        };
        let (message, app_context_sent) =
            match attachments::with_app_context(&message, &request.app_context) {
                Some((message, bytes)) => {
                    reserved.bytes += bytes;
                    (message, true)
                }
                None => (message, false),
            };
        self.lock()
            .attachment_budgets
            .entry(request.native_thread_id.to_owned())
            .or_default()
            .reserve(reserved);
        Ok(Built {
            message,
            reserved,
            app_context_sent,
        })
    }

    /// The blocks of a prompt with attachments: the text with their paths, its images, and the
    /// PDFs Claude can read whole, while the budget lasts. A file left out still shows its path.
    async fn attachment_content(
        &self,
        request: &Request<'_>,
        skills: &HashMap<String, SkillTarget>,
        budget: &Budget,
        reserved: &mut Used,
    ) -> Result<Vec<Value>, Box<Tagged>> {
        let text = self
            .text_with_attachment_paths(request.text, request.attachments)
            .await;
        let dispatch = skills::plan_dispatch(&text, skills, request.mentions_from);
        let text_blocks = match &dispatch {
            Some(dispatch) => dispatch_blocks(dispatch),
            None => vec![json!({ "type": "text", "text": text })],
        };
        // The text and every image are counted before any document.
        reserved.bytes += encoded_bytes(&Value::Array(text_blocks));
        let remaining_bytes = |reserved: &Used| budget.remaining_bytes() - reserved.bytes;
        let mut content = Vec::new();
        if let Some(leading) = dispatch.as_ref().and_then(|d| d.leading_text.as_ref()) {
            content.push(json!({ "type": "text", "text": leading }));
        }
        let mut images = HashMap::new();
        for (index, attachment) in request.attachments.iter().enumerate() {
            if attachment["type"] != "image" {
                continue;
            }
            let id = attachment["id"].as_str().unwrap_or_default();
            let mime_type = attachment["mimeType"].as_str().unwrap_or_default();
            if !attachments::is_supported_image(mime_type) {
                return Err(Box::new(adapter_error::protocol(
                    DRIVER,
                    format!("Unsupported Claude image attachment type '{mime_type}'"),
                )));
            }
            let Some(path) = self.host.resolve_attachment_path(attachment) else {
                return Err(Box::new(adapter_error::protocol(
                    DRIVER,
                    format!("Invalid attachment id '{id}'"),
                )));
            };
            let bytes = tokio::fs::read(&path).await.map_err(|_| {
                Box::new(adapter_error::protocol_with(
                    DRIVER,
                    format!("Failed to read attachment '{id}'"),
                    Some("attachment_unreadable"),
                    None,
                ))
            })?;
            let retained = retained_bytes(bytes.len());
            if retained > remaining_bytes(reserved) {
                continue;
            }
            reserved.bytes += retained;
            let media_type = attachments::image_mime_type_from_bytes(&bytes)
                .filter(|sniffed| attachments::is_supported_image(sniffed))
                .unwrap_or(mime_type);
            images.insert(
                index,
                json!({
                    "type": "image",
                    "source": {
                        "type": "base64",
                        "media_type": media_type,
                        "data": attachments::base64_data(&bytes),
                    },
                }),
            );
        }
        for (index, attachment) in request.attachments.iter().enumerate() {
            if attachment["type"] == "file" {
                if let Some(document) = self.pdf_block(attachment, budget, reserved).await {
                    content.push(document);
                }
                continue;
            }
            if let Some(image) = images.remove(&index) {
                content.push(image);
            }
        }
        // Images come before the command block, so the skill sees them.
        match dispatch {
            Some(dispatch) => {
                content.push(json!({ "type": "text", "text": dispatch.command_text }))
            }
            None if !text.is_empty() => content.push(json!({ "type": "text", "text": text })),
            None => {}
        }
        Ok(content)
    }

    /// A PDF Claude reads whole: one whose pages can be counted and that fits the budget's pages
    /// and bytes. Anything else, a pasted text file included, goes as its path.
    async fn pdf_block(
        &self,
        attachment: &Value,
        budget: &Budget,
        reserved: &mut Used,
    ) -> Option<Value> {
        let mime_type = attachment["mimeType"].as_str().unwrap_or_default();
        let is_pdf = mime_type
            .split(';')
            .next()
            .is_some_and(|kind| kind.trim().eq_ignore_ascii_case("application/pdf"));
        if budget.remaining_pages() - reserved.pages <= 0
            || !is_pdf
            || attachment["source"]["_tag"] == "pasted-text"
        {
            return None;
        }
        let path = self.host.resolve_attachment_path(attachment)?;
        let remaining_bytes = budget.remaining_bytes() - reserved.bytes;
        let limit = MAX_FILE_BYTES
            .min(MAX_PDF_BYTES)
            .min((remaining_bytes - 1024) * 3 / 4);
        let metadata = tokio::fs::metadata(&path).await.ok()?;
        if limit <= 0 || !metadata.is_file() || metadata.len() as i64 > limit {
            return None;
        }
        let bytes = tokio::fs::read(&path).await.ok()?;
        if bytes.len() as i64 > limit {
            return None;
        }
        let Some(pages) = attachments::estimate_pdf_pages(&bytes) else {
            tracing::debug!("Claude PDF page count is unknown; keeping the attachment as a path");
            return None;
        };
        let retained = retained_bytes(bytes.len());
        if pages <= 0
            || pages > budget.remaining_pages() - reserved.pages
            || retained > remaining_bytes
        {
            return None;
        }
        reserved.pages += pages;
        reserved.bytes += retained;
        Some(json!({
            "type": "document",
            "source": {
                "type": "base64",
                "media_type": "application/pdf",
                "data": attachments::base64_data(&bytes),
            },
        }))
    }
}

/// A prompt's hold on the session's attachment budget until Claude has it
/// (`reserveClaudePdfBudget`): released when the prompt never went, and the budget recorded on
/// the provider thread either way. Dropped with the session's lock released.
pub(crate) struct Hold<'a> {
    session: &'a Session,
    native_thread_id: String,
    reserved: Used,
    delivered: bool,
    /// The provider thread already carries the budget as it stands, so dropping the hold sends
    /// nothing more.
    recorded: bool,
}

impl<'a> Hold<'a> {
    pub(crate) fn new(session: &'a Session, native_thread_id: &str, reserved: Used) -> Self {
        Self {
            session,
            native_thread_id: native_thread_id.to_owned(),
            reserved,
            delivered: false,
            recorded: false,
        }
    }

    /// Records the budget on the provider thread under the lock that hands the prompt over.
    /// Upstream records it as `sendTurn`'s scope closes, before Node reads anything Claude
    /// answers; recording it here, before the send, keeps it ahead of the frames the reader
    /// handles while the send is still being answered.
    pub(crate) fn record(&mut self, state: &super::State) {
        self.session.persist_budget(state, &self.native_thread_id);
        self.recorded = true;
    }

    /// What it reserved, for a steer Claude may drop unread.
    pub(crate) fn reserved(&self) -> Used {
        self.reserved
    }

    /// The prompt is handed to Claude: what it reserved is in the session's history now. It is
    /// counted before the send returns, as `commitOffer` does, since Claude can answer and end
    /// the turn first.
    pub(crate) fn delivered(&mut self, state: &mut super::State) {
        if self.delivered {
            return;
        }
        self.delivered = true;
        if let Some(budget) = state.attachment_budgets.get_mut(&self.native_thread_id) {
            budget.commit(self.reserved);
        }
    }
}

impl Hold<'_> {
    /// Claude did not take the prompt after all: what it counted leaves the history again, and
    /// the thread is recorded again once the hold is dropped.
    pub(crate) fn taken_back(&mut self, state: &mut super::State) {
        if self.delivered
            && let Some(budget) = state.attachment_budgets.get_mut(&self.native_thread_id)
        {
            budget.refund(self.reserved);
        }
        self.recorded = false;
    }
}

impl Drop for Hold<'_> {
    fn drop(&mut self) {
        let released = !self.delivered && self.reserved != Used::default();
        if !self.delivered
            && let Some(budget) = self
                .session
                .lock()
                .attachment_budgets
                .get_mut(&self.native_thread_id)
        {
            budget.release(self.reserved);
        }
        if !self.recorded || released {
            self.session
                .persist_attachment_budget(&self.native_thread_id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ultrathink_prefixes_a_prompt_but_never_a_command() {
        assert_eq!(
            with_effort_prefix(" fix it ", Some("ultrathink")),
            "Ultrathink:\nfix it"
        );
        assert_eq!(with_effort_prefix("fix it", Some("high")), "fix it");
        assert_eq!(
            with_effort_prefix("/review now", Some("ultrathink")),
            "/review now"
        );
        assert_eq!(
            with_effort_prefix("/usr/bin is odd", Some("ultrathink")),
            "Ultrathink:\n/usr/bin is odd"
        );
        assert_eq!(
            with_effort_prefix("Ultrathink:\nagain", Some("ultrathink")),
            "Ultrathink:\nagain"
        );
    }
}
