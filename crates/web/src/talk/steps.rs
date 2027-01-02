//! A step of the conversation in the shape that crosses to the page.

use tern_conversation::reading::Reading;
use tern_conversation::text::text;
use tern_conversation::timeline::{self, Work, WorkStatus};
use tern_conversation::tool_output::ToolInput;
use tern_conversation::work_log::Action;

use crate::wire::{Detail, Icon, Step, Tone};

pub fn icon(action: Action) -> Icon {
    match action {
        Action::Thinking => Icon::Thinking,
        Action::Command => Icon::Command,
        Action::Read => Icon::Read,
        Action::Edit => Icon::Edit,
        Action::CodeSearch => Icon::Search,
        Action::WebSearch => Icon::Web,
        Action::Mcp => Icon::Mcp,
        Action::Subagent => Icon::Agent,
        Action::ThreadCreate => Icon::Thread,
        Action::Approval | Action::Tool => Icon::Tool,
        Action::Update => Icon::Notice,
    }
}

pub fn step(work: &Work<'_>, reading: &Reading) -> Step {
    let open = reading.expanded.contains(work.id.as_str());
    Step {
        id: work.id.0.clone(),
        words: work.label.clone(),
        server: work.server.map(str::to_owned),
        icon: icon(work.action),
        tone: match work.tone {
            timeline::Tone::Warning => Tone::Warning,
            timeline::Tone::Error => Tone::Error,
            timeline::Tone::Thinking | timeline::Tone::Tool | timeline::Tone::Info => Tone::Plain,
        },
        running: work.status == WorkStatus::InProgress,
        failed: work.failed,
        opens: work.detail.is_some() || work.fetch,
        open: open.then(|| details(work, reading)),
    }
}

/// What `work` shows once it is open.
fn details(work: &Work<'_>, reading: &Reading) -> Vec<Detail> {
    let t = text(reading.locale);
    let code = |text: &str| Detail::Code {
        text: text.to_owned(),
    };
    let note = |words: &str| Detail::Note {
        words: words.to_owned(),
    };
    let Some(detail) = &work.detail else {
        return match work.fetch {
            true => vec![note(t.loading)],
            false => Vec::new(),
        };
    };
    match detail {
        timeline::Detail::Text(text) => vec![Detail::Prose {
            text: (*text).to_owned(),
        }],
        timeline::Detail::Code(text) => vec![code(text)],
        timeline::Detail::Lines(lines) => vec![code(lines)],
        timeline::Detail::Diff(text) => vec![Detail::Diff {
            text: (*text).to_owned(),
        }],
        timeline::Detail::Command { input, output } => {
            let finished = output.map(tern_command_output::CommandOutput::finished);
            let printed = finished.as_ref().or_else(|| reading.live().of(work));
            let printed = printed.map(|output| output.styled().text);
            let output = match printed.filter(|text| !text.is_empty()) {
                Some(text) => Some(Detail::Code { text }),
                None => (output.is_none() && work.fetch).then(|| note(t.loading_output)),
            };
            [code(&format!("$ {input}"))]
                .into_iter()
                .chain(output)
                .collect()
        }
        timeline::Detail::Tool { input, output, app } => {
            let input = match input {
                ToolInput::None => None,
                ToolInput::Text(text) => Some(code(text)),
                ToolInput::Fields(fields) => {
                    let fields = fields
                        .iter()
                        .map(|(name, value)| format!("{name}  {value}"));
                    Some(code(&fields.collect::<Vec<_>>().join("\n")))
                }
            };
            let output = match output {
                Some(text) => Some(code(text)),
                None => work.fetch.then(|| note(t.loading_output)),
            };
            let app = app.then(|| note(t.mcp_app_note));
            input.into_iter().chain(output).chain(app).collect()
        }
    }
}
