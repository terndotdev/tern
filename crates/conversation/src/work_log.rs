//! The conversation as T3 Code lays it out: a finished turn folds its work
//! under one line that says how long it took, and the steps between two
//! messages read as one summary, such as "명령 3개 실행함 및 파일 1개 읽음".
//!
//! Ported from `upstream/packages/client-runtime/src/work-log/presentation.ts`
//! (`summarizeToolGroup`, `toolGroupSummaryKind`) and the parts of
//! `deriveMessagesTimelineRows` and `deriveTurnFolds` in
//! `upstream/apps/web/src/components/chat/MessagesTimeline.logic.ts` that tern
//! draws. The wording is upstream's, in its English and Korean.

use std::collections::{HashMap, HashSet};

use jiff::Timestamp;
use tern_core::paths;
use tern_protocol::ids::{RunId, TurnItemId};
use tern_protocol::thread::{Run, RunStatus};

use crate::thread::{Author, Message};
use crate::timeline::{Detail, Entry, Work, WorkStatus};
use crate::tool_output::HtmlPage;
use tern_l10n::Locale;

mod program;

use program::{Syntax, program};

/// What a step did, which decides how a group counts it and its icon.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Action {
    /// The model's thinking, which a group does not count.
    Thinking,
    Command,
    /// Read a file.
    Read,
    /// Changed files.
    Edit,
    /// Searched the workspace, such as with grep or a glob.
    CodeSearch,
    WebSearch,
    /// Called a tool of an MCP server.
    Mcp,
    /// Started another agent.
    Subagent,
    /// Created a thread.
    ThreadCreate,
    /// Asked the user to approve another step, which the group does not count.
    Approval,
    /// Any other tool.
    Tool,
    /// Something that is not a tool, such as a notice.
    Update,
}

/// What a group's summary row shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Summary {
    pub text: String,
    /// How many of its steps failed.
    pub failed: usize,
    /// The one kind of step it holds, or `None` for a mix, for its icon.
    pub action: Option<Action>,
}

/// One row of the conversation as it is drawn.
#[derive(Debug, Clone, PartialEq)]
pub enum Row<'a> {
    Message(Message<'a>),
    Plan {
        id: &'a TurnItemId,
        markdown: &'a str,
    },
    /// A page the agent shows, which never folds with its turn.
    Page {
        id: &'a TurnItemId,
        page: HtmlPage<'a>,
    },
    /// A finished turn's work, folded under one line: "1분 4초 동안 작업함".
    Turn(Turn<'a>),
    /// Steps taken one after another.
    Work(Group<'a>),
    /// At the top of the turn under way: how long it has worked, counted from
    /// `since`.
    Working {
        since: Option<&'a str>,
    },
}

/// The line a finished turn's work folds under.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Turn<'a> {
    /// Names the turn across updates, for whether it is open.
    pub key: String,
    pub label: String,
    pub open: bool,
    /// The items the fold hides while closed.
    pub hidden: Vec<&'a TurnItemId>,
    /// The last plan among them, which is the turn's answer when the agent
    /// wrote nothing else.
    pub plan: Option<&'a str>,
}

/// Steps between two messages.
#[derive(Debug, Clone, PartialEq)]
pub struct Group<'a> {
    pub steps: Vec<Work<'a>>,
    pub shape: Shape,
    /// Whether its steps show under it. A single step always shows.
    pub open: bool,
    /// The images its steps opened, each once, in the order they were opened.
    pub images: Vec<&'a str>,
}

impl Group<'_> {
    /// Names the group across updates, as its first step.
    pub fn id(&self) -> &TurnItemId {
        self.steps[0].id
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Shape {
    /// One step, shown as it is.
    Single,
    /// Several steps under one line.
    Summary(Summary),
    /// The steps the turn under way is taking, under the one it is on.
    Live {
        label: String,
        action: Action,
        /// Whether the step it shows is still running.
        running: bool,
    },
}

/// What the rows depend on beyond the conversation itself.
#[derive(Debug, Clone, Copy)]
pub struct Context<'a> {
    pub runs: &'a [Run],
    /// Whether a run of the thread is under way.
    pub working: bool,
    /// The turns opened, by [`Turn::key`].
    pub open_turns: &'a HashSet<String>,
    /// The groups opened, by [`Group::id`].
    pub open_groups: &'a HashSet<String>,
    pub locale: Locale,
}

/// The rows of the conversation.
pub fn rows<'a>(entries: Vec<Entry<'a>>, context: Context<'a>) -> Vec<Row<'a>> {
    let runs = runs(context);
    let turns = turns(&entries);
    let live_turn = live_turn(&turns, context);
    let mut folds = folds(&entries, &turns, live_turn, &runs, context);

    let mut rows = Vec::new();
    let mut hidden: HashSet<usize> = HashSet::new();
    let live = live_turn.map(|index| &turns[index]);
    let tail = entries.len().checked_sub(1);
    let end = entries.len();
    for (index, entry) in entries.into_iter().enumerate() {
        if let Some((turn, hides)) = folds.remove(&index) {
            if !turn.open {
                hidden = hides;
            }
            rows.push(Row::Turn(turn));
        }
        if let Some(live) = live
            && index == live.start
        {
            let since = live
                .run
                .and_then(|run| runs.get(run))
                .and_then(|run| run.started_at.as_deref())
                .or(live.since);
            rows.push(Row::Working { since });
        }
        if hidden.remove(&index) {
            continue;
        }
        match entry {
            Entry::Message(message) => rows.push(Row::Message(message)),
            Entry::Plan { id, markdown } => rows.push(Row::Plan { id, markdown }),
            Entry::Page { id, page, .. } => rows.push(Row::Page { id, page }),
            Entry::Work(steps) => {
                let in_live_turn = live.is_some_and(|live| index >= live.start);
                if let Some(group) = group(steps, in_live_turn && Some(index) == tail, context) {
                    rows.push(Row::Work(group));
                }
            }
        }
    }
    // A turn that has shown nothing yet, such as one a message just sent
    // starts, works under its prompt.
    if let Some(live) = live
        && live.start == end
    {
        let since = live
            .run
            .and_then(|run| runs.get(run))
            .and_then(|run| run.started_at.as_deref())
            .or(live.since);
        rows.push(Row::Working { since });
    }
    rows
}

fn runs<'a>(context: Context<'a>) -> HashMap<&'a RunId, &'a Run> {
    context.runs.iter().map(|run| (&run.id, run)).collect()
}

/// The turn under way, which never folds: the last one while a run works.
fn live_turn(turns: &[TurnSpan<'_>], context: Context<'_>) -> Option<usize> {
    context
        .working
        .then(|| turns.len().checked_sub(1))
        .flatten()
}

/// The folds of the finished turns, by the entry each starts at, with the
/// entries each hides while closed.
fn folds<'a>(
    entries: &[Entry<'a>],
    turns: &[TurnSpan<'a>],
    live_turn: Option<usize>,
    runs: &HashMap<&'a RunId, &'a Run>,
    context: Context<'_>,
) -> HashMap<usize, (Turn<'a>, HashSet<usize>)> {
    turns
        .iter()
        .enumerate()
        .filter(|(index, _)| Some(*index) != live_turn)
        .filter_map(|(_, turn)| Some((turn.start, fold(entries, turn, runs, context)?)))
        .collect()
}

/// What shows at the top of the loaded rows that the page before them can
/// fold away once it lands. A long thread's newest page can begin partway
/// through a turn: that turn shows whole until the page with its prompt folds
/// it, and the steps the page begins with can join older steps under one
/// summary line.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Top {
    /// The items of the turn the rows begin in, while its prompt is not
    /// loaded.
    turn: Vec<TurnItemId>,
    /// The steps the rows begin with, while they show: a single step, or a
    /// group opened.
    group: Vec<TurnItemId>,
}

impl Top {
    /// Whether older rows can fold nothing of it away.
    pub fn is_empty(&self) -> bool {
        self.turn.is_empty() && self.group.is_empty()
    }
}

/// What shows at the top of `entries`, the loaded rows.
pub fn top(entries: &[Entry<'_>], context: Context<'_>) -> Top {
    let turn = match turns(entries).first() {
        Some(turn) if turn.prompt.is_none() => entries[turn.start..turn.end]
            .iter()
            .flat_map(entry_ids)
            .cloned()
            .collect(),
        _ => Vec::new(),
    };
    let group = match entries.first() {
        Some(Entry::Work(steps)) => {
            let shown: Vec<&Work<'_>> = steps.iter().filter(|step| shows(step)).collect();
            let open = shown.len() == 1
                || shown
                    .first()
                    .is_some_and(|first| context.open_groups.contains(first.id.as_str()));
            if open {
                shown.iter().map(|step| step.id.clone()).collect()
            } else {
                Vec::new()
            }
        }
        _ => Vec::new(),
    };
    Top { turn, group }
}

/// What to open so that what showed at the top before older rows landed
/// still shows in `entries`, which now hold them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Reopen {
    /// The turns, by [`Turn::key`], that would fold it away.
    pub turns: Vec<String>,
    /// The group, by [`Group::id`], that would close over its steps.
    pub group: Option<String>,
}

/// What to open in `entries` so that `top`, what showed at the top of the
/// rows before the older ones in `entries` landed, still shows.
pub fn keep_showing<'a>(top: &Top, entries: &[Entry<'a>], context: Context<'a>) -> Reopen {
    let turns = if top.turn.is_empty() {
        Vec::new()
    } else {
        let shown: HashSet<&TurnItemId> = top.turn.iter().collect();
        let runs = runs(context);
        let spans = self::turns(entries);
        let live_turn = live_turn(&spans, context);
        folds(entries, &spans, live_turn, &runs, context)
            .into_values()
            .filter(|(turn, _)| !turn.open && turn.hidden.iter().any(|id| shown.contains(id)))
            .map(|(turn, _)| turn.key)
            .collect()
    };
    let group = top.group.first().and_then(|first| {
        entries.iter().find_map(|entry| match entry {
            Entry::Work(steps) if steps.iter().any(|step| step.id == first) => {
                let mut shown = steps.iter().filter(|step| shows(step));
                let id = shown.next()?.id;
                (shown.next().is_some() && !context.open_groups.contains(id.as_str()))
                    .then(|| id.0.clone())
            }
            _ => None,
        })
    });
    Reopen { turns, group }
}

/// The answers that close their response, which alone show their actions
/// and time: the last answer of each run, and of the answers with no run,
/// the last one after each prompt. As `deriveTerminalAssistantMessageIds` in
/// `upstream/apps/web/src/components/chat/MessagesTimeline.logic.ts`.
pub fn closing_answers<'a>(entries: &[Entry<'a>]) -> HashSet<&'a TurnItemId> {
    let mut last: HashMap<(Option<&RunId>, usize), &'a TurnItemId> = HashMap::new();
    let mut prompts = 0;
    for entry in entries {
        let Entry::Message(message) = entry else {
            continue;
        };
        match message.author {
            Author::User => prompts += 1,
            Author::Assistant => {
                let key = match message.run {
                    Some(run) => (Some(run), 0),
                    None => (None, prompts),
                };
                last.insert(key, message.id);
            }
        }
    }
    last.into_values().collect()
}

/// The entries one prompt led to.
struct TurnSpan<'a> {
    /// The first entry after the prompt.
    start: usize,
    /// Past the last entry.
    end: usize,
    /// The run that answered, once one did.
    run: Option<&'a RunId>,
    /// The prompt, for a turn whose run names no start.
    prompt: Option<&'a TurnItemId>,
    since: Option<&'a str>,
}

impl TurnSpan<'_> {
    fn key(&self) -> String {
        match (self.run, self.prompt) {
            (Some(run), _) => run.0.clone(),
            (None, Some(prompt)) => format!("turn:{}", prompt.0),
            (None, None) => "turn:start".to_owned(),
        }
    }
}

/// The turns of the conversation, each the entries after a prompt of the
/// user's, or a notification such as a background task's, up to the next
/// one.
fn turns<'a>(entries: &[Entry<'a>]) -> Vec<TurnSpan<'a>> {
    let mut turns: Vec<TurnSpan<'a>> = Vec::new();
    for (index, entry) in entries.iter().enumerate() {
        let start = match entry {
            Entry::Message(message) if message.author == Author::User => Some((
                message.run,
                message.id,
                message.started_at.or(message.updated_at),
            )),
            Entry::Work(steps) => steps
                .iter()
                .find(|step| step.starts_response)
                .map(|step| (None, step.id, step.updated_at)),
            _ => None,
        };
        if let Some((run, prompt, since)) = start {
            if let Some(last) = turns.last_mut() {
                last.end = index;
            }
            turns.push(TurnSpan {
                start: index + 1,
                end: entries.len(),
                run,
                prompt: Some(prompt),
                since,
            });
            continue;
        }
        if turns.is_empty() {
            turns.push(TurnSpan {
                start: index,
                end: entries.len(),
                run: None,
                prompt: None,
                since: None,
            });
        }
        #[expect(
            clippy::expect_used,
            reason = "the preceding branch pushes a turn whenever the vector is empty"
        )]
        let turn = turns.last_mut().expect("a turn");
        if turn.run.is_none() {
            turn.run = entry_run(entry);
        }
    }
    turns
}

fn entry_run<'a>(entry: &Entry<'a>) -> Option<&'a RunId> {
    match entry {
        Entry::Message(message) => message.run,
        Entry::Plan { .. } => None,
        Entry::Page { run, .. } => *run,
        Entry::Work(steps) => steps.iter().find_map(|step| step.run),
    }
}

/// The fold of a finished turn: its header, and the entries it hides while
/// closed. `None` when there is nothing to fold, or the turn should stay open,
/// as one that failed does.
fn fold<'a>(
    entries: &[Entry<'a>],
    turn: &TurnSpan<'a>,
    runs: &HashMap<&'a RunId, &'a Run>,
    context: Context<'_>,
) -> Option<(Turn<'a>, HashSet<usize>)> {
    // Only a prompt starts a turn to fold, not rows that came before any.
    turn.prompt?;
    let run = turn.run.and_then(|run| runs.get(run).copied());
    if run.is_some_and(|run| run.status.is_live() || run.status == RunStatus::Failed) {
        return None;
    }
    let span = &entries[turn.start..turn.end];
    // A turn that failed shows how, as upstream leaves it open.
    let failed = span.iter().any(|entry| match entry {
        Entry::Work(steps) => steps
            .iter()
            .any(|step| step.tone == crate::timeline::Tone::Error),
        _ => false,
    });
    let streaming = span
        .iter()
        .any(|entry| matches!(entry, Entry::Message(message) if message.streaming));
    if failed || streaming {
        return None;
    }
    let terminal = span.iter().rposition(
        |entry| matches!(entry, Entry::Message(message) if message.author == Author::Assistant),
    );
    let mut hidden = HashSet::new();
    let mut ids = Vec::new();
    for (offset, entry) in span.iter().enumerate() {
        if Some(offset) == terminal {
            continue;
        }
        let keep = match entry {
            // What the agent shows is part of its answer.
            Entry::Page { .. } => true,
            // A notice from the server, such as why the turn was cancelled,
            // stays in view, before the answer or after it, as upstream never
            // folds a `system_notice`; so does one that asks for something.
            Entry::Work(steps)
                if steps
                    .iter()
                    .any(|step| step.notice || step.sign_in.is_some()) =>
            {
                true
            }
            // Other work after the answer stays when it still runs or failed.
            Entry::Work(steps) if terminal.is_some_and(|terminal| offset > terminal) => steps
                .iter()
                .any(|step| step.status == WorkStatus::InProgress || step.failed),
            _ => false,
        };
        if keep {
            continue;
        }
        hidden.insert(turn.start + offset);
        ids.extend(entry_ids(entry));
    }
    if hidden.is_empty() {
        return None;
    }

    let end = span
        .iter()
        .filter_map(|entry| match entry {
            Entry::Message(message) => message.updated_at,
            Entry::Work(steps) => steps
                .iter()
                .filter_map(|step| step.updated_at)
                .max_by_key(|at| parse(at)),
            Entry::Plan { .. } | Entry::Page { .. } => None,
        })
        .max_by_key(|at| parse(at));
    let elapsed = match run {
        Some(Run {
            started_at: Some(started),
            completed_at: Some(completed),
            ..
        }) => elapsed(started, completed),
        _ => turn
            .since
            .zip(end)
            .and_then(|(start, end)| elapsed(start, end)),
    };
    let duration = elapsed.map(|ms| format_duration(ms, context.locale));
    let stopped = run.is_some_and(|run| run.status == RunStatus::Interrupted);
    let korean = context.locale == Locale::Korean;
    let label = match (stopped, duration) {
        (true, Some(duration)) if korean => format!("{duration} 후 중지함"),
        (true, Some(duration)) => format!("You stopped after {duration}"),
        (true, None) if korean => "이 응답을 중지함".to_owned(),
        (true, None) => "You stopped this response".to_owned(),
        (false, Some(duration)) if korean => format!("{duration} 동안 작업함"),
        (false, Some(duration)) => format!("Worked for {duration}"),
        (false, None) if korean => "작업함".to_owned(),
        (false, None) => "Worked".to_owned(),
    };
    let key = turn.key();
    let open = context.open_turns.contains(&key);
    let plan = span.iter().rev().find_map(|entry| match entry {
        Entry::Plan { markdown, .. } if !markdown.trim().is_empty() => Some(*markdown),
        _ => None,
    });
    Some((
        Turn {
            key,
            label,
            open,
            hidden: ids,
            plan,
        },
        hidden,
    ))
}

/// The items an entry draws.
pub fn entry_ids<'a>(entry: &Entry<'a>) -> Vec<&'a TurnItemId> {
    match entry {
        Entry::Message(message) => vec![message.id],
        Entry::Plan { id, .. } | Entry::Page { id, .. } => vec![*id],
        Entry::Work(steps) => steps.iter().map(|step| step.id).collect(),
    }
}

fn parse(at: &str) -> Option<Timestamp> {
    at.parse().ok()
}

/// Milliseconds from `start` to `end`, both ISO 8601, never below zero.
fn elapsed(start: &str, end: &str) -> Option<u64> {
    let (start, end) = (parse(start)?, parse(end)?);
    let ms = end.as_millisecond() - start.as_millisecond();
    Some(ms.max(0) as u64)
}

/// A group of `steps`, or `None` when none of them shows. `live` when they
/// are the last the turn under way took.
fn group<'a>(steps: Vec<Work<'a>>, live: bool, context: Context<'_>) -> Option<Group<'a>> {
    let steps: Vec<Work<'a>> = steps.into_iter().filter(shows).collect();
    let first = steps.first()?;
    let alone = first.alone;
    let open = context.open_groups.contains(first.id.as_str());
    let images = images(&steps);
    let locale = context.locale;
    let last = steps.last()?;
    let shape = if live && !alone && !last.failed {
        let step = steps
            .iter()
            .rev()
            .find(|step| step.status == WorkStatus::InProgress)
            .unwrap_or(last);
        let running = step.status == WorkStatus::InProgress;
        Shape::Live {
            label: live_label(step, running, locale),
            action: step.action,
            running,
        }
    } else if steps.len() == 1 {
        Shape::Single
    } else {
        Shape::Summary(summary(&steps, locale))
    };
    Some(Group {
        steps,
        shape,
        open,
        images,
    })
}

/// Whether a step has anything to show. Thinking shows only once it says
/// something.
fn shows(step: &Work<'_>) -> bool {
    step.action != Action::Thinking
        || step.status == WorkStatus::InProgress
        || matches!(step.detail, Some(Detail::Text(text)) if !text.trim().is_empty())
}

fn images<'a>(steps: &[Work<'a>]) -> Vec<&'a str> {
    let mut seen = HashSet::new();
    steps
        .iter()
        .filter(|step| !step.failed && step.status != WorkStatus::InProgress)
        .filter_map(|step| step.image)
        .filter(|path| seen.insert(*path))
        .collect()
}

/// The label of the step the turn under way is on, as upstream's
/// `liveWorkEntryLabel`: "cargo 실행 중", or "명령 실행함" once it ran.
pub fn live_label(step: &Work<'_>, running: bool, locale: Locale) -> String {
    let korean = locale == Locale::Korean;
    match step.action {
        Action::Thinking => match &step.detail {
            Some(Detail::Text(text)) if !text.trim().is_empty() => one_line(text),
            _ if running && korean => "생각 중".to_owned(),
            _ if running => "Thinking".to_owned(),
            _ if korean => "생각".to_owned(),
            _ => "Thought".to_owned(),
        },
        Action::Command => {
            let program = match &step.detail {
                Some(Detail::Command { input, .. }) => program(input),
                _ => None,
            };
            let failed = step.failed;
            match (program, running, failed, korean) {
                (Some(program), true, _, true) => format!("{program} 실행 중"),
                (Some(program), true, _, false) => format!("Running {program}"),
                (Some(program), false, true, true) => format!("{program} 실패"),
                (Some(program), false, true, false) => format!("Failed {program}"),
                (Some(program), false, false, true) => format!("{program} 실행함"),
                (Some(program), false, false, false) => format!("Ran {program}"),
                (None, true, _, true) => "명령 실행 중".to_owned(),
                (None, true, _, false) => "Running command".to_owned(),
                (None, false, true, true) => "명령 실패".to_owned(),
                (None, false, true, false) => "Failed command".to_owned(),
                (None, false, false, true) => "명령 실행함".to_owned(),
                (None, false, false, false) => "Ran command".to_owned(),
            }
        }
        _ => step.label.clone(),
    }
}

/// `text` on one line, its runs of whitespace one space each.
pub fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The name of the program at `path`. Windows writes it with `.exe`, in any case.
fn program_name(path: &str) -> &str {
    let name = paths::name(path).unwrap_or(path);
    match name.len().checked_sub(".exe".len()) {
        Some(end) if name.is_char_boundary(end) && name[end..].eq_ignore_ascii_case(".exe") => {
            &name[..end]
        }
        _ => name,
    }
}

/// The script a provider runs in the shell `command` starts, still quoted,
/// with that shell, or `None` where it is no shell's.
fn wrapped_script(command: &str) -> Option<(Syntax, &str)> {
    let (shell, mut rest) = match command.strip_prefix(['"', '\'']) {
        // Windows keeps programs in `C:\Program Files`.
        Some(quoted) => quoted.split_once(command.chars().next()?)?,
        None => command.split_once(char::is_whitespace)?,
    };
    let shell = program_name(shell).to_ascii_lowercase();
    loop {
        let (written, after) = rest.trim_start().split_once(char::is_whitespace)?;
        // The shells of Windows take a flag in any case; `bash -C` is no `-c`.
        let flag = written.to_ascii_lowercase();
        let (shell, script, goes_on) = match shell.as_str() {
            "sh" | "bash" | "zsh" | "fish" | "dash" => (
                Syntax::Posix,
                matches!(written, "-c" | "-lc" | "-ic" | "-lic"),
                false,
            ),
            "pwsh" | "powershell" => (
                Syntax::PowerShell,
                matches!(&*flag, "-command" | "-c"),
                matches!(&*flag, "-nologo" | "-noprofile" | "-noninteractive"),
            ),
            "cmd" => (Syntax::Cmd, flag == "/c", matches!(&*flag, "/d" | "/s")),
            _ => return None,
        };
        if script {
            return Some((shell, after.trim()));
        }
        if !goes_on {
            return None;
        }
        rest = after;
    }
}

/// `command` without the shell a provider wraps it in, such as
/// `bash -lc '…'`, and the shell that reads what is left.
fn unwrapped(command: &str) -> (Syntax, &str) {
    let trimmed = command.trim();
    if let Some((shell, script)) = wrapped_script(trimmed) {
        for quote in ['\'', '"'] {
            if let Some(inner) = script
                .strip_prefix(quote)
                .and_then(|rest| rest.strip_suffix(quote))
                && !inner.contains(quote)
            {
                return (shell, inner.trim());
            }
        }
    }
    // Agents run a command in a shell of Unix on Windows too, Git Bash.
    (Syntax::Posix, trimmed)
}

/// A command as the user would type it, without the shell a provider wraps
/// it in, as upstream's `commandDisplayText`.
pub fn display_command(command: &str) -> String {
    unwrapped(command).1.to_owned()
}

/// How a run of steps reads in one line, as upstream's `summarizeToolGroup`:
/// at most two kinds of step by name, the rest as other actions.
pub fn summary(steps: &[Work<'_>], locale: Locale) -> Summary {
    let korean = locale == Locale::Korean;
    let tools: Vec<&Work<'_>> = steps
        .iter()
        .filter(|step| step.action != Action::Thinking)
        .collect();
    if tools.is_empty() {
        let text = match (steps.len(), korean) {
            (1, true) => "생각".to_owned(),
            (1, false) => "Thought".to_owned(),
            (count, true) => format!("생각(×{count})"),
            (count, false) => format!("Thought (×{count})"),
        };
        return Summary {
            text,
            failed: 0,
            action: Some(Action::Thinking),
        };
    }
    // An approval answers another step in the group, so counting it would add
    // a tool that was not used.
    let counted: Vec<&Work<'_>> = match tools
        .iter()
        .copied()
        .filter(|step| step.action != Action::Approval)
        .collect::<Vec<_>>()
    {
        counted if counted.is_empty() => tools,
        counted => counted,
    };

    let mut groups: Vec<(Action, Vec<&Work<'_>>)> = Vec::new();
    let mut servers: Vec<&str> = Vec::new();
    for step in &counted {
        if step.action == Action::Mcp
            && let Some(server) = step.server
        {
            if !servers.contains(&server) {
                servers.push(server);
            }
            continue;
        }
        match groups.iter_mut().find(|(action, _)| *action == step.action) {
            Some((_, steps)) => steps.push(step),
            None => groups.push((step.action, vec![step])),
        }
    }
    let mut ranked: Vec<(usize, &(Action, Vec<&Work<'_>>))> = groups.iter().enumerate().collect();
    ranked.sort_by_key(|(index, (action, _))| (priority(*action), *index));
    ranked.truncate(2);
    ranked.sort_by_key(|(index, _)| *index);

    let mut labels: Vec<String> = Vec::new();
    if !servers.is_empty() {
        let names = join(
            &servers.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
            locale,
        );
        labels.push(if korean {
            format!("{names} 사용함")
        } else {
            format!("Used {names}")
        });
    }
    let mut shown = 0;
    for (_, (action, steps)) in &ranked {
        shown += steps.len();
        labels.push(action_label(*action, count(*action, steps), locale));
    }
    let sourced = counted.len() - groups.iter().map(|(_, steps)| steps.len()).sum::<usize>();
    let remaining = counted.len() - sourced - shown;
    if remaining > 0 {
        labels.push(if korean {
            format!("기타 작업 {remaining}개 수행함")
        } else if remaining == 1 {
            "Performed 1 other action".to_owned()
        } else {
            format!("Performed {remaining} other actions")
        });
    }
    let labels: Vec<String> = labels
        .into_iter()
        .enumerate()
        .map(|(index, label)| {
            if index == 0 {
                label
            } else {
                lower_first(&label)
            }
        })
        .collect();

    let actions: HashSet<Action> = counted.iter().map(|step| step.action).collect();
    Summary {
        text: join(&labels, locale),
        failed: counted.iter().filter(|step| step.failed).count(),
        action: (actions.len() == 1).then(|| counted[0].action),
    }
}

/// Which kinds of step a summary names first, as upstream's
/// `summaryActionPriority`.
fn priority(action: Action) -> u8 {
    match action {
        Action::Command | Action::Edit | Action::ThreadCreate | Action::Subagent => 0,
        Action::Tool | Action::Update | Action::Approval => 2,
        _ => 1,
    }
}

/// How many of `steps` to count: each file once for reads and changes, as
/// upstream's `toolGroupActionCount`, and each step otherwise.
fn count(action: Action, steps: &[&Work<'_>]) -> usize {
    if !matches!(action, Action::Read | Action::Edit) {
        return steps.len();
    }
    let mut files = HashSet::new();
    let mut without = 0;
    for step in steps {
        if step.files.is_empty() {
            without += 1;
        }
        files.extend(step.files.iter().copied());
    }
    files.len() + without
}

/// `count` steps of `action` in a phrase, as upstream's `toolGroupActionLabel`.
pub fn action_label(action: Action, count: usize, locale: Locale) -> String {
    let one = count == 1;
    let (english, korean) = match action {
        Action::Read => (
            if one {
                format!("Read {count} file")
            } else {
                format!("Read {count} files")
            },
            format!("파일 {count}개 읽음"),
        ),
        Action::Edit => (
            if one {
                format!("Changed {count} file")
            } else {
                format!("Changed {count} files")
            },
            format!("파일 {count}개 변경함"),
        ),
        Action::Command => (
            if one {
                format!("Ran {count} command")
            } else {
                format!("Ran {count} commands")
            },
            format!("명령 {count}개 실행함"),
        ),
        Action::ThreadCreate => (
            if one {
                format!("Created {count} thread")
            } else {
                format!("Created {count} threads")
            },
            format!("스레드 {count}개 만듦"),
        ),
        Action::Subagent => (
            if one {
                format!("Ran {count} subagent")
            } else {
                format!("Ran {count} subagents")
            },
            format!("서브에이전트 {count}개 실행함"),
        ),
        Action::WebSearch => (
            if one {
                format!("Searched the web {count} time")
            } else {
                format!("Searched the web {count} times")
            },
            format!("웹 {count}번 검색함"),
        ),
        Action::CodeSearch => (
            if one {
                format!("Searched code {count} time")
            } else {
                format!("Searched code {count} times")
            },
            format!("코드 {count}번 검색함"),
        ),
        Action::Update => (
            if one {
                format!("Received {count} update")
            } else {
                format!("Received {count} updates")
            },
            format!("업데이트 {count}개 받음"),
        ),
        Action::Mcp | Action::Tool | Action::Approval | Action::Thinking => (
            if one {
                format!("Used {count} tool")
            } else {
                format!("Used {count} tools")
            },
            format!("도구 {count}개 사용함"),
        ),
    };
    match locale {
        Locale::English => english,
        Locale::Korean => korean,
    }
}

/// `items` read as one phrase: "a and b", "a, b, and c", or "a 및 b".
fn join(items: &[String], locale: Locale) -> String {
    match (items, locale) {
        ([], _) => String::new(),
        ([one], _) => one.clone(),
        ([first, second], Locale::English) => format!("{first} and {second}"),
        ([first, second], Locale::Korean) => format!("{first} 및 {second}"),
        ([rest @ .., last], Locale::English) => format!("{}, and {last}", rest.join(", ")),
        ([rest @ .., last], Locale::Korean) => format!("{} 및 {last}", rest.join(", ")),
    }
}

/// `text` with its first letter in lower case, for a clause after the first.
fn lower_first(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_lowercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// A span of time as upstream's `formatDuration` writes it: "850ms", "4.2s",
/// "1m 4s", or in Korean "1분 4초".
pub fn format_duration(ms: u64, locale: Locale) -> String {
    let korean = locale == Locale::Korean;
    if ms < 1_000 {
        return format!("{}ms", ms.max(1));
    }
    if ms < 10_000 {
        let tenths = (ms + 50) / 100;
        let seconds = if tenths.is_multiple_of(10) {
            format!("{}", tenths / 10)
        } else {
            format!("{}.{}", tenths / 10, tenths % 10)
        };
        return if korean {
            format!("{seconds}초")
        } else {
            format!("{seconds}s")
        };
    }
    let total = (ms + 500) / 1_000;
    let (hours, minutes, seconds) = (total / 3_600, total % 3_600 / 60, total % 60);
    match (korean, hours, minutes, seconds) {
        (true, 0, 0, s) => format!("{s}초"),
        (false, 0, 0, s) => format!("{s}s"),
        (true, 0, m, s) => format!("{m}분 {s}초"),
        (false, 0, m, s) => format!("{m}m {s}s"),
        (true, h, 0, 0) => format!("{h}시간"),
        (false, h, 0, 0) => format!("{h}h"),
        (true, h, 0, s) => format!("{h}시간 {s}초"),
        (false, h, 0, s) => format!("{h}h {s}s"),
        (true, h, m, s) => format!("{h}시간 {m}분 {s}초"),
        (false, h, m, s) => format!("{h}h {m}m {s}s"),
    }
}

/// How long the turn under way has worked, from `since` to `now`, as
/// upstream's working timer: whole seconds, then minutes and seconds.
pub fn working_for(since: &str, now: Timestamp, locale: Locale) -> String {
    let seconds = seconds_since(since, now);
    if seconds < 60 {
        return match locale {
            Locale::English => format!("{seconds}s"),
            Locale::Korean => format!("{seconds}초"),
        };
    }
    format_duration(seconds * 1_000, locale)
}

/// How long an agent has not answered, from `since` to `now`, in whole minutes. At least one,
/// as the clock of the server that said so can be ahead of this computer's.
pub fn silent_for(since: &str, now: Timestamp, locale: Locale) -> String {
    let minutes = (seconds_since(since, now) / 60).max(1);
    match (locale, minutes / 60, minutes % 60) {
        (Locale::English, 0, m) => format!("{m}m"),
        (Locale::English, h, 0) => format!("{h}h"),
        (Locale::English, h, m) => format!("{h}h {m}m"),
        (Locale::Korean, 0, m) => format!("{m}분"),
        (Locale::Korean, h, 0) => format!("{h}시간"),
        (Locale::Korean, h, m) => format!("{h}시간 {m}분"),
    }
}

/// Whole seconds from `since`, ISO 8601, to `now`, never below zero.
fn seconds_since(since: &str, now: Timestamp) -> u64 {
    parse(since)
        .map(|since| (now.as_millisecond() - since.as_millisecond()).max(0) as u64 / 1_000)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::timeline::Tone;

    fn id(text: &str) -> &'static TurnItemId {
        Box::leak(Box::new(TurnItemId(text.to_owned())))
    }

    fn run(text: &str) -> &'static RunId {
        Box::leak(Box::new(RunId(text.to_owned())))
    }

    fn step(name: &str, action: Action) -> Work<'static> {
        Work {
            id: id(name),
            label: name.to_owned(),
            detail: None,
            fetch: false,
            status: WorkStatus::Completed,
            tone: Tone::Tool,
            server: None,
            sign_in: None,
            startup: None,
            action,
            files: Vec::new(),
            image: None,
            failed: false,
            usage_limit: false,
            folder_missing: false,
            alone: false,
            notice: false,
            starts_response: false,
            run: Some(run("r1")),
            updated_at: Some("2026-12-01T09:00:10Z"),
        }
    }

    fn read(name: &str, file: &'static str) -> Work<'static> {
        Work {
            files: vec![file],
            ..step(name, Action::Read)
        }
    }

    fn thought(name: &str, text: &'static str) -> Work<'static> {
        Work {
            detail: Some(Detail::Text(text)),
            tone: Tone::Thinking,
            ..step(name, Action::Thinking)
        }
    }

    fn message(name: &str, author: Author, at: &'static str) -> Entry<'static> {
        Entry::Message(Message {
            id: id(name),
            author,
            text: "text",
            attribution: None,
            sender: None,
            steer: None,
            streaming: false,
            attachments: Vec::new(),
            context: &[],
            fork: None,
            unfinished: None,
            updated_at: Some(at),
            started_at: Some(at),
            run: Some(run("r1")),
            scheduled_task: None,
        })
    }

    fn korean(steps: &[Work<'_>]) -> Summary {
        summary(steps, Locale::Korean)
    }

    #[test]
    fn only_the_last_answer_of_a_run_closes_it() {
        let answer = |name: &str, run_id: Option<&'static RunId>| match message(
            name,
            Author::Assistant,
            "2026-12-01T09:00:00Z",
        ) {
            Entry::Message(message) => Entry::Message(Message {
                run: run_id,
                ..message
            }),
            entry => entry,
        };
        let entries = [
            message("p1", Author::User, "2026-12-01T09:00:00Z"),
            answer("a1", Some(run("r1"))),
            Entry::Work(vec![step("s1", Action::Read)]),
            answer("a2", Some(run("r1"))),
            message("p2", Author::User, "2026-12-01T09:01:00Z"),
            answer("b1", Some(run("r2"))),
            // Answers with no run close after each prompt.
            message("p3", Author::User, "2026-12-01T09:02:00Z"),
            answer("c1", None),
            answer("c2", None),
            message("p4", Author::User, "2026-12-01T09:03:00Z"),
            answer("d1", None),
        ];
        let closing = closing_answers(&entries);
        let mut names: Vec<&str> = closing.iter().map(|id| id.0.as_str()).collect();
        names.sort_unstable();
        assert_eq!(names, ["a2", "b1", "c2", "d1"]);
    }

    #[test]
    fn a_summary_counts_each_kind_of_step_in_the_order_they_came() {
        let steps = [
            step("c1", Action::Command),
            read("r1", "a.rs"),
            step("c2", Action::Command),
            step("c3", Action::Command),
        ];
        assert_eq!(korean(&steps).text, "명령 3개 실행함 및 파일 1개 읽음");
        assert_eq!(
            summary(&steps, Locale::English).text,
            "Ran 3 commands and read 1 file"
        );
        assert_eq!(korean(&steps).action, None);
    }

    #[test]
    fn a_summary_counts_each_file_once() {
        let steps = [
            read("r1", "a.rs"),
            read("r2", "a.rs"),
            read("r3", "b.rs"),
            step("r4", Action::Read),
        ];
        // Two files, and a read that named none.
        assert_eq!(korean(&steps).text, "파일 3개 읽음");
        assert_eq!(korean(&steps).action, Some(Action::Read));
    }

    #[test]
    fn a_summary_names_two_kinds_and_counts_the_rest() {
        let steps = [
            step("s1", Action::CodeSearch),
            read("r1", "a.rs"),
            step("t1", Action::Tool),
            step("e1", Action::Edit),
            step("w1", Action::WebSearch),
        ];
        // Changes come first, then the earliest of the rest; the tool and the
        // web search are counted as other actions.
        assert_eq!(
            korean(&steps).text,
            "코드 1번 검색함, 파일 1개 변경함 및 기타 작업 3개 수행함"
        );
        assert_eq!(
            summary(&steps, Locale::English).text,
            "Searched code 1 time, changed 1 file, and performed 3 other actions"
        );
    }

    #[test]
    fn mcp_calls_name_their_servers() {
        let mcp = |name: &str, server: &'static str| Work {
            server: Some(server),
            ..step(name, Action::Mcp)
        };
        let steps = [
            mcp("m1", "notion"),
            mcp("m2", "notion"),
            mcp("m3", "linear"),
            step("c1", Action::Command),
        ];
        assert_eq!(
            korean(&steps).text,
            "notion 및 linear 사용함 및 명령 1개 실행함"
        );
    }

    #[test]
    fn thinking_alone_reads_as_thought() {
        let steps = [thought("t1", "a"), thought("t2", "b")];
        assert_eq!(korean(&steps).text, "생각(×2)");
        assert_eq!(summary(&steps[..1], Locale::English).text, "Thought");
        // With tools beside it, thinking is not counted.
        let steps = [thought("t1", "a"), step("c1", Action::Command)];
        assert_eq!(korean(&steps).text, "명령 1개 실행함");
    }

    #[test]
    fn an_approval_is_not_counted_as_a_tool() {
        let steps = [
            step("a1", Action::Approval),
            step("e1", Action::Edit),
            step("c1", Action::Command),
        ];
        assert_eq!(korean(&steps).text, "파일 1개 변경함 및 명령 1개 실행함");
    }

    #[test]
    fn a_summary_counts_its_failures() {
        let failed = |name: &str| Work {
            failed: true,
            status: WorkStatus::Failed,
            ..step(name, Action::Command)
        };
        let steps = [step("c1", Action::Command), failed("c2"), failed("c3")];
        assert_eq!(korean(&steps).failed, 2);
    }

    fn open() -> &'static HashSet<String> {
        Box::leak(Box::default())
    }

    fn context(runs: &'static [Run], working: bool) -> Context<'static> {
        Context {
            runs,
            working,
            open_turns: open(),
            open_groups: open(),
            locale: Locale::Korean,
        }
    }

    fn finished_run(started: &str, completed: &str, status: RunStatus) -> &'static [Run] {
        let run: Run = serde_json::from_value(serde_json::json!({
            "id": "r1",
            "ordinal": 1,
            "userMessageId": "m1",
            "status": "completed",
            "startedAt": started,
            "completedAt": completed,
        }))
        .unwrap();
        Box::leak(Box::new([Run { status, ..run }]))
    }

    fn shape(rows: &[Row<'_>]) -> Vec<String> {
        rows.iter()
            .map(|row| match row {
                Row::Message(message) => format!("{:?}", message.author),
                Row::Plan { .. } => "Plan".into(),
                Row::Page { page, .. } => format!("Page({})", page.title),
                Row::Turn(turn) => format!("Turn({})", turn.label),
                Row::Work(group) => match &group.shape {
                    Shape::Single => format!("Step({})", group.steps[0].label),
                    Shape::Summary(summary) => format!("Group({})", summary.text),
                    Shape::Live { label, .. } => format!("Live({label})"),
                },
                Row::Working { .. } => "Working".into(),
            })
            .collect()
    }

    fn long_turn() -> Vec<Entry<'static>> {
        vec![
            message("u1", Author::User, "2026-12-01T09:00:00Z"),
            Entry::Work(vec![
                thought("t1", "Look around"),
                step("c1", Action::Command),
                read("r1", "a.rs"),
            ]),
            message("a1", Author::Assistant, "2026-12-01T09:00:20Z"),
            Entry::Work(vec![step("c2", Action::Command)]),
            message("a2", Author::Assistant, "2026-12-01T09:01:04Z"),
        ]
    }

    #[test]
    fn a_finished_turn_folds_its_work_under_how_long_it_took() {
        let runs = finished_run(
            "2026-12-01T09:00:00Z",
            "2026-12-01T09:01:04Z",
            RunStatus::Completed,
        );
        let rows = rows(long_turn(), context(runs, false));
        assert_eq!(
            shape(&rows),
            ["User", "Turn(1분 4초 동안 작업함)", "Assistant"]
        );
        let Row::Turn(turn) = &rows[1] else {
            panic!("expected a turn");
        };
        assert_eq!(turn.key, "r1");
        assert_eq!(turn.hidden.len(), 5);
    }

    #[test]
    fn a_turn_the_newest_page_cuts_stays_open_once_its_prompt_lands() {
        let runs = finished_run(
            "2026-12-01T09:00:00Z",
            "2026-12-01T09:01:04Z",
            RunStatus::Completed,
        );
        // The newest page begins after the prompt, so the turn shows whole.
        let newest = long_turn().split_off(2);
        assert_eq!(
            shape(&rows(newest.clone(), context(runs, false))),
            ["Assistant", "Step(c2)", "Assistant"]
        );
        let top = top(&newest, context(runs, false));

        // The page before it brings the prompt, which would fold the turn
        // away under the rows read so far.
        let loaded = long_turn();
        assert_eq!(
            shape(&rows(loaded.clone(), context(runs, false))),
            ["User", "Turn(1분 4초 동안 작업함)", "Assistant"]
        );
        let reopen = keep_showing(&top, &loaded, context(runs, false));
        assert_eq!(reopen.turns, ["r1"]);
        assert_eq!(reopen.group, None);

        let opened: &'static HashSet<String> =
            Box::leak(Box::new(reopen.turns.into_iter().collect()));
        let context = Context {
            open_turns: opened,
            ..context(runs, false)
        };
        assert_eq!(
            shape(&rows(loaded, context)),
            [
                "User",
                "Turn(1분 4초 동안 작업함)",
                "Group(명령 1개 실행함 및 파일 1개 읽음)",
                "Assistant",
                "Step(c2)",
                "Assistant"
            ]
        );
    }

    #[test]
    fn a_turn_already_folded_stays_folded_when_older_rows_land() {
        let runs = finished_run(
            "2026-12-01T09:00:00Z",
            "2026-12-01T09:01:04Z",
            RunStatus::Completed,
        );
        let newest = long_turn();
        let top = top(&newest, context(runs, false));
        let mut loaded = vec![message("u0", Author::User, "2026-12-01T08:59:00Z")];
        loaded.extend(newest);
        assert_eq!(
            keep_showing(&top, &loaded, context(runs, false)),
            Reopen::default()
        );
    }

    #[test]
    fn a_step_that_joins_older_steps_keeps_showing() {
        // The newest page begins with one step, which shows as it is.
        let newest = vec![
            Entry::Work(vec![step("c3", Action::Command)]),
            message("a1", Author::Assistant, "2026-12-01T09:00:20Z"),
        ];
        let top = top(&newest, context(&[], false));
        // The page before it brings the steps before it, under one closed line.
        let loaded = vec![
            Entry::Work(vec![
                step("c1", Action::Command),
                step("c2", Action::Command),
                step("c3", Action::Command),
            ]),
            message("a1", Author::Assistant, "2026-12-01T09:00:20Z"),
        ];
        let reopen = keep_showing(&top, &loaded, context(&[], false));
        assert_eq!(reopen.group.as_deref(), Some("c1"));

        // A closed group stays closed.
        let closed = vec![Entry::Work(vec![
            step("c2", Action::Command),
            step("c3", Action::Command),
        ])];
        let top = self::top(&closed, context(&[], false));
        assert_eq!(
            keep_showing(&top, &loaded, context(&[], false)),
            Reopen::default()
        );
    }

    #[test]
    fn a_folded_turn_keeps_the_page_it_shows_in_view() {
        let runs = finished_run(
            "2026-12-01T09:00:00Z",
            "2026-12-01T09:01:04Z",
            RunStatus::Completed,
        );
        let mut entries = long_turn();
        let page = HtmlPage {
            attachment: "t1-page-html",
            title: "Chart",
            height: 320.,
        };
        entries.insert(
            entries.len() - 1,
            Entry::Page {
                id: id("p1"),
                run: Some(run("r1")),
                page,
            },
        );
        assert_eq!(
            shape(&rows(entries, context(runs, false))),
            [
                "User",
                "Turn(1분 4초 동안 작업함)",
                "Page(Chart)",
                "Assistant"
            ]
        );
    }

    #[test]
    fn an_open_turn_shows_its_groups() {
        let runs = finished_run(
            "2026-12-01T09:00:00Z",
            "2026-12-01T09:01:04Z",
            RunStatus::Completed,
        );
        let open_turns: &'static HashSet<String> =
            Box::leak(Box::new(HashSet::from(["r1".to_owned()])));
        let context = Context {
            open_turns,
            ..context(runs, false)
        };
        assert_eq!(
            shape(&rows(long_turn(), context)),
            [
                "User",
                "Turn(1분 4초 동안 작업함)",
                "Group(명령 1개 실행함 및 파일 1개 읽음)",
                "Assistant",
                "Step(c2)",
                "Assistant"
            ]
        );
    }

    #[test]
    fn a_stopped_turn_says_so_and_a_turn_without_a_run_times_its_messages() {
        let runs = finished_run(
            "2026-12-01T09:00:00Z",
            "2026-12-01T09:00:04.2Z",
            RunStatus::Interrupted,
        );
        let rows = rows(long_turn(), context(runs, false));
        assert_eq!(shape(&rows)[1], "Turn(4.2초 후 중지함)");

        // From the prompt to the last answer.
        let rows = super::rows(long_turn(), context(&[], false));
        assert_eq!(shape(&rows)[1], "Turn(1분 4초 동안 작업함)");
    }

    #[test]
    fn a_folded_turn_keeps_the_servers_notice_in_view() {
        let runs = finished_run(
            "2026-12-01T09:00:00Z",
            "2026-12-01T09:18:09Z",
            RunStatus::Cancelled,
        );
        let mut entries = long_turn();
        entries.truncate(2);
        entries.push(Entry::Work(vec![Work {
            label: "Cancelled".to_owned(),
            tone: Tone::Warning,
            alone: true,
            notice: true,
            ..step("n1", Action::Update)
        }]));
        let shown = shape(&rows(entries, context(runs, false)));
        assert_eq!(shown.len(), 3, "{shown:?}");
        assert!(shown[1].starts_with("Turn("), "{shown:?}");
        assert_eq!(shown[2], "Step(Cancelled)");

        // After the turn's last answer too, where a restart's notice lands.
        let mut entries = long_turn();
        entries.push(Entry::Work(vec![Work {
            label: "Cancelled".to_owned(),
            tone: Tone::Warning,
            alone: true,
            notice: true,
            ..step("n1", Action::Update)
        }]));
        let shown = shape(&rows(entries, context(runs, false)));
        assert!(shown[1].starts_with("Turn("), "{shown:?}");
        assert_eq!(shown.last().unwrap(), "Step(Cancelled)", "{shown:?}");
    }

    #[test]
    fn a_background_tasks_notification_starts_a_response_of_its_own() {
        let in_run = |entry: Entry<'static>, run_id: &'static RunId| match entry {
            Entry::Message(message) => Entry::Message(Message {
                run: Some(run_id),
                ..message
            }),
            Entry::Work(steps) => Entry::Work(
                steps
                    .into_iter()
                    .map(|step| Work {
                        run: Some(run_id),
                        ..step
                    })
                    .collect(),
            ),
            entry => entry,
        };
        let mut entries = long_turn();
        entries.push(Entry::Work(vec![Work {
            label: "Command finished".to_owned(),
            tone: Tone::Info,
            alone: true,
            starts_response: true,
            run: None,
            ..step("n1", Action::Update)
        }]));
        entries.push(in_run(
            Entry::Work(vec![step("c3", Action::Command)]),
            run("r2"),
        ));
        entries.push(in_run(
            message("b1", Author::Assistant, "2026-12-01T09:01:30Z"),
            run("r2"),
        ));
        let shown = shape(&rows(entries, context(&[], false)));
        // The answer before the notification stays in view, as upstream's.
        assert_eq!(shown.len(), 6, "{shown:?}");
        assert_eq!(shown[0], "User");
        assert!(shown[1].starts_with("Turn("), "{shown:?}");
        assert_eq!(shown[2], "Assistant");
        assert_eq!(shown[3], "Step(Command finished)");
        assert!(shown[4].starts_with("Turn("), "{shown:?}");
        assert_eq!(shown[5], "Assistant");
    }

    #[test]
    fn a_turn_that_failed_stays_open() {
        let mut entries = long_turn();
        entries.insert(
            3,
            Entry::Work(vec![Work {
                tone: Tone::Error,
                failed: true,
                alone: true,
                ..step("e1", Action::Update)
            }]),
        );
        let rows = rows(entries, context(&[], false));
        assert_eq!(
            shape(&rows),
            [
                "User",
                "Group(명령 1개 실행함 및 파일 1개 읽음)",
                "Assistant",
                "Step(e1)",
                "Step(c2)",
                "Assistant"
            ]
        );
    }

    #[test]
    fn the_turn_under_way_shows_how_long_it_works_and_the_step_it_is_on() {
        let mut entries = long_turn();
        entries.truncate(3);
        let running = Work {
            status: WorkStatus::InProgress,
            detail: Some(Detail::Command {
                input: "bash -lc 'cargo test'",
                output: None,
            }),
            ..step("c2", Action::Command)
        };
        entries.push(Entry::Work(vec![step("c1b", Action::Command), running]));
        let runs = finished_run("2026-12-01T09:00:00Z", "", RunStatus::Running);
        let rows = rows(entries, context(runs, true));
        assert_eq!(
            shape(&rows),
            [
                "User",
                "Working",
                "Group(명령 1개 실행함 및 파일 1개 읽음)",
                "Assistant",
                "Live(cargo 실행 중)"
            ]
        );
        assert_eq!(
            rows[1],
            Row::Working {
                since: Some("2026-12-01T09:00:00Z")
            }
        );
    }

    #[test]
    fn a_command_names_the_program_it_works_with_while_it_runs_and_after() {
        let label = |input: &'static str, running: bool, failed: bool, locale: Locale| {
            let detail = Some(Detail::Command {
                input,
                output: None,
            });
            let command = Work {
                detail,
                failed,
                ..step("c1", Action::Command)
            };
            live_label(&command, running, locale)
        };
        let joined = "cd app; git diff | grep fn";
        for (input, running, failed, korean, english) in [
            (joined, true, false, "git 실행 중", "Running git"),
            (joined, false, false, "git 실행함", "Ran git"),
            (joined, false, true, "git 실패", "Failed git"),
            ("cd app", true, false, "cd 실행 중", "Running cd"),
            ("$PY a.py", true, false, "명령 실행 중", "Running command"),
        ] {
            assert_eq!(label(input, running, failed, Locale::Korean), korean);
            assert_eq!(label(input, running, failed, Locale::English), english);
        }
    }

    #[test]
    fn a_turn_with_nothing_yet_works_under_its_prompt() {
        let entries = vec![message("u1", Author::User, "2026-12-01T09:00:00Z")];
        let rows = rows(entries, context(&[], true));
        assert_eq!(shape(&rows), ["User", "Working"]);
        assert_eq!(
            rows[1],
            Row::Working {
                since: Some("2026-12-01T09:00:00Z")
            }
        );
    }

    #[test]
    fn a_failed_last_step_shows_as_a_group_not_as_live() {
        let entries = vec![
            message("u1", Author::User, "2026-12-01T09:00:00Z"),
            Entry::Work(vec![
                step("c1", Action::Command),
                Work {
                    failed: true,
                    ..step("c2", Action::Command)
                },
            ]),
        ];
        let rows = rows(entries, context(&[], true));
        let Row::Work(group) = &rows[2] else {
            panic!("expected a group, got {:?}", rows[2]);
        };
        assert_eq!(
            group.shape,
            Shape::Summary(Summary {
                text: "명령 2개 실행함".into(),
                failed: 1,
                action: Some(Action::Command),
            })
        );
    }

    #[test]
    fn a_group_keeps_the_images_its_steps_opened() {
        let image = |name: &str, path: &'static str| Work {
            image: Some(path),
            ..read(name, path)
        };
        let entries = vec![Entry::Work(vec![
            image("r1", "a.png"),
            image("r2", "a.png"),
            Work {
                status: WorkStatus::InProgress,
                ..image("r3", "b.png")
            },
            image("r4", "c.png"),
        ])];
        let rows = rows(entries, context(&[], false));
        let Row::Work(group) = &rows[0] else {
            panic!("expected a group");
        };
        assert_eq!(group.images, ["a.png", "c.png"]);
    }

    #[test]
    fn empty_thinking_is_not_shown() {
        let entries = vec![Entry::Work(vec![thought("t1", "  ")])];
        assert!(rows(entries, context(&[], false)).is_empty());
    }

    #[test]
    fn durations_read_as_upstream_writes_them() {
        let korean = |ms| format_duration(ms, Locale::Korean);
        let english = |ms| format_duration(ms, Locale::English);
        assert_eq!(english(850), "850ms");
        assert_eq!(korean(4_200), "4.2초");
        assert_eq!(korean(4_000), "4초");
        assert_eq!(korean(59_400), "59초");
        assert_eq!(korean(59_600), "1분 0초");
        assert_eq!(korean(64_000), "1분 4초");
        assert_eq!(english(64_000), "1m 4s");
        assert_eq!(korean(3_600_000), "1시간");
        assert_eq!(korean(3_725_000), "1시간 2분 5초");
        let now: Timestamp = "2026-12-01T09:00:12Z".parse().unwrap();
        assert_eq!(
            working_for("2026-12-01T09:00:00Z", now, Locale::Korean),
            "12초"
        );
        assert_eq!(
            working_for("2026-12-01T08:58:56Z", now, Locale::Korean),
            "1분 16초"
        );
    }

    #[test]
    fn silence_reads_in_whole_minutes() {
        let now: Timestamp = "2026-12-01T09:00:00Z".parse().unwrap();
        for (since, korean, english) in [
            ("2026-12-01T08:58:00Z", "2분", "2m"),
            ("2026-12-01T08:56:01Z", "3분", "3m"),
            ("2026-12-01T08:00:00Z", "1시간", "1h"),
            ("2026-12-01T07:55:00Z", "1시간 5분", "1h 5m"),
            // The server's clock is ahead.
            ("2026-12-01T09:00:30Z", "1분", "1m"),
        ] {
            assert_eq!(silent_for(since, now, Locale::Korean), korean, "{since}");
            assert_eq!(silent_for(since, now, Locale::English), english, "{since}");
        }
    }

    #[test]
    fn a_running_command_names_its_program() {
        assert_eq!(
            program("RUST_LOG=debug cargo test").as_deref(),
            Some("cargo")
        );
        assert_eq!(program("/usr/bin/git status").as_deref(), Some("git"));
        assert_eq!(program("zsh -lc 'npm run build'").as_deref(), Some("npm"));
        assert_eq!(display_command("bash -lc \"ls -la\""), "ls -la");
        assert_eq!(display_command("echo 'a' && ls"), "echo 'a' && ls");
        for shell in [
            r"'C:\Program Files\PowerShell\7\pwsh.exe' -Command",
            r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe -NoProfile -Command",
            "cmd.exe /d /s /c",
        ] {
            let command = format!("{shell} \"cargo.exe test\"");
            assert_eq!(display_command(&command), "cargo.exe test");
            assert_eq!(program(&command).as_deref(), Some("cargo"));
        }
        for kept in [
            "pwsh -File 'a.ps1'",
            "'pwsh -c ls'",
            "bash -l -c 'ls'",
            "bash -C 'a.sh'",
        ] {
            assert_eq!(display_command(kept), kept);
        }
    }
}
