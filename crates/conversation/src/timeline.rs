//! The conversation as the UI draws it: messages, plans, and runs of work
//! between them.
//!
//! Ported from `deriveTimelineEntriesFromVisibleTurnItems` and
//! `projectedWorkEntry` in `upstream/apps/web/src/session-logic.ts`.

use std::collections::HashMap;

use tern_core::paths;
use tern_protocol::ids::{ProviderThreadId, RunId, ThreadId, TurnItemId};
use tern_protocol::project::PROJECT_FOLDER_MISSING;
use tern_protocol::thread::{
    McpStartupFailure, McpStartupNotice, NoticeLevel, PlanStepStatus, ProjectedTurnItem,
    ProviderFailure, TurnItem, TurnItemContent, TurnItemStatus, UserMessageInputIntent,
};

use crate::mcp::MutedNotices;
use crate::own_tools;
use crate::thread::{Author, Message, SentAttachment};
use crate::tool_output::{self, HtmlPage, ToolInput};
use crate::user_message::{self, SteerMark};
use crate::work_log::{self, Action};
use tern_l10n::Locale;

#[derive(Debug, Clone, PartialEq)]
pub enum Entry<'a> {
    Message(Message<'a>),
    /// A plan the agent proposes, in Markdown.
    Plan {
        id: &'a TurnItemId,
        markdown: &'a str,
    },
    /// A page the agent shows.
    Page {
        id: &'a TurnItemId,
        run: Option<&'a RunId>,
        page: HtmlPage<'a>,
    },
    /// Steps the agent took one after another, such as tool calls and
    /// thinking, drawn together.
    Work(Vec<Work<'a>>),
}

/// One step of work, in one line, with more to show on request.
#[derive(Debug, Clone, PartialEq)]
pub struct Work<'a> {
    pub id: &'a TurnItemId,
    pub label: String,
    pub detail: Option<Detail<'a>>,
    /// Whether the server holds more of it than the stream sent, such as a
    /// command's output. Fetch the item with `orchestration.getTurnItem` and
    /// pass it to [`entries`] to show it.
    pub fetch: bool,
    pub status: WorkStatus,
    pub tone: Tone,
    /// The MCP server of a tool call that names one, shown beside the tool.
    pub server: Option<&'a str>,
    /// For a notice that an MCP server needs the user to sign in, what to
    /// sign in to.
    pub sign_in: Option<SignInNotice<'a>>,
    /// For a notice that an MCP server failed to start, which server and
    /// why, which the user can hide notices by. A notice from an older
    /// server, which does not say, has none.
    pub startup: Option<&'a McpStartupNotice>,
    /// What kind of step it is, which a group counts it as.
    pub action: Action,
    /// The files it read or changed, so a group counts each once.
    pub files: Vec<&'a str>,
    /// The image it opened, such as a screenshot it read.
    pub image: Option<&'a str>,
    /// Whether it failed or was declined.
    pub failed: bool,
    /// Whether it is the error of a run a usage limit stopped.
    pub usage_limit: bool,
    /// Whether it is the error of a run that could not start because the
    /// project's folder is not there.
    pub folder_missing: bool,
    /// Whether it shows on a row of its own instead of in a group, as an
    /// error, a notice or the task list does.
    pub alone: bool,
    /// Whether it is a notice from the server, such as why a turn was
    /// cancelled, which stays in view when its turn folds.
    pub notice: bool,
    /// Whether it starts a response of its own, as a background task's
    /// notification does, so the answer before it closes its own response.
    /// As upstream's `timelineEntryStartsResponse`.
    pub starts_response: bool,
    pub run: Option<&'a RunId>,
    /// ISO 8601: when it last changed.
    pub updated_at: Option<&'a str>,
}

impl Work<'_> {
    /// What opening it asks of the server.
    pub fn need(&self) -> Need {
        let command = matches!(self.detail, Some(Detail::Command { .. }));
        Need::of(self.fetch, self.status, command)
    }
}

/// What opening a step asks of the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Need {
    Nothing,
    /// The whole item, for what the stream left out of it.
    Fetch,
    /// The output of a running command, as it streams.
    Follow,
}

impl Need {
    /// That of a step in `status`, of which the server holds more where `fetch`.
    pub fn of(fetch: bool, status: WorkStatus, command: bool) -> Self {
        if fetch {
            Self::Fetch
        } else if command && status == WorkStatus::InProgress {
            Self::Follow
        } else {
            Self::Nothing
        }
    }
}

/// An MCP server a notice asks the user to sign in to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SignInNotice<'a> {
    pub thread: &'a ThreadId,
    pub provider_thread: &'a ProviderThreadId,
    pub server: &'a str,
    /// ISO 8601, the server's time: when the notice was raised.
    pub at: Option<&'a str>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Detail<'a> {
    /// Prose, such as the model's thinking.
    Text(&'a str),
    /// Something to show as typed, such as a search pattern.
    Code(&'a str),
    /// A command, and what it printed once that is fetched.
    Command {
        input: &'a str,
        output: Option<&'a str>,
    },
    /// A change as a unified diff.
    Diff(&'a str),
    /// A tool call: what it was given and, once fetched, what it returned.
    Tool {
        input: ToolInput,
        output: Option<String>,
        /// Whether it returned an MCP app, an interactive page tern cannot
        /// show, so only its result shows.
        app: bool,
    },
    /// Results, one per line, such as the files a search found.
    Lines(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkStatus {
    InProgress,
    Completed,
    Idle,
    Failed,
    /// The user declined to let it run.
    Declined,
    Stopped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Thinking,
    Tool,
    Info,
    Warning,
    Error,
}

/// `entries` without the steps of the turn items in `items`, and without a
/// group they leave empty.
pub fn without_steps<'a>(
    entries: Vec<Entry<'a>>,
    items: &std::collections::HashSet<&TurnItemId>,
) -> Vec<Entry<'a>> {
    if items.is_empty() {
        return entries;
    }
    entries
        .into_iter()
        .filter_map(|entry| match entry {
            Entry::Work(steps) => {
                let steps: Vec<Work<'a>> = steps
                    .into_iter()
                    .filter(|step| !items.contains(step.id))
                    .collect();
                (!steps.is_empty()).then_some(Entry::Work(steps))
            }
            entry => Some(entry),
        })
        .collect()
}

/// `entries` without the MCP startup notices the user hid, and without a
/// group they leave empty.
pub fn without_muted<'a>(entries: Vec<Entry<'a>>, muted: &MutedNotices) -> Vec<Entry<'a>> {
    if muted.is_empty() {
        return entries;
    }
    entries
        .into_iter()
        .filter_map(|entry| match entry {
            Entry::Work(steps) => {
                let steps: Vec<Work<'a>> = steps
                    .into_iter()
                    .filter(|step| !step.startup.is_some_and(|notice| muted.hides(notice)))
                    .collect();
                (!steps.is_empty()).then_some(Entry::Work(steps))
            }
            entry => Some(entry),
        })
        .collect()
}

/// The notices the server writes on a turn a restart or a shutdown cancelled
/// (`ProviderRuntimeRecoveryService` in `upstream/apps/server`).
const CANCELLED_BY_RESTART: &str =
    "Cancelled because the server restarted before the provider work completed.";
const CANCELLED_BY_SHUTDOWN: &str =
    "Cancelled because the server shut down before the provider work completed.";

/// Whether a notice says a server restart or shutdown cancelled its turn.
pub fn cancelled_by_restart(message: &str) -> bool {
    matches!(message, CANCELLED_BY_RESTART | CANCELLED_BY_SHUTDOWN)
}

/// A notice the server wrote, in the user's language when tern knows it:
/// why the server cancelled a turn. Other notices show as the server wrote
/// them.
fn notice_text(message: &str, locale: Locale) -> String {
    let korean = match message {
        CANCELLED_BY_RESTART => "에이전트가 작업을 마치기 전에 서버가 다시 시작되어 취소됐어요.",
        CANCELLED_BY_SHUTDOWN => "에이전트가 작업을 마치기 전에 서버가 종료되어 취소됐어요.",
        _ => return message.to_owned(),
    };
    match locale {
        Locale::Korean => korean.to_owned(),
        _ => message.to_owned(),
    }
}

/// What a message the server sent in place of the user's words says, in the
/// user's language when tern knows it: how a run a restart cut short went on
/// (`RestartContinuation.ts` in `upstream/apps/server`, and tern's own server,
/// which names no product). Other summaries show as the server wrote them.
fn notification_text(summary: &str, locale: Locale) -> String {
    if locale == Locale::Korean
        && let Some((happened, title)) = summary.split_once(": ")
        && let Some(korean) = workflow_notice(happened)
    {
        return format!("{korean}: {title}");
    }
    let korean = match summary {
        "The server restarted and resumed this turn"
        | "T3 Code restarted and resumed this turn" => {
            "서버가 다시 시작되어 작업을 이어서 진행해요."
        }
        "The server restarted and stopped background work"
        | "T3 Code restarted and stopped background work" => {
            "서버가 다시 시작되어 백그라운드 작업을 멈췄어요."
        }
        "The agent runtime exited and stopped background work" => {
            "에이전트 실행 환경이 종료되어 백그라운드 작업을 멈췄어요."
        }
        _ => return summary.to_owned(),
    };
    match locale {
        Locale::Korean => korean.to_owned(),
        _ => summary.to_owned(),
    }
}

/// What the server tells the thread that started a workflow run of it, before the
/// run's title (`crates/server-scheduled/src/workflows/coordinators.rs`).
fn workflow_notice(happened: &str) -> Option<&'static str> {
    Some(match happened {
        "Workflow run completed" => "워크플로우 완료",
        "Workflow run stopped" => "워크플로우 중지됨",
        "Workflow run skipped" => "워크플로우 건너뜀",
        "Workflow run cancelled" => "워크플로우 취소됨",
        "Workflow run needs a decision" => "워크플로우 결정 필요",
        "Workflow run paused" => "워크플로우 일시 중지",
        _ => return None,
    })
}

/// The status an answer shows when it did not complete, as upstream's
/// `AssistantStatusBadge` does. A status this client does not know shows
/// nothing.
fn unfinished(status: TurnItemStatus, locale: Locale) -> Option<&'static str> {
    let (english, korean) = match status {
        TurnItemStatus::Completed | TurnItemStatus::Unknown => return None,
        TurnItemStatus::Idle => ("idle", "유휴"),
        TurnItemStatus::Pending => ("pending", "대기 중"),
        TurnItemStatus::Running => ("running", "실행 중"),
        TurnItemStatus::Waiting => ("waiting", "기다리는 중"),
        TurnItemStatus::Failed => ("failed", "실패"),
        TurnItemStatus::Cancelled => ("cancelled", "취소됨"),
        TurnItemStatus::Interrupted => ("interrupted", "중단됨"),
    };
    Some(match locale {
        Locale::English => english,
        Locale::Korean => korean,
    })
}

/// The entries of the conversation in display order. `fetched` holds items
/// fetched whole, whose details replace what the stream sent. Paths under
/// `root`, the thread's folder, show relative to it. tern's own labels are in
/// `locale`.
pub fn entries<'a>(
    rows: &'a [ProjectedTurnItem],
    fetched: &'a HashMap<TurnItemId, TurnItem>,
    root: Option<&str>,
    locale: Locale,
) -> Vec<Entry<'a>> {
    let mut entries: Vec<Entry<'_>> = Vec::new();
    for row in rows {
        let item = &row.item;
        let entry = match &item.content {
            TurnItemContent::Checkpoint => continue,
            // Input queued behind a run joins the conversation once it is delivered.
            TurnItemContent::UserMessage {
                input_intent: UserMessageInputIntent::QueuedTurn,
                ..
            } if item.status == TurnItemStatus::Pending => continue,
            TurnItemContent::UserMessage {
                message_id,
                text,
                input_intent,
                attachments,
                context,
                scheduled_task_id,
                sender_thread_id,
                linked_sender,
                created_by,
                creation_source,
            } => {
                let (text, attribution) = user_message::presentation(
                    text,
                    &message_id.0,
                    created_by.as_deref(),
                    creation_source.as_deref(),
                    scheduled_task_id.is_some(),
                );
                let sender =
                    user_message::sender(linked_sender.as_ref(), sender_thread_id.as_ref());
                let steer = match input_intent {
                    UserMessageInputIntent::Steer => Some(false),
                    UserMessageInputIntent::PromotedQueuedToSteer => Some(true),
                    _ => None,
                }
                .map(|promoted| SteerMark {
                    promoted,
                    unread: item.status == TurnItemStatus::Pending,
                });
                Entry::Message(Message {
                    id: &item.id,
                    author: Author::User,
                    text,
                    attribution,
                    sender: sender
                        .filter(|_| attribution == Some(user_message::Attribution::Agent)),
                    steer,
                    streaming: false,
                    attachments: attachments
                        .iter()
                        .filter_map(SentAttachment::from_value)
                        .collect(),
                    context: context
                        .as_ref()
                        .map(|context| context.records.as_slice())
                        .unwrap_or_default(),
                    fork: None,
                    unfinished: None,
                    updated_at: item.updated_at.as_deref(),
                    scheduled_task: scheduled_task_id.as_ref(),
                    started_at: item.started_at.as_deref(),
                    run: item.run_id.as_ref(),
                })
            }
            TurnItemContent::AssistantMessage {
                text, streaming, ..
            } => Entry::Message(Message {
                id: &item.id,
                author: Author::Assistant,
                text,
                attribution: None,
                sender: None,
                steer: None,
                streaming: *streaming,
                attachments: Vec::new(),
                context: &[],
                // As `canForkProjectedAssistantItem` in
                // `upstream/packages/client-runtime/src/state/threadWorkflows.ts`,
                // short of provider capabilities, which tern does not follow:
                // the server refuses a fork its provider cannot make.
                fork: item
                    .run_id
                    .as_ref()
                    .filter(|_| item.status == TurnItemStatus::Completed && !*streaming)
                    .map(|run| (&row.source_thread_id, run)),
                unfinished: unfinished(item.status, locale),
                updated_at: item.updated_at.as_deref(),
                scheduled_task: None,
                started_at: item.started_at.as_deref(),
                run: item.run_id.as_ref(),
            }),
            TurnItemContent::ProposedPlan { markdown } => Entry::Plan {
                id: &item.id,
                markdown,
            },
            TurnItemContent::DynamicTool {
                tool_name, output, ..
            } if item.status == TurnItemStatus::Completed
                && let Some(page) =
                    tool_output::html_page(tool_name.as_deref(), output.as_ref()) =>
            {
                Entry::Page {
                    id: &item.id,
                    run: item.run_id.as_ref(),
                    page,
                }
            }
            _ => {
                let work = work(item, fetched.get(&item.id), root, locale);
                match entries.last_mut() {
                    // Steps of one run go together. A step that stands
                    // alone, such as an error, starts and ends a group.
                    Some(Entry::Work(group))
                        if !work.alone
                            && group
                                .last()
                                .is_some_and(|last| !last.alone && last.run == work.run) =>
                    {
                        group.push(work)
                    }
                    _ => entries.push(Entry::Work(vec![work])),
                }
                continue;
            }
        };
        entries.push(entry);
    }
    entries
}

fn status(item: &TurnItem) -> WorkStatus {
    match item.status {
        TurnItemStatus::Pending | TurnItemStatus::Running | TurnItemStatus::Waiting => {
            WorkStatus::InProgress
        }
        TurnItemStatus::Completed => WorkStatus::Completed,
        TurnItemStatus::Idle => WorkStatus::Idle,
        TurnItemStatus::Failed => WorkStatus::Failed,
        TurnItemStatus::Cancelled | TurnItemStatus::Interrupted
            if item.tool_non_execution_kind.as_deref() == Some("declined") =>
        {
            WorkStatus::Declined
        }
        TurnItemStatus::Cancelled | TurnItemStatus::Interrupted | TurnItemStatus::Unknown => {
            WorkStatus::Stopped
        }
    }
}

/// Whether the stream left out a body of the item that fetching it brings.
fn needs_fetch(item: &TurnItem) -> bool {
    let finished = matches!(
        item.status,
        TurnItemStatus::Completed | TurnItemStatus::Failed
    );
    finished
        && match &item.content {
            TurnItemContent::CommandExecution { output_omitted, .. } => {
                *output_omitted == Some(true)
            }
            TurnItemContent::FileChange { diff_str, .. } => diff_str.is_none(),
            TurnItemContent::DynamicTool {
                input,
                output_omitted,
                ..
            } => {
                *output_omitted == Some(true)
                    || input.as_ref().is_some_and(tool_output::is_summarized)
            }
            _ => false,
        }
}

fn work<'a>(
    item: &'a TurnItem,
    fetched: Option<&'a TurnItem>,
    root: Option<&str>,
    locale: Locale,
) -> Work<'a> {
    // The label and status follow the stream. The body comes from the fetched
    // item, which holds what the stream left out.
    let body = fetched.unwrap_or(item);
    let detail = match &body.content {
        TurnItemContent::CommandExecution { input, output, .. } => Some(Detail::Command {
            input,
            // A trailing newline would only draw an empty line.
            output: output
                .as_deref()
                .map(str::trim_end)
                .filter(|output| !output.is_empty()),
        }),
        TurnItemContent::FileChange { diff_str, .. } => diff_str.as_deref().map(Detail::Diff),
        TurnItemContent::DynamicTool {
            tool_name,
            input,
            output,
            ..
        } => match skill_invocation(tool_name.as_deref(), input.as_ref()) {
            // A skill shows what it was asked, as upstream shows it.
            Some((_, args)) => args.map(|args| Detail::Tool {
                input: ToolInput::None,
                output: Some(args.to_owned()),
                app: false,
            }),
            None => {
                let (input, output, app) = (
                    tool_output::input(input.as_ref()),
                    // A trailing newline would only draw an empty line.
                    tool_output::output(output.as_ref()).map(|text| text.trim_end().to_owned()),
                    tool_output::mcp_app(tool_name.as_deref(), output.as_ref()).is_some(),
                );
                (input != ToolInput::None || output.is_some() || app).then_some(Detail::Tool {
                    input,
                    output,
                    app,
                })
            }
        },
        TurnItemContent::FileSearch {
            pattern, results, ..
        } => match results.as_deref() {
            Some(results) if !results.is_empty() => Some(Detail::Lines(
                results
                    .iter()
                    .map(|result| match (&result.line, &result.preview) {
                        (Some(line), Some(preview)) => {
                            format!("{}:{line}  {}", result.file_name, preview.trim())
                        }
                        (Some(line), None) => format!("{}:{line}", result.file_name),
                        _ => result.file_name.clone(),
                    })
                    .collect::<Vec<_>>()
                    .join("\n"),
            )),
            _ => pattern.as_deref().map(Detail::Code),
        },
        TurnItemContent::WebSearch { results, .. } => results
            .as_deref()
            .filter(|results| !results.is_empty())
            .map(|results| {
                Detail::Lines(
                    results
                        .iter()
                        .filter_map(|result| match (&result.title, &result.url) {
                            (Some(title), Some(url)) => Some(format!("{title}  {url}")),
                            (Some(text), None) | (None, Some(text)) => Some(text.clone()),
                            (None, None) => None,
                        })
                        .collect::<Vec<_>>()
                        .join("\n"),
                )
            }),
        _ => None,
    };
    let title = item
        .title
        .as_deref()
        .map(str::trim)
        .filter(|title| !title.is_empty());
    let named = |fallback: String| title.map_or(fallback, str::to_owned);
    let korean = locale == Locale::Korean;
    let say =
        |english: &str, korean_text: &str| if korean { korean_text } else { english }.to_owned();
    let status = status(item);
    let action = action(item);
    let files = files(&body.content, action);
    let shown = |path: &str| relative(path, root);
    let (label, detail, tone) = match &item.content {
        TurnItemContent::Reasoning { text } => {
            let label = if text.trim().is_empty() {
                named(match status {
                    WorkStatus::InProgress => say("Thinking", "생각 중"),
                    _ => say("Thought", "생각"),
                })
            } else {
                // The thought itself, on one line, as upstream shows it.
                work_log::one_line(text)
            };
            (
                label,
                (!text.is_empty()).then_some(Detail::Text(text)),
                Tone::Thinking,
            )
        }
        // The command itself, as upstream shows it, past the shell around it.
        TurnItemContent::CommandExecution { input, .. } => {
            let command = work_log::display_command(input);
            let label = if command.is_empty() {
                match status {
                    WorkStatus::InProgress => say("Running command", "명령 실행 중"),
                    WorkStatus::Failed => say("Failed command", "명령 실패"),
                    WorkStatus::Declined => say("Declined command", "명령 거부됨"),
                    WorkStatus::Stopped => say("Stopped command", "명령 중지됨"),
                    WorkStatus::Completed | WorkStatus::Idle => say("Ran command", "명령 실행함"),
                }
            } else {
                command
            };
            (label, detail, Tone::Tool)
        }
        // The file it changed, as upstream names it beside its icon.
        TurnItemContent::FileChange { .. } => {
            let label = match files.as_slice() {
                [] => named(say("Changed files", "파일 변경함")),
                [one] => shown(one),
                [first, rest @ ..] if korean => format!("{} 외 {}개", shown(first), rest.len()),
                [first, rest @ ..] => format!("{} +{} more", shown(first), rest.len()),
            };
            (label, detail, Tone::Tool)
        }
        TurnItemContent::FileSearch { pattern, .. } => {
            let label = match pattern.as_deref().map(str::trim) {
                Some(pattern) if !pattern.is_empty() => searched(Some(pattern), None, None, locale),
                _ => named(say("Searched files", "파일 검색함")),
            };
            (label, detail, Tone::Tool)
        }
        TurnItemContent::WebSearch { patterns, .. } => {
            // What it searched for follows the label.
            let label = match patterns.as_deref() {
                Some(patterns) if !patterns.is_empty() => {
                    format!(
                        "{}: {}",
                        say("Searched the web", "웹 검색"),
                        patterns.join(", ")
                    )
                }
                _ => named(say("Searched the web", "웹 검색")),
            };
            (label, detail, Tone::Tool)
        }
        TurnItemContent::DynamicTool {
            tool_name, input, ..
        } => {
            let name = tool_name
                .as_deref()
                .map(str::trim)
                .filter(|name| !name.is_empty());
            // tern's own tool reads as what it did, whatever the agent
            // titled it, since some title it with the server's name.
            let own = name.and_then(own_tools::tool);
            let label = match (
                skill_invocation(name, input.as_ref()),
                name.and_then(crate::mcp::tool),
            ) {
                _ if own.is_some() => own_tools::label(own.unwrap_or_default(), korean),
                (Some((skill, _)), _) if korean => format!("스킬: {skill}"),
                (Some((skill, _)), _) => format!("Skill: {skill}"),
                (None, Some(mcp)) => named(mcp.tool.to_owned()),
                (None, None) => match (action, files.as_slice()) {
                    (Action::Read, [first, rest @ ..]) => match (rest.len(), korean) {
                        (0, true) => format!("{} 읽음", shown(first)),
                        (0, false) => format!("Read {}", shown(first)),
                        (more, true) => format!("{} 읽음 외 {more}개", shown(first)),
                        (more, false) => format!("Read {} +{more} more", shown(first)),
                    },
                    (Action::Read, []) => named(say("Read file", "파일 읽음")),
                    (Action::CodeSearch, _) => {
                        let field = |keys: &[&str]| input_field(input.as_ref(), keys);
                        let target = field(&SEARCH_TARGET_KEYS).map(shown);
                        let query = field(&SEARCH_QUERY_KEYS);
                        let glob = field(&SEARCH_GLOB_KEYS);
                        if query.is_none() && glob.is_none() && target.is_none() {
                            named(
                                name.map_or_else(
                                    || say("Searched code", "코드 검색함"),
                                    str::to_owned,
                                ),
                            )
                        } else {
                            searched(query, glob, target.as_deref(), locale)
                        }
                    }
                    (Action::Subagent, _) => title
                        .or_else(|| input_field(input.as_ref(), &["description", "prompt"]))
                        .map_or_else(|| say("Subagent", "서브에이전트"), str::to_owned),
                    _ => named(name.map_or_else(|| say("Tool call", "도구 호출"), str::to_owned)),
                },
            };
            (label, detail, Tone::Tool)
        }
        TurnItemContent::TodoList { steps } => {
            let done = steps
                .iter()
                .filter(|step| step.status == PlanStepStatus::Completed)
                .count();
            let current = steps
                .iter()
                .find(|step| step.status == PlanStepStatus::Running)
                .or_else(|| {
                    steps
                        .iter()
                        .find(|step| step.status == PlanStepStatus::Pending)
                });
            let tasks = if korean { "작업" } else { "Tasks" };
            let label = match current {
                Some(current) => format!("{tasks} {done}/{}: {}", steps.len(), current.text),
                None => format!("{tasks} {done}/{}", steps.len()),
            };
            // Opened, the list shows every task with its state, as
            // upstream's task row opens on them.
            let list = steps
                .iter()
                .map(|step| {
                    let mark = match step.status {
                        PlanStepStatus::Completed => "✓",
                        PlanStepStatus::Running => "◐",
                        PlanStepStatus::Pending | PlanStepStatus::Unknown => "○",
                    };
                    format!("{mark} {}", step.text)
                })
                .collect::<Vec<_>>()
                .join("\n");
            (
                label,
                (!steps.is_empty()).then_some(Detail::Lines(list)),
                Tone::Info,
            )
        }
        TurnItemContent::SystemNotice { message, level, .. } => (
            notice_text(message, locale),
            None,
            match level {
                Some(NoticeLevel::Info) => Tone::Info,
                _ => Tone::Warning,
            },
        ),
        TurnItemContent::Error { failure } if is_folder_missing(failure) => (
            say("Project folder not found", "프로젝트 폴더를 찾을 수 없어요").to_owned(),
            Some(Detail::Text(&failure.message)),
            Tone::Error,
        ),
        TurnItemContent::Error { failure } => (
            title.map_or_else(
                || {
                    if failure.class == "usage_limit" {
                        say("Usage limit reached", "한도 도달")
                    } else {
                        say("Provider error", "에이전트 오류")
                    }
                },
                str::to_owned,
            ),
            Some(Detail::Text(&failure.message)),
            Tone::Error,
        ),
        TurnItemContent::Notification { summary } => {
            (notification_text(summary, locale), None, Tone::Info)
        }
        TurnItemContent::Compaction { summary, .. } => (
            named(say("Compacted context", "컨텍스트 압축")),
            summary.as_deref().map(Detail::Text),
            Tone::Info,
        ),
        TurnItemContent::ThreadCreated => (
            named(say("Created thread", "스레드 생성")),
            None,
            Tone::Tool,
        ),
        TurnItemContent::ApprovalRequest {
            tool_name, prompt, ..
        } => {
            let own = tool_name
                .as_deref()
                .and_then(|tool| own_tools::approval(tool, korean));
            (
                named(say("Approval requested", "승인 요청")),
                own.map(Detail::Text)
                    .or_else(|| prompt.as_deref().map(Detail::Code)),
                Tone::Tool,
            )
        }
        TurnItemContent::UserInputRequest { .. } => {
            (named(say("Input requested", "입력 요청")), None, Tone::Tool)
        }
        _ => (named(say("Step", "단계")), None, Tone::Info),
    };
    let server = match &item.content {
        TurnItemContent::DynamicTool {
            tool_name: Some(name),
            ..
        } if own_tools::tool(name).is_some() => Some(own_tools::SERVER),
        TurnItemContent::ApprovalRequest {
            tool_name: Some(name),
            ..
        } if own_tools::approval(name, korean).is_some() => Some(own_tools::SERVER),
        TurnItemContent::DynamicTool {
            tool_name: Some(name),
            input,
            ..
        } if title.is_none() && skill_invocation(Some(name), input.as_ref()).is_none() => {
            crate::mcp::tool(name).map(|mcp| mcp.server)
        }
        _ => None,
    };
    let sign_in = match (&item.content, &item.provider_thread_id) {
        (
            TurnItemContent::SystemNotice {
                mcp_sign_in: Some(notice),
                ..
            },
            Some(provider_thread),
        ) => Some(SignInNotice {
            thread: &item.thread_id,
            provider_thread,
            server: &notice.server,
            at: item.updated_at.as_deref(),
        }),
        _ => None,
    };
    let startup = match &item.content {
        TurnItemContent::SystemNotice {
            mcp_startup: Some(notice),
            ..
        } if notice.failure != McpStartupFailure::Unknown => Some(notice),
        _ => None,
    };
    let failed = matches!(status, WorkStatus::Failed | WorkStatus::Declined)
        || tone == Tone::Error
        || match &body.content {
            // The exit code outranks what the output says, as upstream reads it.
            TurnItemContent::CommandExecution {
                exit_code: Some(code),
                ..
            } => *code != 0,
            TurnItemContent::DynamicTool {
                output: Some(output),
                ..
            } => output.get("isError").and_then(serde_json::Value::as_bool) == Some(true),
            _ => false,
        };
    let image = match &body.content {
        TurnItemContent::DynamicTool {
            viewed_image_path: Some(path),
            ..
        } => Some(path.trim()).filter(|path| is_image(path)),
        _ if action == Action::Read => files.first().copied().filter(|path| is_image(path)),
        _ => None,
    };
    let alone = matches!(
        item.content,
        TurnItemContent::TodoList { .. }
            | TurnItemContent::SystemNotice { .. }
            | TurnItemContent::Error { .. }
            | TurnItemContent::Notification { .. }
            | TurnItemContent::Compaction { .. }
            | TurnItemContent::Other
    );
    Work {
        id: &item.id,
        label,
        detail,
        fetch: fetched.is_none() && needs_fetch(item),
        status,
        tone,
        server,
        sign_in,
        startup,
        action,
        files,
        image,
        failed,
        usage_limit: matches!(
            &item.content,
            TurnItemContent::Error { failure } if failure.class == "usage_limit"
        ),
        folder_missing: matches!(
            &item.content,
            TurnItemContent::Error { failure } if is_folder_missing(failure)
        ),
        alone,
        notice: matches!(item.content, TurnItemContent::SystemNotice { .. }),
        starts_response: matches!(item.content, TurnItemContent::Notification { .. }),
        run: item.run_id.as_ref(),
        updated_at: item.updated_at.as_deref(),
    }
}

/// Whether a run could not start because the project's folder is not there.
fn is_folder_missing(failure: &ProviderFailure) -> bool {
    failure.code.as_deref() == Some(PROJECT_FOLDER_MISSING)
}

/// What kind of step `item` is, as upstream's `toolGroupAction` sorts it.
fn action(item: &TurnItem) -> Action {
    match &item.content {
        TurnItemContent::Reasoning { .. } => Action::Thinking,
        TurnItemContent::CommandExecution { .. } => Action::Command,
        TurnItemContent::FileChange { .. } => Action::Edit,
        TurnItemContent::FileSearch { .. } => Action::CodeSearch,
        TurnItemContent::WebSearch { .. }
            if item
                .title
                .as_deref()
                .is_some_and(|title| title.to_lowercase().contains("grep")) =>
        {
            Action::CodeSearch
        }
        TurnItemContent::WebSearch { .. } => Action::WebSearch,
        TurnItemContent::DynamicTool {
            tool_name,
            viewed_image_path,
            input,
            ..
        } => {
            let name = tool_name.as_deref().map(str::trim).unwrap_or_default();
            if viewed_image_path.is_some() {
                return Action::Read;
            }
            if crate::mcp::tool(name).is_some() || own_tools::tool(name).is_some() {
                return Action::Mcp;
            }
            if skill_invocation(Some(name), input.as_ref()).is_some() {
                return Action::Tool;
            }
            // A name made of parts, such as `server.tool`, is not one of the
            // agent's own tools.
            if name.contains("__") || name.contains(['.', '/']) {
                return Action::Tool;
            }
            let token: String = name
                .chars()
                .filter(|c| !matches!(c, '_' | '-' | ' '))
                .flat_map(char::to_lowercase)
                .collect();
            match token.as_str() {
                "read" | "readfile" | "view" | "viewimage" => Action::Read,
                "grep" | "glob" | "ls" | "find" | "rg" | "search" | "codesearch" => {
                    Action::CodeSearch
                }
                "bash" | "shell" | "terminal" | "exec" | "execcommand" => Action::Command,
                "task" | "agent" | "subagent" | "spawnagent" => Action::Subagent,
                "write" | "edit" | "multiedit" | "notebookedit" | "applypatch" => Action::Edit,
                "webfetch" | "websearch" | "fetch" => Action::WebSearch,
                _ => Action::Tool,
            }
        }
        TurnItemContent::ThreadCreated => Action::ThreadCreate,
        TurnItemContent::ApprovalRequest { .. } | TurnItemContent::UserInputRequest { .. } => {
            Action::Approval
        }
        _ => Action::Update,
    }
}

/// The input fields a tool names a file in, as upstream's `PATH_KEYS`.
const PATH_KEYS: [&str; 6] = [
    "path",
    "filePath",
    "file_path",
    "relativePath",
    "filename",
    "fileName",
];
const SEARCH_QUERY_KEYS: [&str; 6] = ["pattern", "query", "searchTerm", "regex", "grep", "needle"];
const SEARCH_GLOB_KEYS: [&str; 6] = [
    "glob",
    "globPattern",
    "glob_pattern",
    "include",
    "filePattern",
    "file_pattern",
];
const SEARCH_TARGET_KEYS: [&str; 6] = [
    "path",
    "target_directory",
    "targetDirectory",
    "directory",
    "cwd",
    "root",
];

/// The files a step read or changed.
fn files(content: &TurnItemContent, action: Action) -> Vec<&str> {
    let mut files: Vec<&str> = match content {
        TurnItemContent::FileChange {
            file_name, changes, ..
        } => match changes.as_deref() {
            Some(changes) if !changes.is_empty() => {
                changes.iter().map(|change| change.path.as_str()).collect()
            }
            _ => vec![file_name.as_str()],
        },
        TurnItemContent::DynamicTool { input, .. }
            if matches!(action, Action::Read | Action::Edit) =>
        {
            let input = input.as_ref();
            let nested = input.and_then(|input| input.get("input"));
            [input, nested]
                .into_iter()
                .flatten()
                .flat_map(|record| {
                    PATH_KEYS
                        .iter()
                        .filter_map(|key| record.get(*key)?.as_str())
                })
                .map(str::trim)
                .filter(|path| !path.is_empty())
                .collect()
        }
        _ => Vec::new(),
    };
    let mut seen = std::collections::HashSet::new();
    files.retain(|path| seen.insert(*path));
    files.truncate(8);
    files
}

/// The first of `keys` that `input` holds as text.
fn input_field<'a>(input: Option<&'a serde_json::Value>, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|key| {
        input?
            .get(*key)?
            .as_str()
            .map(str::trim)
            .filter(|value| !value.is_empty())
    })
}

/// A search's label, as upstream's `formatSearchToolLabel`.
fn searched(
    query: Option<&str>,
    glob: Option<&str>,
    target: Option<&str>,
    locale: Locale,
) -> String {
    let korean = locale == Locale::Korean;
    match (query, glob, target) {
        (Some(query), _, Some(target)) if korean => format!("{target}에서 {query} 검색함"),
        (Some(query), _, Some(target)) => format!("Searched {query} in {target}"),
        (None, Some(glob), Some(target)) if korean => {
            format!("{target}에서 파일 {glob} 검색함")
        }
        (None, Some(glob), Some(target)) => format!("Searched files {glob} in {target}"),
        (None, Some(glob), None) if korean => format!("파일 {glob} 검색함"),
        (None, Some(glob), None) => format!("Searched files {glob}"),
        (Some(query), _, None) if korean => format!("{query} 검색함"),
        (Some(query), _, None) => format!("Searched {query}"),
        (None, None, Some(target)) if korean => format!("{target}에서 검색함"),
        (None, None, Some(target)) => format!("Searched in {target}"),
        (None, None, None) if korean => "파일 검색함".to_owned(),
        (None, None, None) => "Searched files".to_owned(),
    }
}

/// `path` relative to `root` when it lies under it, unless that is the whole
/// disk.
fn relative(path: &str, root: Option<&str>) -> String {
    root.filter(|root| paths::name(root).is_some())
        .and_then(|root| paths::relative(path, root))
        .unwrap_or_else(|| path.to_owned())
}

/// Whether `path` names an image the conversation can show.
pub fn is_image(path: &str) -> bool {
    let lower = path.to_lowercase();
    !path.contains(['\n', '\r'])
        && [".png", ".jpg", ".jpeg", ".gif", ".webp", ".bmp"]
            .iter()
            .any(|extension| lower.ends_with(extension))
}

/// The skill Claude's `Skill` tool ran, and what it was asked, as
/// upstream's `claudeSkillInvocation` reads them.
fn skill_invocation<'a>(
    tool_name: Option<&str>,
    input: Option<&'a serde_json::Value>,
) -> Option<(&'a str, Option<&'a str>)> {
    if tool_name != Some("Skill") {
        return None;
    }
    let field = |key: &str| {
        input?
            .get(key)?
            .as_str()
            .map(str::trim)
            .filter(|text| !text.is_empty())
    };
    Some((field("skill")?, field("args")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Thread;
    use tern_protocol::ids::{MessageId, RunId, ThreadId};
    use tern_protocol::rpc::{ServerMessage, decode_frame};
    use tern_protocol::thread::{FileChangeDetail, PlanStep, ThreadStreamItem, TurnItemVisibility};

    /// The recorded `showcase` turn after it ended: thinking, a plan, a file
    /// read, text, an approved file change, a command, and the answer.
    fn recorded_thread() -> Thread {
        let mut thread = Thread::default();
        include_str!("../../protocol/tests/fixtures/thread-stream.jsonl")
            .lines()
            .flat_map(|frame| decode_frame(frame).unwrap())
            .flat_map(|message| match message {
                ServerMessage::Chunk { values, .. } => values,
                other => panic!("expected only chunks, got {other:?}"),
            })
            .map(|value| serde_json::from_value::<ThreadStreamItem>(value).unwrap())
            .for_each(|item| {
                thread.apply(item);
            });
        thread
    }

    /// No item fetched whole. Leaked, so steps borrowed from it live as long as
    /// any test needs.
    fn none() -> &'static HashMap<TurnItemId, TurnItem> {
        Box::leak(Box::default())
    }

    fn row(content: TurnItemContent) -> ProjectedTurnItem {
        let thread = recorded_thread();
        let mut item = thread.projection.unwrap().turn_items[0].clone();
        item.content = content;
        item.title = None;
        item.status = TurnItemStatus::Completed;
        ProjectedTurnItem {
            position: 0,
            visibility: TurnItemVisibility::Local,
            source_thread_id: item.thread_id.clone(),
            source_item_id: item.id.clone(),
            item,
        }
    }

    fn fork_of(row: &ProjectedTurnItem) -> Option<(&ThreadId, &RunId)> {
        match entries(std::slice::from_ref(row), none(), None, Locale::English).as_slice() {
            [Entry::Message(message)] => message.fork,
            other => panic!("expected one message, got {other:?}"),
        }
    }

    #[test]
    fn a_finished_answer_forks_from_its_run_in_its_own_thread() {
        let mut answer = row(TurnItemContent::AssistantMessage {
            message_id: MessageId("m".into()),
            text: "done".into(),
            streaming: false,
        });
        answer.source_thread_id = ThreadId("parent".into());
        let run = answer.item.run_id.clone().expect("a run");
        assert_eq!(fork_of(&answer), Some((&ThreadId("parent".into()), &run)));
    }

    #[test]
    fn only_a_finished_answer_in_a_run_forks() {
        let answer = || {
            row(TurnItemContent::AssistantMessage {
                message_id: MessageId("m".into()),
                text: "done".into(),
                streaming: false,
            })
        };
        let mut streaming = row(TurnItemContent::AssistantMessage {
            message_id: MessageId("m".into()),
            text: "do".into(),
            streaming: true,
        });
        streaming.item.status = TurnItemStatus::Running;
        assert_eq!(fork_of(&streaming), None);
        let mut failed = answer();
        failed.item.status = TurnItemStatus::Failed;
        assert_eq!(fork_of(&failed), None);
        let mut outside_a_run = answer();
        outside_a_run.item.run_id = None;
        assert_eq!(fork_of(&outside_a_run), None);
        let user = row(TurnItemContent::UserMessage {
            message_id: MessageId("u".into()),
            text: "hi".into(),
            input_intent: UserMessageInputIntent::TurnStart,
            attachments: Vec::new(),
            context: None,
            scheduled_task_id: None,
            sender_thread_id: None,
            linked_sender: None,
            created_by: None,
            creation_source: None,
        });
        assert_eq!(fork_of(&user), None);
    }

    #[test]
    fn a_message_another_agent_sent_names_its_thread_and_a_steer_carries_its_mark() {
        let from = |created_by: &str, intent| {
            row(TurnItemContent::UserMessage {
                message_id: MessageId("u".into()),
                text: "hi".into(),
                input_intent: intent,
                attachments: Vec::new(),
                context: None,
                scheduled_task_id: None,
                sender_thread_id: Some(ThreadId("sender".into())),
                linked_sender: None,
                created_by: Some(created_by.into()),
                creation_source: Some("web".into()),
            })
        };
        let message = |row: &ProjectedTurnItem| match entries(
            std::slice::from_ref(row),
            none(),
            None,
            Locale::English,
        )
        .into_iter()
        .next()
        {
            Some(Entry::Message(message)) => (
                message.attribution,
                message.sender.map(|sender| sender.thread.0.clone()),
                message.steer,
            ),
            other => panic!("expected a message, got {other:?}"),
        };
        let agent = from("agent", UserMessageInputIntent::TurnStart);
        assert_eq!(
            message(&agent),
            (
                Some(user_message::Attribution::Agent),
                Some("sender".to_owned()),
                None
            )
        );
        // The user's own message names no sender, whatever it carries.
        let own = from("user", UserMessageInputIntent::Steer);
        let (attribution, sender, steer) = message(&own);
        assert_eq!((attribution, sender), (None, None));
        assert_eq!(steer.map(|steer| steer.promoted), Some(false));
    }

    fn only_work(rows: &[ProjectedTurnItem]) -> Work<'_> {
        match entries(rows, none(), None, Locale::English).as_slice() {
            [Entry::Work(group)] if group.len() == 1 => group[0].clone(),
            other => panic!("expected one step, got {other:?}"),
        }
    }

    #[test]
    fn groups_the_steps_between_messages() {
        let thread = recorded_thread();
        let shape: Vec<String> = thread
            .timeline()
            .iter()
            .map(|entry| match entry {
                Entry::Message(message) => format!("{:?}", message.author),
                Entry::Plan { .. } => "Plan".into(),
                Entry::Page { .. } => "Page".into(),
                Entry::Work(group) => format!("Work({})", group.len()),
            })
            .collect();
        // Thinking, the task list and the file read come before the first
        // text. The task list stands alone, as upstream shows it. The
        // approval, the file change and the command come after the text.
        assert_eq!(
            shape,
            [
                "User",
                "Work(1)",
                "Work(1)",
                "Work(1)",
                "Assistant",
                "Work(3)",
                "Assistant"
            ]
        );
    }

    #[test]
    fn labels_the_recorded_steps() {
        let thread = recorded_thread();
        let timeline = thread.timeline();
        let first: Vec<&Work<'_>> = timeline[1..4]
            .iter()
            .flat_map(|entry| match entry {
                Entry::Work(steps) => steps.iter(),
                other => panic!("expected work, got {other:?}"),
            })
            .collect();
        assert_eq!(first[0].tone, Tone::Thinking);
        assert!(matches!(first[0].detail, Some(Detail::Text(_))));
        assert!(
            first[1].label.starts_with("Tasks 3/3"),
            "{}",
            first[1].label
        );
        assert!(first[2].label.starts_with("Read "), "{}", first[2].label);
        assert!(
            first
                .iter()
                .all(|work| work.status == WorkStatus::Completed)
        );
    }

    #[test]
    fn a_running_task_list_names_the_current_task() {
        let step = |text: &str, status| PlanStep {
            text: text.into(),
            status,
        };
        let rows = [row(TurnItemContent::TodoList {
            steps: vec![
                step("Read", PlanStepStatus::Completed),
                step("Edit", PlanStepStatus::Pending),
                step("Test", PlanStepStatus::Running),
            ],
        })];
        assert_eq!(only_work(&rows).label, "Tasks 1/3: Test");
        assert_eq!(
            only_work(&rows).detail,
            Some(Detail::Lines("✓ Read\n○ Edit\n◐ Test".into()))
        );
    }

    #[test]
    fn a_change_to_several_files_counts_them() {
        let change = |path: &str| FileChangeDetail { path: path.into() };
        let rows = [row(TurnItemContent::FileChange {
            file_name: "a.rs".into(),
            changes: Some(vec![change("a.rs"), change("b.rs")]),
            diff_str: None,
        })];
        // The first file names the change, as upstream shows it beside its icon.
        assert_eq!(only_work(&rows).label, "a.rs +1 more");
        assert_eq!(only_work(&rows).files, ["a.rs", "b.rs"]);

        let rows = [row(TurnItemContent::FileChange {
            file_name: "a.rs".into(),
            changes: None,
            diff_str: None,
        })];
        assert_eq!(only_work(&rows).label, "a.rs");
    }

    #[test]
    fn a_command_shows_what_it_ran_past_its_shell() {
        let command = |input: &str| {
            [row(TurnItemContent::CommandExecution {
                input: input.into(),
                exit_code: None,
                output: None,
                output_omitted: None,
            })]
        };
        let mut rows = command("/bin/zsh -lc 'cargo test -p tern-client'");
        // The provider's title does not hide the command.
        rows[0].item.title = Some("Run tests".into());
        let work = only_work(&rows);
        assert_eq!(work.label, "cargo test -p tern-client");
        assert_eq!(work.action, Action::Command);

        let rows = command("  ");
        assert_eq!(only_work(&rows).label, "Ran command");
        let mut rows = command("");
        rows[0].item.status = TurnItemStatus::Running;
        let work = &entries(&rows, none(), None, Locale::Korean)[0];
        let Entry::Work(steps) = work else {
            panic!("expected work");
        };
        assert_eq!(steps[0].label, "명령 실행 중");
    }

    #[test]
    fn the_providers_title_names_a_tool_it_does_not_know() {
        let mut rows = [tool_call("frobnicate", serde_json::json!({}), None)];
        assert_eq!(only_work(&rows).label, "frobnicate");
        rows[0].item.title = Some("  Frobnicate the widget ".into());
        assert_eq!(only_work(&rows).label, "Frobnicate the widget");
    }

    #[test]
    fn a_read_names_its_file_under_the_folder_and_shows_an_image() {
        let mut rows = [tool_call(
            "Read",
            serde_json::json!({ "file_path": "/work/app/shots/home.png" }),
            None,
        )];
        rows[0].item.title = Some("Read home.png".into());
        let entries = entries(&rows, none(), Some("/work/app/"), Locale::Korean);
        let [Entry::Work(steps)] = entries.as_slice() else {
            panic!("expected one step");
        };
        assert_eq!(steps[0].action, Action::Read);
        assert_eq!(steps[0].label, "shots/home.png 읽음");
        assert_eq!(steps[0].files, ["/work/app/shots/home.png"]);
        assert_eq!(steps[0].image, Some("/work/app/shots/home.png"));
    }

    #[test]
    fn a_tool_names_what_kind_of_step_it_is() {
        let action = |name: &str| only_work(&[tool_call(name, serde_json::json!({}), None)]).action;
        assert_eq!(action("Read"), Action::Read);
        assert_eq!(action("Grep"), Action::CodeSearch);
        assert_eq!(action("Glob"), Action::CodeSearch);
        assert_eq!(action("Bash"), Action::Command);
        assert_eq!(action("Task"), Action::Subagent);
        assert_eq!(action("MultiEdit"), Action::Edit);
        assert_eq!(action("WebFetch"), Action::WebSearch);
        assert_eq!(action("mcp__notion__search"), Action::Mcp);
        assert_eq!(action("TodoWrite"), Action::Tool);
        assert_eq!(action("server.read"), Action::Tool);
    }

    #[test]
    fn a_search_says_what_it_looked_for_and_where() {
        let rows = [tool_call(
            "Grep",
            serde_json::json!({ "pattern": "clamp", "path": "/work/app/src" }),
            None,
        )];
        let entries = entries(&rows, none(), Some("/work/app"), Locale::English);
        let [Entry::Work(steps)] = entries.as_slice() else {
            panic!("expected one step");
        };
        assert_eq!(steps[0].label, "Searched clamp in src");
    }

    #[test]
    fn a_step_fails_on_its_status_or_its_exit_code() {
        let mut rows = [row(TurnItemContent::CommandExecution {
            input: "cargo test".into(),
            exit_code: Some(101),
            output: None,
            output_omitted: None,
        })];
        assert!(only_work(&rows).failed);
        rows[0].item.content = TurnItemContent::CommandExecution {
            input: "cargo test".into(),
            exit_code: Some(0),
            output: None,
            output_omitted: None,
        };
        assert!(!only_work(&rows).failed);
        rows[0].item.status = TurnItemStatus::Failed;
        assert!(only_work(&rows).failed);
        rows[0].item.status = TurnItemStatus::Cancelled;
        rows[0].item.tool_non_execution_kind = Some("declined".into());
        assert!(only_work(&rows).failed);
    }

    #[test]
    fn errors_and_notices_stand_alone_and_runs_do_not_mix() {
        let command = |run: &str| {
            let mut row = row(TurnItemContent::CommandExecution {
                input: "ls".into(),
                exit_code: Some(0),
                output: None,
                output_omitted: None,
            });
            row.item.run_id = Some(RunId(run.into()));
            row
        };
        let notice = row(TurnItemContent::Notification {
            summary: "done".into(),
        });
        let rows = [
            command("a"),
            command("a"),
            notice,
            command("a"),
            command("b"),
        ];
        let sizes: Vec<usize> = entries(&rows, none(), None, Locale::English)
            .iter()
            .map(|entry| match entry {
                Entry::Work(steps) => steps.len(),
                other => panic!("expected work, got {other:?}"),
            })
            .collect();
        assert_eq!(sizes, [2, 1, 1, 1]);
    }

    #[test]
    fn a_declined_tool_is_not_merely_stopped() {
        let mut rows = [row(TurnItemContent::CommandExecution {
            input: "rm -rf /".into(),
            exit_code: None,
            output: None,
            output_omitted: None,
        })];
        rows[0].item.status = TurnItemStatus::Cancelled;
        assert_eq!(only_work(&rows).status, WorkStatus::Stopped);
        rows[0].item.tool_non_execution_kind = Some("declined".into());
        assert_eq!(only_work(&rows).status, WorkStatus::Declined);
    }

    #[test]
    fn a_usage_limit_says_so() {
        let failure = |class: &str| ProviderFailure {
            class: class.into(),
            message: "try later".into(),
            code: None,
        };
        let rows = [row(TurnItemContent::Error {
            failure: failure("usage_limit"),
        })];
        let work = only_work(&rows);
        assert_eq!(work.label, "Usage limit reached");
        assert_eq!(work.tone, Tone::Error);
        assert_eq!(work.detail, Some(Detail::Text("try later")));
        assert!(work.usage_limit);

        let rows = [row(TurnItemContent::Error {
            failure: failure("provider_error"),
        })];
        assert_eq!(only_work(&rows).label, "Provider error");
    }

    #[test]
    fn a_run_that_did_not_find_the_projects_folder_says_so() {
        let failure = |code: Option<&str>| ProviderFailure {
            class: "unknown".into(),
            message: "The project's folder does not exist: /w".into(),
            code: code.map(str::to_owned),
        };
        for (code, missing) in [(Some("project_folder_missing"), true), (None, false)] {
            let mut rows = [row(TurnItemContent::Error {
                failure: failure(code),
            })];
            rows[0].item.title = Some("Turn failed to start".into());
            let work = only_work(&rows);
            assert_eq!(work.folder_missing, missing);
            assert_eq!(work.label == "Project folder not found", missing);
        }
    }

    #[test]
    fn a_web_search_shows_what_it_searched_for() {
        let rows = [row(TurnItemContent::WebSearch {
            patterns: Some(vec!["gpui".into(), "rust".into()]),
            results: None,
        })];
        assert_eq!(only_work(&rows).label, "Searched the web: gpui, rust");
    }

    #[test]
    fn a_finished_commands_output_is_fetched_and_shown() {
        let mut rows = [row(TurnItemContent::CommandExecution {
            input: "ls".into(),
            exit_code: Some(0),
            output: None,
            output_omitted: Some(true),
        })];
        assert!(only_work(&rows).fetch);

        // A running command has no output to fetch yet.
        rows[0].item.status = TurnItemStatus::Running;
        assert!(!only_work(&rows).fetch);
        rows[0].item.status = TurnItemStatus::Completed;

        let mut whole = rows[0].item.clone();
        whole.content = TurnItemContent::CommandExecution {
            input: "ls".into(),
            exit_code: Some(0),
            output: Some("a.rs\n".into()),
            output_omitted: None,
        };
        let fetched = HashMap::from([(whole.id.clone(), whole)]);
        let entries = entries(&rows, &fetched, None, Locale::English);
        let [Entry::Work(group)] = entries.as_slice() else {
            panic!("expected one step");
        };
        assert!(!group[0].fetch);
        assert_eq!(
            group[0].detail,
            Some(Detail::Command {
                input: "ls",
                output: Some("a.rs")
            })
        );
    }

    #[test]
    fn a_file_change_fetches_its_diff() {
        let rows = [row(TurnItemContent::FileChange {
            file_name: "a.rs".into(),
            changes: None,
            diff_str: None,
        })];
        let work = only_work(&rows);
        assert!(work.fetch);
        assert_eq!(work.detail, None);

        let rows = [row(TurnItemContent::FileChange {
            file_name: "a.rs".into(),
            changes: None,
            diff_str: Some("+x".into()),
        })];
        let work = only_work(&rows);
        assert!(!work.fetch);
        assert_eq!(work.detail, Some(Detail::Diff("+x")));
    }

    #[test]
    fn a_tool_call_shows_its_input_and_fetches_its_output() {
        let tool = |output: Option<serde_json::Value>, omitted: Option<bool>| {
            row(TurnItemContent::DynamicTool {
                tool_name: Some("Read".into()),
                viewed_image_path: None,
                input: Some(serde_json::json!({ "path": "a.rs" })),
                output,
                output_omitted: omitted,
            })
        };
        let rows = [tool(None, Some(true))];
        let work = only_work(&rows);
        assert!(work.fetch);
        assert_eq!(
            work.detail,
            Some(Detail::Tool {
                input: ToolInput::Fields(vec![("path".into(), "a.rs".into())]),
                output: None,
                app: false,
            })
        );

        // A string comes out as it is.
        let rows = [tool(Some(serde_json::json!("fn main() {}\n")), None)];
        let Some(Detail::Tool { output, .. }) = only_work(&rows).detail else {
            panic!("expected a tool call");
        };
        assert_eq!(output.as_deref(), Some("fn main() {}"));
    }

    fn tool_call(
        name: &str,
        input: serde_json::Value,
        output: Option<serde_json::Value>,
    ) -> ProjectedTurnItem {
        row(TurnItemContent::DynamicTool {
            tool_name: Some(name.into()),
            viewed_image_path: None,
            input: Some(input),
            output,
            output_omitted: None,
        })
    }

    #[test]
    fn an_mcp_tool_call_names_its_tool_and_server_and_reads_its_text() {
        let rows = [tool_call(
            "mcp__notion__search",
            serde_json::json!({ "query": "roadmap" }),
            Some(serde_json::json!({
                "content": [{ "type": "text", "text": "Found 2 pages" }],
            })),
        )];
        let work = only_work(&rows);
        assert_eq!(work.label, "search");
        assert_eq!(work.server, Some("notion"));
        assert_eq!(
            work.detail,
            Some(Detail::Tool {
                input: ToolInput::Fields(vec![("query".into(), "roadmap".into())]),
                output: Some("Found 2 pages".into()),
                app: false,
            })
        );

        // A provider's title for the step wins, with no server beside it.
        let mut titled = tool_call("mcp__notion__search", serde_json::json!({}), None);
        titled.item.title = Some("Search Notion".into());
        let rows = [titled];
        let work = only_work(&rows);
        assert_eq!((work.label.as_str(), work.server), ("Search Notion", None));
    }

    #[test]
    fn terns_own_tool_reads_as_what_it_did_beside_terns_name() {
        // Claude's name, and the name ACP agents give it with the server
        // titled after it.
        let mut acp = tool_call(
            "tern.tern_thread_launch",
            serde_json::json!({ "title": "Fix the build" }),
            None,
        );
        acp.item.title = Some("tern.tern_thread_launch".into());
        for row in [
            tool_call(
                "mcp__tern__tern_thread_launch",
                serde_json::json!({ "title": "Fix the build" }),
                None,
            ),
            acp,
        ] {
            let rows = [row];
            let work = only_work(&rows);
            assert_eq!(work.label, "Launched a project thread");
            assert_eq!(work.server, Some("tern"));
            assert_eq!(work.action, Action::Mcp);
            let fetched = HashMap::new();
            let Entry::Work(work) = &entries(&rows, &fetched, None, Locale::Korean)[0] else {
                panic!("expected work");
            };
            assert_eq!(work[0].label, "프로젝트 스레드 시작함");
        }
    }

    #[test]
    fn an_approval_of_terns_own_tool_hides_its_wire_name() {
        let sent = "Allow the MCP server to run the tool?";
        for (tool, detail, server) in [
            (
                Some("tern.tern_thread_send"),
                Detail::Text("Send to a thread?"),
                Some("tern"),
            ),
            (Some("notion.search"), Detail::Code(sent), None),
            (None, Detail::Code(sent), None),
        ] {
            let mut row = tool_call("Bash", serde_json::json!({}), None);
            row.item.content = serde_json::from_value(serde_json::json!({
                "type": "approval_request", "requestId": "request-1",
                "requestKind": "mcp-elicitation", "toolName": tool, "prompt": sent,
            }))
            .unwrap();
            let rows = [row];
            let work = only_work(&rows);
            assert_eq!(work.detail, Some(detail), "{tool:?}");
            assert_eq!(work.server, server, "{tool:?}");
        }
    }

    #[test]
    fn a_skill_names_the_skill_and_shows_what_it_was_asked() {
        let rows = [tool_call(
            "Skill",
            serde_json::json!({ "skill": "review", "args": "the last commit" }),
            None,
        )];
        let work = only_work(&rows);
        assert_eq!(work.label, "Skill: review");
        assert_eq!(work.server, None);
        assert_eq!(
            work.detail,
            Some(Detail::Tool {
                input: ToolInput::None,
                output: Some("the last commit".into()),
                app: false,
            })
        );
        let fetched = HashMap::new();
        let Entry::Work(work) = &entries(&rows, &fetched, None, Locale::Korean)[0] else {
            panic!("expected work");
        };
        assert_eq!(work[0].label, "스킬: review");
    }

    #[test]
    fn an_mcp_app_shows_its_result_and_says_it_has_a_view() {
        let rows = [tool_call(
            "mcp__charts__show_chart",
            serde_json::json!({ "series": [1, 2] }),
            Some(serde_json::json!({
                "ternMcpApp": {
                    "attachmentId": "a1",
                    "server": "charts",
                    "tool": "show_chart",
                    "resourceUri": "ui://charts/view.html",
                },
                "result": {
                    "content": [{ "type": "text", "text": "Drew a chart of 2 points" }],
                },
            })),
        )];
        assert_eq!(
            only_work(&rows).detail,
            Some(Detail::Tool {
                input: ToolInput::Fields(vec![("series".into(), "[1,2]".into())]),
                output: Some("Drew a chart of 2 points".into()),
                app: true,
            })
        );
    }

    #[test]
    fn a_waiting_requests_step_leaves_its_group() {
        let notice = |id: &str, message: &str| {
            let mut notice = row(TurnItemContent::SystemNotice {
                message: message.into(),
                level: None,
                mcp_sign_in: None,
                mcp_startup: None,
            });
            notice.item.id = TurnItemId(id.into());
            notice
        };
        let rows = [notice("asked", "Asked"), notice("other", "Other")];
        let entries = entries(&rows, none(), None, Locale::English);
        let hidden = TurnItemId("asked".into());
        let left = without_steps(entries.clone(), &std::collections::HashSet::from([&hidden]));
        let ids: Vec<&str> = left
            .iter()
            .flat_map(|entry| match entry {
                Entry::Work(steps) => steps.iter().map(|step| step.id.0.as_str()).collect(),
                _ => Vec::new(),
            })
            .collect();
        assert_eq!(ids, ["other"]);
        // Nothing to hide leaves the entries as they were.
        assert_eq!(without_steps(entries.clone(), &Default::default()), entries);
    }

    #[test]
    fn a_muted_servers_startup_notice_of_that_kind_is_hidden() {
        use tern_protocol::thread::{McpStartupFailure as Failure, McpStartupNotice};
        let notice = |id: &str, startup: Option<(&str, Failure)>| {
            let mut notice = row(TurnItemContent::SystemNotice {
                message: format!("MCP server {id} failed to start."),
                level: None,
                mcp_sign_in: None,
                mcp_startup: startup.map(|(server, failure)| McpStartupNotice {
                    server: server.into(),
                    failure,
                }),
            });
            notice.item.id = TurnItemId(id.into());
            notice
        };
        let rows = [
            notice("missing", Some(("node_repl", Failure::MissingProgram))),
            notice("sign-in", Some(("node_repl", Failure::SignIn))),
            notice("other-server", Some(("cua_repl", Failure::MissingProgram))),
            // A notice from an older server, which names no server or kind.
            notice("older", None),
        ];
        let shown = |muted: &MutedNotices| -> Vec<String> {
            without_muted(entries(&rows, none(), None, Locale::English), muted)
                .iter()
                .flat_map(|entry| match entry {
                    Entry::Work(steps) => steps.iter().map(|step| step.id.0.clone()).collect(),
                    _ => Vec::new(),
                })
                .collect()
        };
        let mut muted = MutedNotices::default();
        assert!(muted.mute("node_repl", Failure::MissingProgram));
        // The same server failing another way still shows.
        assert_eq!(shown(&muted), ["sign-in", "other-server", "older"]);
        assert!(muted.unmute("node_repl", Failure::MissingProgram));
        assert_eq!(
            shown(&muted),
            ["missing", "sign-in", "other-server", "older"]
        );
    }

    #[test]
    fn the_servers_cancel_notice_reads_in_korean_and_others_stay_as_written() {
        let shut_down =
            "Cancelled because the server shut down before the provider work completed.";
        assert_eq!(
            notice_text(shut_down, Locale::Korean),
            "에이전트가 작업을 마치기 전에 서버가 종료되어 취소됐어요."
        );
        assert_eq!(notice_text(shut_down, Locale::English), shut_down);
        assert_eq!(
            notice_text("Stopped: rate limited", Locale::Korean),
            "Stopped: rate limited"
        );
    }

    #[test]
    fn says_how_a_cut_run_went_on_in_korean_and_leaves_other_summaries() {
        let resumed = "The server restarted and resumed this turn";
        assert_eq!(
            notification_text(resumed, Locale::Korean),
            "서버가 다시 시작되어 작업을 이어서 진행해요."
        );
        assert_eq!(notification_text(resumed, Locale::English), resumed);
        // An upstream server names its product; Korean says the server.
        assert_eq!(
            notification_text(
                "T3 Code restarted and stopped background work",
                Locale::Korean
            ),
            "서버가 다시 시작되어 백그라운드 작업을 멈췄어요."
        );
        assert_eq!(
            notification_text(
                "The agent runtime exited and stopped background work",
                Locale::Korean
            ),
            "에이전트 실행 환경이 종료되어 백그라운드 작업을 멈췄어요."
        );
        assert_eq!(
            notification_text("Command finished", Locale::Korean),
            "Command finished"
        );
        // Only what the server says of a run is known, and its title stays as it is.
        let ended = "Workflow run completed: Fix: the login page";
        assert_eq!(
            notification_text(ended, Locale::Korean),
            "워크플로우 완료: Fix: the login page"
        );
        assert_eq!(notification_text(ended, Locale::English), ended);
        assert_eq!(
            notification_text("Build done: main", Locale::Korean),
            "Build done: main"
        );
    }

    #[test]
    fn a_sign_in_notice_names_what_to_sign_in_to() {
        let mut notice = row(TurnItemContent::SystemNotice {
            message: "notion needs you to sign in".into(),
            level: None,
            mcp_sign_in: Some(tern_protocol::thread::McpSignInNotice {
                server: "notion".into(),
            }),
            mcp_startup: None,
        });
        notice.item.updated_at = Some("2026-12-01T09:00:00Z".into());
        notice.item.provider_thread_id = None;
        // Without the provider thread there is nothing to sign in through.
        let rows = [notice.clone()];
        assert_eq!(only_work(&rows).sign_in, None);

        let provider_thread = tern_protocol::ids::ProviderThreadId("p1".into());
        notice.item.provider_thread_id = Some(provider_thread.clone());
        let rows = [notice];
        let work = only_work(&rows);
        assert_eq!(work.tone, Tone::Warning);
        assert_eq!(
            work.sign_in,
            Some(SignInNotice {
                thread: &rows[0].item.thread_id,
                provider_thread: &provider_thread,
                server: "notion",
                at: Some("2026-12-01T09:00:00Z"),
            })
        );
    }

    #[test]
    fn a_search_lists_what_it_found() {
        use tern_protocol::thread::{FileSearchResult, WebSearchResult};
        let rows = [row(TurnItemContent::FileSearch {
            pattern: Some("clamp".into()),
            results: Some(vec![
                FileSearchResult {
                    file_name: "src/math.ts".into(),
                    line: Some(5),
                    preview: Some("  export function clamp(".into()),
                },
                FileSearchResult {
                    file_name: "README.md".into(),
                    line: None,
                    preview: None,
                },
            ]),
        })];
        assert_eq!(
            only_work(&rows).detail,
            Some(Detail::Lines(
                "src/math.ts:5  export function clamp(\nREADME.md".into()
            ))
        );

        let rows = [row(TurnItemContent::WebSearch {
            patterns: None,
            results: Some(vec![WebSearchResult {
                title: Some("GPUI".into()),
                url: Some("https://gpui.rs".into()),
            }]),
        })];
        assert_eq!(
            only_work(&rows).detail,
            Some(Detail::Lines("GPUI  https://gpui.rs".into()))
        );
    }

    #[test]
    fn checkpoints_are_not_shown() {
        let rows = [row(TurnItemContent::Checkpoint)];
        assert!(entries(&rows, none(), None, Locale::English).is_empty());
    }
}
