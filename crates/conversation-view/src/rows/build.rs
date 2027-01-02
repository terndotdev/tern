//! Makes the rows that are drawn of those that the conversation comes to
//! ([`Rows`]). A row that did not change shares its texts with the row it takes
//! the place of.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use gpui_kit::SharedString;
use tern_conversation::markdown::composed_link_labels;
use tern_conversation::mcp::Notices;
use tern_conversation::message_context::{answer_text, display_text};
use tern_conversation::reading::{LiveOutputs, Placed, Retry, Rows};
use tern_conversation::timeline::{Detail, Work};
use tern_conversation::tool_output::ToolInput;
use tern_conversation::{Author, PendingApproval, work_log};
use tern_core::label_text::composed;
use tern_core::timestamps;
use tern_l10n::Locale;
use tern_protocol::ids::{ThreadId, TurnItemId};
use tern_protocol::mcp::McpSignInStartInput;
use tern_ui::long_text::LongText;

use super::{Changes, Row};
use crate::images::SentImageRef;
use crate::steps::{
    CommandLine, CommandText, Group, GroupShape, Step, StepDetail, StepInput, StepRetry, StepSignIn,
};
use crate::text::text;
use crate::{Uses, chip_text};

/// What the rows show beyond what the conversation comes to.
pub struct Source<'a> {
    /// The rows on screen, whose texts are used again.
    pub old: &'a [Row],
    pub uses: &'a Uses,
    /// The thread that the rows are of, once it is there.
    pub thread: Option<&'a ThreadId>,
    /// Where each MCP sign-in a notice asks for is.
    pub notices: &'a Notices,
    /// What the notice of a turn that a server restart cancelled offers.
    pub retry: Option<&'a Retry>,
    /// The output of the running commands that are open, and its texts.
    pub live: (&'a LiveOutputs, &'a LiveTexts),
    /// What the turns changed, by the last item each shows.
    pub changes: &'a HashMap<&'a TurnItemId, Changes>,
    pub locale: Locale,
}

/// The output of each running command that is open, as its step shows it.
pub type LiveTexts = HashMap<TurnItemId, CommandText>;

/// The rows of the conversation, as `shown` says which they are.
pub fn build(shown: Rows<'_>, source: Source<'_>) -> Vec<Row> {
    let Rows {
        placed,
        closing,
        rewinds,
    } = shown;
    let mut rows: Vec<Row> = Vec::with_capacity(placed.len());
    for placed in placed {
        rows.extend(match placed {
            Placed::Row(shown) => {
                let old = source.old.get(rows.len());
                Some(row(old, shown, &closing, &rewinds, &source))
            }
            Placed::Changes(item) => source.changes.get(item).cloned().map(Row::Changes),
            Placed::Approval(approval) => Some(approval_row(approval)),
            Placed::Queue => Some(Row::Queue),
        });
    }
    rows
}

fn approval_row(approval: PendingApproval<'_>) -> Row {
    Row::Approval {
        id: SharedString::from(format!("approval-{}", approval.request_id.0)),
        request: approval.request_id.clone(),
        kind: approval.kind,
        prompt: approval
            .prompt
            .map(|prompt| SharedString::from(prompt.to_owned())),
        server: approval.server,
        reason: approval
            .reason
            .map(|reason| SharedString::from(reason.to_owned())),
        options: approval.options,
        can_respond: approval.can_respond,
    }
}

/// The row for `shown`, reusing what `old` already holds of it. `closing` and `rewinds` are
/// those of [`Rows`].
fn row(
    old: Option<&Row>,
    shown: work_log::Row<'_>,
    closing: &HashSet<&TurnItemId>,
    rewinds: &HashMap<&TurnItemId, u64>,
    source: &Source<'_>,
) -> Row {
    let Source {
        uses,
        thread,
        notices,
        retry,
        live,
        locale,
        ..
    } = *source;
    match shown {
        work_log::Row::Message(message) => {
            let rewind = thread.zip(rewinds.get(message.id));
            let rewind = rewind.map(|(thread, turn_count)| (thread.clone(), *turn_count));
            let old_text = match old {
                Some(Row::Message { id, text, .. }) if id.as_ref() == message.id.as_str() => {
                    Some(text)
                }
                _ => None,
            };
            let chips = match message.author {
                Author::User => chip_text::chip_text(
                    message.text,
                    message.context,
                    &message.attachments,
                    uses,
                    locale,
                ),
                Author::Assistant => None,
            };
            Row::Message {
                id: share(old.map(Row::id), message.id.as_str()),
                author: message.author,
                text: match message.author {
                    Author::User => share(old_text, &display_text(message.text)),
                    Author::Assistant => share(old_text, &answer_text(message.text)),
                },
                streaming: message.streaming,
                attachments: {
                    // A file its chip stands for shows there, as upstream's.
                    let chipped: Vec<&str> = chips
                        .iter()
                        .flat_map(|chips| chips.attachments())
                        .map(SharedString::as_ref)
                        .collect();
                    let files: Vec<&str> = message
                        .attachments
                        .iter()
                        .filter(|sent| !sent.image && !chipped.contains(&sent.id))
                        .map(|sent| sent.name)
                        .collect();
                    (!files.is_empty())
                        .then(|| (text(locale).attached)(&composed(&files.join(", "))).into())
                },
                images: message
                    .attachments
                    .iter()
                    .filter(|sent| sent.image)
                    .map(|sent| SentImageRef {
                        id: sent.id.to_owned().into(),
                        name: sent.name.to_owned().into(),
                    })
                    .collect(),
                fork: message
                    .fork
                    .map(|(thread, run)| (thread.clone(), run.clone())),
                unfinished: message.unfinished,
                rewind,
                time: message
                    .updated_at
                    .filter(|_| !message.streaming)
                    .and_then(|at| timestamps::day_aware_now(at, locale))
                    .map(SharedString::from),
                scheduled_task: message.scheduled_task.cloned(),
                attribution: message.attribution,
                sender: message.sender.map(|sender| {
                    (
                        sender.thread.clone(),
                        sender
                            .title
                            .map(|title| SharedString::from(title.to_owned())),
                        sender.linked,
                    )
                }),
                steer: message.steer,
                closing: closing.contains(message.id),
                chips,
            }
        }
        work_log::Row::Plan { id, markdown } => {
            let old_markdown = match old {
                Some(Row::Plan { markdown, .. }) => Some(markdown),
                _ => None,
            };
            Row::Plan {
                id: share(old.map(Row::id), id.as_str()),
                markdown: share(old_markdown, &composed_link_labels(markdown)),
            }
        }
        work_log::Row::Page { id, page } => Row::Page {
            id: share(old.map(Row::id), id.as_str()),
            attachment: page.attachment.to_owned().into(),
            title: composed(page.title).into(),
            height: page.height,
        },
        work_log::Row::Turn(turn) => {
            let id = format!("turn-{}", turn.key);
            let old_plan = match old {
                Some(Row::Turn { plan, .. }) => plan.as_ref(),
                _ => None,
            };
            Row::Turn {
                id: share(old.map(Row::id), &id),
                key: turn.key.into(),
                label: turn.label.into(),
                open: turn.open,
                plan: turn.plan.map(|plan| share(old_plan, plan)),
            }
        }
        work_log::Row::Working { since } => Row::Working {
            since: since.map(|since| SharedString::from(since.to_owned())),
        },
        work_log::Row::Work(group) => {
            let group_id = group.id().as_str().to_owned();
            let old = match old {
                Some(Row::Work(old)) if old.id.as_ref() == group.id().as_str() => Some(old),
                _ => None,
            };
            let old_steps = old.map(|old| &old.steps[..]).unwrap_or_default();
            let steps: Rc<[Step]> = group
                .steps
                .iter()
                .enumerate()
                .map(|(index, work)| step(old_steps.get(index), work, notices, retry, live))
                .collect();
            let steps = match old {
                Some(old) if old.steps == steps => old.steps.clone(),
                _ => steps,
            };
            let shape = match group.shape {
                work_log::Shape::Single => GroupShape::Single,
                work_log::Shape::Summary(summary) => GroupShape::Summary {
                    text: summary.text.into(),
                    failed: summary.failed,
                    action: summary.action,
                },
                work_log::Shape::Live {
                    label,
                    action,
                    running,
                } => GroupShape::Live {
                    label: label.into(),
                    action,
                    running,
                },
            };
            let images: Rc<[SharedString]> = group
                .images
                .iter()
                .map(|path| SharedString::from((*path).to_owned()))
                .collect();
            Row::Work(Group {
                id: share(old.map(|old| &old.id), &group_id),
                steps,
                shape,
                open: group.open,
                images: match old {
                    Some(old) if old.images == images => old.images.clone(),
                    _ => images,
                },
            })
        }
    }
}

fn step(
    old: Option<&Step>,
    work: &Work<'_>,
    notices: &Notices,
    retry: Option<&Retry>,
    (live, live_texts): (&LiveOutputs, &LiveTexts),
) -> Step {
    let old = old.filter(|old| old.id.as_ref() == work.id.as_str());
    let old_detail = old.and_then(|old| match &old.detail {
        Some(StepDetail::Text(text)) => Some(text),
        _ => None,
    });
    let old_long = old.and_then(|old| match &old.detail {
        Some(StepDetail::Code(text) | StepDetail::Diff(text) | StepDetail::Lines(text)) => {
            Some(text)
        }
        Some(StepDetail::Tool { output, .. }) => output.as_ref(),
        _ => None,
    });
    let old_tool_input = old.and_then(|old| match &old.detail {
        Some(StepDetail::Tool {
            input: StepInput::Text(text),
            ..
        }) => Some(text),
        _ => None,
    });
    let (old_input, old_output) = match old.and_then(|old| old.detail.as_ref()) {
        Some(StepDetail::Command { input, output }) => (Some(input), output.as_ref()),
        _ => (None, None),
    };
    Step {
        id: share(old.map(|old| &old.id), work.id.as_str()),
        label: share(old.map(|old| &old.label), &work.label),
        action: work.action,
        failed: work.failed,
        detail: work.detail.clone().map(|detail| match detail {
            Detail::Text(text) => StepDetail::Text(share(old_detail, text)),
            Detail::Code(text) => StepDetail::Code(LongText::shared(old_long, text)),
            Detail::Diff(text) => StepDetail::Diff(LongText::shared(old_long, &whole_lines(text))),
            Detail::Command { input, output } => StepDetail::Command {
                input: CommandLine::shared(old_input, input),
                output: debug_output()
                    .or(output)
                    .map(|output| CommandText::finished(old_output, output))
                    .or_else(|| {
                        let text = live.of(work).and_then(|_| live_texts.get(work.id))?;
                        (!text.text.as_str().is_empty()).then(|| text.clone())
                    }),
            },
            Detail::Tool { input, output, app } => StepDetail::Tool {
                input: match input {
                    ToolInput::None => StepInput::None,
                    ToolInput::Text(text) => {
                        StepInput::Text(LongText::shared(old_tool_input, &text))
                    }
                    ToolInput::Fields(fields) => StepInput::Fields(
                        fields
                            .into_iter()
                            .map(|(key, value)| (key.into(), value.into()))
                            .collect(),
                    ),
                },
                output: output.map(|output| LongText::shared(old_long, &output)),
                app,
            },
            Detail::Lines(lines) => StepDetail::Lines(LongText::shared(old_long, &lines)),
        }),
        fetch: work.fetch,
        status: work.status,
        tone: work.tone,
        server: work
            .server
            .map(|server| share(old.and_then(|old| old.server.as_ref()), server)),
        usage_limit: work.run.filter(|_| work.usage_limit).cloned(),
        folder_missing: work.folder_missing,
        sign_in: work.sign_in.map(|notice| StepSignIn {
            target: McpSignInStartInput {
                thread_id: notice.thread.clone(),
                provider_thread_id: notice.provider_thread.clone(),
                server: notice.server.to_owned(),
            },
            notice_at: notice.at.map(str::to_owned),
            state: notices.state(notice.thread, notice.server, notice.at),
        }),
        mute: work
            .startup
            .map(|notice| (notice.server.clone().into(), notice.failure)),
        retry: retry
            .filter(|retry| retry.notice == *work.id)
            .map(|retry| StepRetry {
                run: retry.run.clone(),
                pending: retry.pending,
            }),
    }
}

/// `text` without what ends its lines but a line feed between them, so a line
/// feed at its end makes no empty line.
fn whole_lines(text: &str) -> Cow<'_, str> {
    if text.contains('\r') {
        return Cow::Owned(text.lines().collect::<Vec<_>>().join("\n"));
    }
    Cow::Borrowed(text.strip_suffix('\n').unwrap_or(text))
}

/// `text` as a shared string, reusing `old` when it already holds the same text.
fn share(old: Option<&SharedString>, text: &str) -> SharedString {
    match old {
        Some(old) if old.as_ref() == text => old.clone(),
        _ => SharedString::from(text.to_owned()),
    }
}

/// In a debug build, `TERN_DEBUG_COMMAND_OUTPUT` names a file of recorded
/// output that every finished command shows in place of its own, to check how
/// output is drawn.
#[cfg(debug_assertions)]
fn debug_output() -> Option<&'static str> {
    static OUTPUT: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    OUTPUT
        .get_or_init(|| {
            let path = std::env::var_os("TERN_DEBUG_COMMAND_OUTPUT")?;
            std::fs::read_to_string(path).ok()
        })
        .as_deref()
}

#[cfg(not(debug_assertions))]
fn debug_output() -> Option<&'static str> {
    None
}

#[cfg(test)]
mod tests {
    use super::whole_lines;

    #[test]
    fn a_change_has_no_line_after_its_last_and_no_carriage_returns() {
        for (change, lines) in [
            ("-one\n+two", "-one\n+two"),
            ("-one\n+two\n", "-one\n+two"),
            ("-one\r\n+two\r\n", "-one\n+two"),
            ("+one\n\n", "+one\n"),
            ("", ""),
        ] {
            assert_eq!(whole_lines(change), lines, "{change:?}");
        }
    }
}
