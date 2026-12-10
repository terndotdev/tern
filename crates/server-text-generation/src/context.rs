//! What a title is generated from: `formatThreadTitleContext` (`threadTitleContext.ts`) for a
//! regeneration and a fork's history, and `isAttachmentOnlyBootstrapPrompt`.

mod citations;

use std::collections::HashMap;

use serde_json::Value;

use crate::prompts::limit_title_message;
use crate::utf16::{self, is_js_whitespace, js_trim};

const MAX_CONTEXT: i64 = 8_000;
const MAX_MESSAGE: i64 = 2_000;
const OMITTED: &str = "[Earlier content truncated]\n\n";
const TRUNCATED_LENGTH: i64 = 21;
const ATTACHMENT_ONLY_BOOTSTRAP_PROMPT: &str = "[User attached one or more files without additional text. Respond using the conversation context and the attached files.]";

/// `isAttachmentOnlyBootstrapPrompt`: the text the composer sends for attachments alone,
/// with Claude's ultrathink prefix or without it.
pub fn is_attachment_only_bootstrap_prompt(text: &str) -> bool {
    let rest = match text.get(..11) {
        Some(head) if head.eq_ignore_ascii_case("Ultrathink:") => {
            text[11..].trim_start_matches(is_js_whitespace)
        }
        _ => text,
    };
    rest == ATTACHMENT_ONLY_BOOTSTRAP_PROMPT
}

/// A title's message and the attachments it shows the model.
#[derive(Debug, Default, PartialEq)]
pub struct TitleContext {
    pub message: String,
    pub attachments: Vec<Value>,
}

struct Section<'a> {
    index: usize,
    role: &'a str,
    text: &'a str,
    attachments: &'a [Value],
    prefix: String,
}

/// `formatThreadTitleContext`: the first user message, then the latest user and assistant
/// messages, in 8,000 code units, with the first message's first attachment and the latest
/// others.
pub fn format_thread_title_context(messages: &[Value]) -> TitleContext {
    let sections: Vec<Section<'_>> = messages
        .iter()
        .enumerate()
        .filter_map(|(index, message)| {
            let role = message["role"].as_str().unwrap_or_default();
            let raw = message["text"].as_str().unwrap_or_default();
            let text = if is_attachment_only_bootstrap_prompt(raw) {
                ""
            } else {
                raw
            };
            let attachments = message["attachments"]
                .as_array()
                .map_or(&[][..], Vec::as_slice);
            // Thinking traces dwarf answers without identifying the thread subject.
            if role == "system"
                || role == "reasoning"
                || (js_trim(text).is_empty() && attachments.is_empty())
            {
                return None;
            }
            Some(Section {
                index,
                role,
                text,
                attachments,
                prefix: format!("{}:\n", role.to_uppercase()),
            })
        })
        .collect();

    let mut contents: HashMap<usize, String> = HashMap::new();
    let mut contents_for = |section: &Section<'_>| {
        contents
            .entry(section.index)
            .or_insert_with(|| {
                let text = citations::to_plain_text(section.text);
                let text = js_trim(&text);
                let names = section
                    .attachments
                    .iter()
                    .map(|attachment| attachment["name"].as_str().unwrap_or_default())
                    .collect::<Vec<_>>()
                    .join(", ");
                let mut parts = Vec::new();
                if !text.is_empty() {
                    parts.push(text.to_owned());
                }
                if !names.is_empty() {
                    parts.push(format!("[Attachments: {names}]"));
                }
                parts.join("\n")
            })
            .clone()
    };
    let mut selected: HashMap<usize, String> = HashMap::new();
    let mut remaining = MAX_CONTEXT - utf16::len(OMITTED) as i64;
    let add = |section: &Section<'_>,
               budget: i64,
               selected: &mut HashMap<usize, String>,
               remaining: &mut i64,
               contents: String| {
        if selected.contains_key(&section.index) {
            return;
        }
        let limit = budget.min(*remaining) - utf16::len(&section.prefix) as i64 - 2;
        if limit <= TRUNCATED_LENGTH {
            return;
        }
        let limited = limit_title_message(&contents, limit);
        if limited.is_empty() {
            return;
        }
        let text = format!("{}{limited}", section.prefix);
        *remaining -= utf16::len(&text) as i64 + 2;
        selected.insert(section.index, text);
    };

    let first_user = sections.iter().find(|section| section.role == "user");
    if let Some(section) = first_user {
        let text = contents_for(section);
        add(section, MAX_MESSAGE, &mut selected, &mut remaining, text);
    }
    for section in sections
        .iter()
        .rev()
        .filter(|section| section.role == "user")
    {
        let budget = MAX_MESSAGE.min(remaining - 2_000);
        let text = contents_for(section);
        add(section, budget, &mut selected, &mut remaining, text);
    }
    for section in sections
        .iter()
        .rev()
        .filter(|section| section.role == "assistant")
    {
        let text = contents_for(section);
        add(section, MAX_MESSAGE, &mut selected, &mut remaining, text);
    }
    for role in ["user", "assistant"] {
        for section in sections.iter().rev().filter(|section| section.role == role) {
            let Some(previous) = selected.get(&section.index) else {
                continue;
            };
            let previous_length = utf16::len(previous) as i64;
            let budget = previous_length + remaining - utf16::len(&section.prefix) as i64;
            let expanded = format!(
                "{}{}",
                section.prefix,
                limit_title_message(&contents_for(section), budget)
            );
            remaining -= utf16::len(&expanded) as i64 - previous_length;
            selected.insert(section.index, expanded);
        }
    }

    let retained: Vec<&Section<'_>> = sections
        .iter()
        .filter(|section| selected.contains_key(&section.index))
        .collect();
    let truncated = retained.iter().any(|section| {
        selected[&section.index] != format!("{}{}", section.prefix, contents_for(section))
    });
    let first_attachment = first_user.and_then(|section| section.attachments.first());
    let recent: Vec<&Value> = retained
        .iter()
        .flat_map(|section| section.attachments)
        .filter(|attachment| {
            first_attachment.is_none_or(|first| attachment.get("id") != first.get("id"))
        })
        .collect();
    let keep = if first_attachment.is_some() { 3 } else { 4 };
    let mut attachments: Vec<Value> = first_attachment.cloned().into_iter().collect();
    attachments.extend(
        recent[recent.len().saturating_sub(keep)..]
            .iter()
            .map(|attachment| (*attachment).clone()),
    );
    let marker = if truncated || retained.len() < sections.len() {
        OMITTED
    } else {
        ""
    };
    let joined = retained
        .iter()
        .map(|section| selected[&section.index].as_str())
        .collect::<Vec<_>>()
        .join("\n\n");
    TitleContext {
        message: format!("{marker}{joined}"),
        attachments,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_composers_attachment_only_text_is_no_message() {
        assert!(is_attachment_only_bootstrap_prompt(
            ATTACHMENT_ONLY_BOOTSTRAP_PROMPT
        ));
        assert!(is_attachment_only_bootstrap_prompt(&format!(
            "ultrathink:\n {ATTACHMENT_ONLY_BOOTSTRAP_PROMPT}"
        )));
        assert!(!is_attachment_only_bootstrap_prompt("Fix it"));
    }

    #[test]
    fn a_short_thread_is_kept_whole_without_reasoning() {
        let context = format_thread_title_context(&[
            json!({ "role": "user", "text": "Fix login", "attachments": [] }),
            json!({ "role": "reasoning", "text": "thinking" }),
            json!({ "role": "assistant", "text": "Done", "attachments": [] }),
        ]);
        assert_eq!(context.message, "USER:\nFix login\n\nASSISTANT:\nDone");
    }

    #[test]
    fn a_long_thread_keeps_its_first_and_latest_messages() {
        let mut messages = vec![
            json!({ "role": "user", "text": "first", "attachments": [{ "id": "a0", "name": "a0.png" }] }),
        ];
        for index in 1..=12 {
            messages.push(json!({
                "role": if index % 2 == 0 { "user" } else { "assistant" },
                "text": format!("{index} {}", "x".repeat(1_500)),
                "attachments": [{ "id": format!("a{index}"), "name": format!("a{index}.png") }],
            }));
        }
        let context = format_thread_title_context(&messages);
        assert!(
            context.message.starts_with(OMITTED),
            "{}",
            &context.message[..80]
        );
        assert!(
            context
                .message
                .contains("USER:\nfirst\n[Attachments: a0.png]")
        );
        assert!(context.message.contains("USER:\n12 x"));
        assert!(utf16::len(&context.message) as i64 <= MAX_CONTEXT);
        let ids: Vec<&str> = context
            .attachments
            .iter()
            .map(|a| a["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids[0], "a0");
        assert_eq!(ids.len(), 4);
        assert_eq!(ids[3], "a12");
    }
}
