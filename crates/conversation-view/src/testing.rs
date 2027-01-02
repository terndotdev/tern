//! Steps as an agent takes them, the lines a turn opens with, a plan,
//! answers, a turn's changes, approvals, the user's messages with their
//! images and chips, a question and a queue, with no thread behind them, for
//! tests and the examples. Behind the `testing` feature.

use std::collections::{HashMap, HashSet};
use std::io::Cursor;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::{Image, ImageFormat, IntoElement as _, SharedString, px};
use tern_conversation::facts::Silence;
use tern_conversation::file_links;
use tern_conversation::mcp::NoticeState;
use tern_conversation::questions::ActiveQuestion;
use tern_conversation::timeline::{Tone, WorkStatus};
use tern_conversation::user_message::{Attribution, SteerMark};
use tern_conversation::work_log::Action;
use tern_conversation::{QueuedMessage, Sender};
use tern_protocol::ids::{ProviderThreadId, RunId, RuntimeRequestId, ScheduledTaskId, ThreadId};
use tern_protocol::mcp::McpSignInStartInput;
use tern_protocol::thread::{
    ApprovalDecision, ApprovalOption, McpStartupFailure, RuntimeRequestKind, UserInputOption,
    UserInputQuestion,
};
use tern_ui::Sends;

use crate::Uses;
use crate::chip_text::{ChipText, MessageChip};
use crate::conversation::{Ask, Look};
use crate::images::{Images, SentImage, SentImageRef, SentImages};
use crate::message_chips::chip_link;
use crate::queue;
use crate::rows::{Kept, RowAsk, RowContext, Titles};
use crate::sent_images::ratio;
use crate::user_messages::ScheduleLabels;

use crate::steps::{
    CommandText, Group, GroupShape, Step, StepDetail, StepInput, StepRetry, StepSignIn,
};

/// What stands for the other features, which are not there: what would open
/// elsewhere prints, and what they draw is plain text.
pub fn uses() -> Uses {
    Uses {
        changes: |_| HashMap::new(),
        counts: |additions, deletions, _| format!("+{additions} −{deletions}").into_any_element(),
        switch_account: Box::new(|_, _, _| None),
        mute_notices: |server, _, _| println!("Hide the notices of {server}"),
        task_title: Box::new(|task, _| {
            let (id, title) = TASK;
            (task.0 == id).then(|| title.to_owned())
        }),
        open_scheduled_tasks: |_, _| println!("Open the scheduled tasks"),
        schedule_labels: |_| ScheduleLabels {
            message: "Automation",
            open_task: "Open task",
        },
        queue: |_| queue::Words {
            labels: QUEUE_LABELS,
            steer_shortcut: Some("⌘↵".to_owned()),
            edit_shortcut: Some("⌥↑".to_owned()),
        },
        show_mentions,
        size_label: |bytes, _| format!("{} KB", bytes.div_ceil(1024)),
        link_items: Box::new(|_, _| file_links::link_items(None, None, false)),
    }
}

/// What the queue says, in the composer's words.
const QUEUE_LABELS: queue::Labels = queue::Labels {
    send_now: "Send now",
    send_now_start_tooltip: |_| "Start this message's run now".to_owned(),
    send_now_steer_tooltip: |_| "Send into the run under way".to_owned(),
    saving: "Saving",
    editing_in_composer: "Editing in the composer",
    cancel: "Cancel",
    edit_in_composer: |_| "Edit in the composer".to_owned(),
    remove_from_queue: "Remove from queue",
    show_all_queued: |count| format!("Show all {count} queued"),
    show_fewer: "Show fewer",
    edit_blocked: "Answer the question first",
};

/// How a conversation looks as tern is installed.
pub const LOOK: Look = Look {
    width: Some(px(680.)),
    text_size: 16.,
    diagrams: true,
    rail: true,
};

/// The title of the one thread there is, whose agent sent a message.
pub fn titles() -> Titles {
    let (sender, title) = SENDER;
    Rc::new(HashMap::from([(ThreadId(sender.into()), title.into())]))
}

/// What rows share that nothing opened yet, whose asks `asks` hears.
pub fn row_context(asks: Sends<RowAsk>) -> RowContext {
    RowContext {
        uses: Arc::new(uses()),
        titles: titles(),
        asks,
        images: Images::alone(SentImages::default()),
        folder: None,
        texts: Kept::default(),
        expanded: Rc::default(),
        text_size: LOOK.text_size,
        diagrams: LOOK.diagrams,
        stopping: false,
        silence: None,
        responding: Rc::default(),
    }
}

/// Prints what a window would do, where there is none to do it in.
pub fn tell(ask: &Ask) {
    match ask {
        Ask::Respond { request, decision } => {
            println!("Answer {} with {decision:?}", request.as_str());
        }
        Ask::Rewind { text, .. } => println!("Rewind to before \"{text}\""),
        Ask::Fork(thread, run) => println!("Fork {} from {}", thread.as_str(), run.as_str()),
        Ask::RunInTerminal(command) => println!("Run {command} in a terminal"),
        Ask::OpenAttachment(id, name) => println!("Open {name}, the attachment {id}"),
        Ask::OpenThread(thread) => println!("Open the thread {}", thread.as_str()),
        Ask::OpenLink { href, other_way } => {
            let way = if *other_way { " the other way" } else { "" };
            println!("Open the link {href}{way}");
        }
        Ask::ActOnLink(href, item) => println!("{item:?} on {href}"),
        Ask::ShowChanges(turn) => println!("Show what turn {turn} changed"),
        Ask::ChangeProjectFolder => println!("Change the project's folder"),
        Ask::McpSignIn(target, _) => println!("Sign in to {}", target.server),
        Ask::Menu(..) => println!("Open a menu"),
        Ask::Fail(why) => println!("{why}"),
        Ask::SendQueued(run) => println!("Send {} now", run.as_str()),
        Ask::EditQueued(run) => println!("Edit {}", run.as_str()),
        Ask::CancelEdit => println!("End the edit"),
        Ask::CancelQueued(run) => println!("Remove {}", run.as_str()),
        // There is no server behind it.
        Ask::Fetch(_) | Ask::Send(_) | Ask::Echoed(_) => {}
    }
}

/// Each `[name](path)` as its name, as the composer shows a file mention.
fn show_mentions(text: &str) -> (String, Vec<Range<usize>>) {
    let mut shown = String::with_capacity(text.len());
    let mut names = Vec::new();
    let mut rest = text;
    while let Some(open) = rest.find('[') {
        let Some((name, after)) = rest[open + 1..].split_once("](") else {
            break;
        };
        let Some(close) = after.find(')') else {
            break;
        };
        shown.push_str(&rest[..open]);
        let start = shown.len();
        shown.push_str(name);
        names.push(start..shown.len());
        rest = &after[close + 1..];
    }
    shown.push_str(rest);
    (shown, names)
}

/// What a test run printed, in its colors.
const TEST_OUTPUT: &str = "\u{1b}[1mRUN\u{1b}[0m  v1.6.0 /workspace/sample\n\n \u{1b}[32m✓\u{1b}[0m src/math.test.ts \u{1b}[2m(12 tests)\u{1b}[0m 4ms\n\n\u{1b}[1m Test Files \u{1b}[0m \u{1b}[1;32m1 passed\u{1b}[0m \u{1b}[2m(1)\u{1b}[0m\n";

/// A diff of one file, as an edit shows it.
const DIFF: &str = "--- a/src/math.ts\n+++ b/src/math.ts\n@@ -1,3 +1,7 @@\n export function sum(a: number, b: number) {\n   return a + b;\n }\n+\n+export function clamp(value: number, low: number, high: number) {\n+  return Math.min(Math.max(value, low), high);\n+}\n";

/// A step that did what it was asked, with nothing else to offer.
fn step(id: &str, label: &str, action: Action, detail: Option<StepDetail>) -> Step {
    Step {
        id: id.to_owned().into(),
        label: label.to_owned().into(),
        action,
        failed: false,
        detail,
        fetch: false,
        status: WorkStatus::Completed,
        tone: Tone::Tool,
        server: None,
        sign_in: None,
        mute: None,
        usage_limit: None,
        folder_missing: false,
        retry: None,
    }
}

/// One step, shown as it is.
fn single(step: Step) -> Group {
    Group {
        id: step.id.clone(),
        steps: [step].into(),
        shape: GroupShape::Single,
        open: false,
        images: [].into(),
    }
}

/// A turn's steps: the turn under way on the command it runs, a finished
/// group open to its steps with one that failed, a closed group of edits,
/// an edit, a thought, an MCP tool call with an app tern cannot show, a
/// sign-in notice whose notices can be hidden, an error a retry continues,
/// and a declined command.
pub fn groups() -> Vec<Group> {
    let running = Step {
        status: WorkStatus::InProgress,
        ..step(
            "live-test",
            "cargo test",
            Action::Command,
            Some(StepDetail::Command {
                input: "cargo test".into(),
                output: None,
            }),
        )
    };
    let read = step(
        "live-read",
        "Read Cargo.toml",
        Action::Read,
        Some(StepDetail::Code(
            "[package]\nname = \"sample\"\nversion = \"0.1.0\"\n".into(),
        )),
    );
    let tests = step(
        "summary-test",
        "vp test run",
        Action::Command,
        Some(StepDetail::Command {
            input: "vp test run".into(),
            output: Some(CommandText::finished(None, TEST_OUTPUT)),
        }),
    );
    let lint = Step {
        failed: true,
        status: WorkStatus::Failed,
        ..step(
            "summary-lint",
            "vp lint",
            Action::Command,
            Some(StepDetail::Command {
                input: "vp lint".into(),
                output: Some(CommandText::finished(
                    None,
                    "src/math.ts:6:3  error  Missing return type\n",
                )),
            }),
        )
    };
    let tasks = step(
        "summary-tasks",
        "Tasks 2/3",
        Action::Update,
        Some(StepDetail::Lines(
            "✓ Read the package manifest\n✓ Add a clamp helper\n○ Run the tests".into(),
        )),
    );
    let edits = ["src/math.ts", "src/index.ts"].map(|path| {
        step(
            &format!("edit-{path}"),
            &format!("Edited {path}"),
            Action::Edit,
            None,
        )
    });
    let tool = Step {
        server: Some("notion".into()),
        ..step(
            "tool-search",
            "search",
            Action::Mcp,
            Some(StepDetail::Tool {
                input: StepInput::Fields(
                    [("query", "Q4 roadmap"), ("limit", "5")]
                        .map(|(key, value)| (key.into(), value.into()))
                        .into(),
                ),
                output: Some("Found 2 pages:\n- Q4 roadmap\n- Roadmap archive".into()),
                app: true,
            }),
        )
    };
    let sign_in = Step {
        tone: Tone::Info,
        status: WorkStatus::Idle,
        sign_in: Some(StepSignIn {
            target: McpSignInStartInput {
                thread_id: ThreadId("thread-1".to_owned()),
                provider_thread_id: ProviderThreadId("provider-thread-1".to_owned()),
                server: "linear".to_owned(),
            },
            notice_at: Some("2026-12-18T09:00:00.000Z".to_owned()),
            state: NoticeState::Needed,
        }),
        mute: Some(("linear".into(), McpStartupFailure::SignIn)),
        ..step(
            "notice-sign-in",
            "The linear MCP server needs you to sign in.",
            Action::Update,
            None,
        )
    };
    let restarted = Step {
        tone: Tone::Error,
        status: WorkStatus::Failed,
        retry: Some(StepRetry {
            run: RunId("run-2".to_owned()),
            pending: false,
        }),
        ..step(
            "notice-restart",
            "The server restarted, so the turn stopped.",
            Action::Update,
            None,
        )
    };
    let declined = Step {
        status: WorkStatus::Declined,
        failed: true,
        ..step(
            "declined-push",
            "git push --force",
            Action::Command,
            Some(StepDetail::Command {
                input: "git push --force".into(),
                output: None,
            }),
        )
    };
    vec![
        Group {
            id: read.id.clone(),
            steps: [read, running].into(),
            shape: GroupShape::Live {
                label: "Running cargo test".into(),
                action: Action::Command,
                running: true,
            },
            open: false,
            images: [].into(),
        },
        Group {
            id: tests.id.clone(),
            steps: [tasks, tests, lint].into(),
            shape: GroupShape::Summary {
                text: "Ran 2 commands and updated the tasks".into(),
                failed: 1,
                action: None,
            },
            open: true,
            images: [].into(),
        },
        Group {
            id: edits[0].id.clone(),
            steps: edits.into(),
            shape: GroupShape::Summary {
                text: "Edited 2 files".into(),
                failed: 0,
                action: Some(Action::Edit),
            },
            open: false,
            images: [].into(),
        },
        single(step(
            "edit-diff",
            "Edited src/math.ts",
            Action::Edit,
            Some(StepDetail::Diff(DIFF.into())),
        )),
        single(Step {
            tone: Tone::Thinking,
            ..step(
                "thought",
                "The user wants a clamp helper beside sum.",
                Action::Thinking,
                Some(StepDetail::Text(
                    "The user wants a **clamp** helper beside `sum`, then the tests.".into(),
                )),
            )
        }),
        single(tool),
        single(sign_in),
        single(restarted),
        single(declined),
    ]
}

/// The steps of [`groups`] that start open to their detail.
pub fn expanded() -> HashSet<SharedString> {
    ["summary-test", "summary-lint", "edit-diff", "tool-search"]
        .into_iter()
        .map(SharedString::from)
        .collect()
}

/// A finished turn's line: the key it opens by, its label and whether it is
/// open.
#[derive(Debug, Clone, PartialEq)]
pub struct TurnLine {
    pub key: SharedString,
    pub label: SharedString,
    pub open: bool,
}

/// Two finished turns, the first folded and the second open, as the work
/// log labels them in English.
pub fn turn_lines() -> Vec<TurnLine> {
    [
        ("turn-1", "Worked for 1m 4s", false),
        ("turn-2", "You stopped after 12s", true),
    ]
    .into_iter()
    .map(|(key, label, open)| TurnLine {
        key: key.into(),
        label: label.into(),
        open,
    })
    .collect()
}

/// When the turn under way started: 64 seconds ago, as the server writes
/// it.
pub fn working_since() -> SharedString {
    let since = jiff::Timestamp::now() - jiff::SignedDuration::from_secs(64);
    since.to_string().into()
}

/// An agent that stopped answering three minutes ago, then one with a name
/// too long for its line, then none again.
pub fn next_silence(shown: Option<Silence>) -> Option<Silence> {
    const NAMES: [&str; 2] = [
        "Oh My Pi",
        "Oh My Pi on the shared workstation in the small meeting room, with the \
         experimental local models and the longer context window",
    ];
    let next = shown.map_or(0, |shown| {
        NAMES
            .iter()
            .take_while(|name| **name != shown.agent)
            .count()
            + 1
    });
    let since = jiff::Timestamp::now() - jiff::SignedDuration::from_mins(3);
    NAMES.get(next).map(|name| Silence {
        agent: (*name).to_owned(),
        since: since.to_string(),
    })
}

/// A plan the agent proposed, with a list and inline code.
pub const PLAN: &str = "1. Read `src/math.ts` and its tests.\n2. Add a `clamp` helper beside `sum`.\n3. Run `vp test run` and fix what fails.\n";

/// An answer with a heading, a list, a table, a shell command a code block
/// can run, Rust code and a Mermaid diagram.
pub const ANSWER: &str = "## Done\n\nI added **`clamp`** to `src/math.ts`:\n\n- it takes a value and its bounds\n- it returns the bound the value passes\n\n| Function | Tests |\n| --- | --- |\n| `sum` | 4 |\n| `clamp` | 3 |\n\nRun the tests again with:\n\n```sh\nvp test run\n```\n\n```rust\nfn clamp(value: i32, low: i32, high: i32) -> i32 {\n    value.max(low).min(high)\n}\n```\n\n```mermaid\nflowchart LR\n  value --> clamp --> result\n```\n";

/// A short answer that closes its response, with a link, and the time it
/// last changed.
pub const CLOSING_ANSWER: &str = "I ran the tests again and all **15** pass. The [changelog](https://example.com/changelog) lists what changed.";

/// The time [`CLOSING_ANSWER`] last changed, as the row shows it.
pub const ANSWER_TIME: &str = "9:41 AM";

/// An answer the user stopped before it completed, and its status.
pub const UNFINISHED_ANSWER: (&str, &str) = (
    "I started on the chart but stopped before `out/region.png` was written.",
    "interrupted",
);

/// Where a fork from [`CLOSING_ANSWER`] starts.
pub fn fork() -> (ThreadId, RunId) {
    (ThreadId("thread".to_owned()), RunId("run-1".to_owned()))
}

/// What a turn changed in the files, as its card counts it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TurnChanges {
    pub turn_count: u64,
    pub files: u64,
    pub additions: u64,
    pub deletions: u64,
}

/// A turn that changed three files.
pub const CHANGES: TurnChanges = TurnChanges {
    turn_count: 2,
    files: 3,
    additions: 1222,
    deletions: 10,
};

/// An approval the provider waits on, as its row takes it.
#[derive(Debug, Clone, PartialEq)]
pub struct Approval {
    pub request: RuntimeRequestId,
    pub kind: RuntimeRequestKind,
    pub prompt: Option<SharedString>,
    pub server: Option<&'static str>,
    pub reason: Option<SharedString>,
    pub options: Vec<ApprovalOption>,
    pub can_respond: bool,
}

/// The choices a request brings when it brings none of its own, in English.
fn usual_options() -> Vec<ApprovalOption> {
    [
        (ApprovalDecision::Cancel, "Cancel"),
        (ApprovalDecision::Decline, "Decline"),
        (
            ApprovalDecision::AcceptForSession,
            "Always allow this session",
        ),
        (ApprovalDecision::Accept, "Approve"),
    ]
    .into_iter()
    .map(|(decision, label)| ApprovalOption {
        decision,
        label: label.to_owned(),
        warning: None,
    })
    .collect()
}

/// Three approvals: a command with the agent's reason, tern's own tool,
/// which reads as a sentence beside its server, and a file change whose
/// provider is gone.
pub fn approvals() -> Vec<Approval> {
    vec![
        Approval {
            request: RuntimeRequestId("request-1".to_owned()),
            kind: RuntimeRequestKind::Command,
            prompt: Some("cargo test --workspace".into()),
            server: None,
            reason: Some("Run the tests to check the new helper.".into()),
            options: usual_options(),
            can_respond: true,
        },
        Approval {
            request: RuntimeRequestId("request-2".to_owned()),
            kind: RuntimeRequestKind::McpElicitation,
            prompt: Some("Send a message to the thread \"Release notes\"?".into()),
            server: Some("tern"),
            reason: None,
            options: usual_options(),
            can_respond: true,
        },
        Approval {
            request: RuntimeRequestId("request-3".to_owned()),
            kind: RuntimeRequestKind::FileChange,
            prompt: Some("src/math.ts".into()),
            server: None,
            reason: None,
            options: usual_options(),
            can_respond: false,
        },
    ]
}

/// A message of the user's, as its row takes it.
#[derive(Debug, Clone, PartialEq)]
pub struct UserMessage {
    pub id: SharedString,
    pub text: SharedString,
    pub attachments: Option<SharedString>,
    pub rewind: Option<(ThreadId, u64)>,
    pub time: Option<SharedString>,
    pub scheduled_task: Option<ScheduledTaskId>,
    pub attribution: Option<Attribution>,
    pub sender: Option<(ThreadId, Option<SharedString>, bool)>,
    pub steer: Option<SteerMark>,
    /// The images it carries, above its bubble.
    pub images: Vec<SentImageRef>,
    /// Its text with its chips, for a message whose context links show as
    /// chips.
    pub chips: Option<ChipText>,
}

/// The thread another agent's message in [`user_messages`] came from, and
/// its title.
pub const SENDER: (&str, &str) = ("sender", "Release notes");

/// The scheduled task a prompt in [`user_messages`] came from, and its
/// title.
pub const TASK: (&str, &str) = ("task-deploy", "Deploy hook");

/// A message of the user's that says `text`, sent by the user.
fn user_message(id: &str, text: &str) -> UserMessage {
    UserMessage {
        id: id.to_owned().into(),
        text: text.to_owned().into(),
        attachments: None,
        rewind: None,
        time: Some(ANSWER_TIME.into()),
        scheduled_task: None,
        attribution: None,
        sender: None,
        steer: None,
        images: Vec::new(),
        chips: None,
    }
}

/// The images `message` carries, named in turn.
fn images(message: &str, count: usize) -> Vec<SentImageRef> {
    let names = ["screenshot.png", "diagram.png", "photo.png"];
    (0..count)
        .map(|index| SentImageRef {
            id: format!("{message}-{index}").into(),
            name: names[index % names.len()].into(),
        })
        .collect()
}

/// A message's text with an image's chip, a file's, a thread's (the thread
/// of [`SENDER`]) and a file mention's.
fn chip_text() -> ChipText {
    let (sender, title) = SENDER;
    let chips = [
        MessageChip::Image {
            attachment: "chips-0".into(),
            name: "screenshot.png".into(),
            size: "12 KB".into(),
        },
        MessageChip::File {
            attachment: "chips-file".into(),
            file_name: "notes.md".into(),
            name: "notes.md".into(),
            size: "1 KB".into(),
        },
        MessageChip::Thread {
            thread: ThreadId(sender.to_owned()),
            title: title.into(),
        },
        MessageChip::Mention {
            name: "totals.rs".into(),
        },
    ];
    let source = format!(
        "Compare {} with {}, as {} did, and check {} please.",
        chip_link(0, "screenshot.png"),
        chip_link(1, "notes.md"),
        chip_link(2, title),
        chip_link(3, "totals.rs"),
    );
    ChipText::new(source.into(), chips.into())
}

/// A gradient in the hue of `blue`, `width` by `height`, as a PNG.
fn gradient(width: u32, height: u32, blue: u8) -> Vec<u8> {
    let image = image::RgbImage::from_fn(width, height, |x, y| {
        image::Rgb([(x * 255 / width) as u8, (y * 255 / height) as u8, blue])
    });
    let mut png = Vec::new();
    // Encoding in memory does not fail; should it, the empty image shows
    // as one that did not load.
    if image
        .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
        .is_err()
    {
        png.clear();
    }
    png
}

/// The images of [`user_messages`] as fetched: each loaded, but for the
/// second of three, which did not load, and the two still loading.
pub fn sent_images() -> SentImages {
    let mut fetched = HashMap::new();
    let loaded = [
        ("images-one", 1),
        ("images-three", 3),
        ("images-five", 5),
        ("chips", 1),
    ];
    for (message, count) in loaded {
        for (index, image) in images(message, count).into_iter().enumerate() {
            let (width, height) = if index % 2 == 0 { (96, 64) } else { (64, 96) };
            let png = gradient(width, height, 40 + 40 * index as u8);
            let state = if message == "images-three" && index == 1 {
                SentImage::Failed
            } else {
                let ratio = ratio(&png);
                SentImage::Ready(Arc::new(Image::from_bytes(ImageFormat::Png, png)), ratio)
            };
            fetched.insert(image.id, state);
        }
    }
    for image in images("images-loading", 2) {
        fetched.insert(image.id, SentImage::Loading);
    }
    SentImages::new(fetched)
}

/// Text long enough to fold, as a pasted log is.
fn long_text() -> String {
    (1..=16)
        .map(|line| format!("Line {line} of a long message the user pasted into the composer."))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The user's messages: one that rewinds, one with a file mention and an
/// attachment, a long one that folds, two steers, another agent's message,
/// one from another agent on a linked server, a schedule's prompt, a short
/// message the server sent and a long one that folds to a line, then one
/// with an image, three with one that did not load, five with no text, two
/// still loading, and one whose text holds chips.
pub fn user_messages() -> Vec<UserMessage> {
    let (sender, _) = SENDER;
    let (task, _) = TASK;
    vec![
        UserMessage {
            rewind: Some((ThreadId("example".to_owned()), 1)),
            ..user_message("short", "Add a totals column to the report.")
        },
        UserMessage {
            attachments: Some("notes.txt".into()),
            ..user_message(
                "mention",
                "Look at [math.ts](./src/math.ts) before you change the totals.",
            )
        },
        user_message("long", &long_text()),
        UserMessage {
            steer: Some(SteerMark {
                promoted: false,
                unread: false,
            }),
            ..user_message("steer", "Use the tax rate from the settings.")
        },
        UserMessage {
            steer: Some(SteerMark {
                promoted: false,
                unread: true,
            }),
            ..user_message("steer-unread", "And round to two places.")
        },
        UserMessage {
            attribution: Some(Attribution::Agent),
            sender: Some((ThreadId(sender.to_owned()), None, false)),
            ..user_message(
                "agent",
                "Please review the release notes draft and tell me what is missing.",
            )
        },
        UserMessage {
            attribution: Some(Attribution::Agent),
            sender: Some((
                ThreadId("remote".to_owned()),
                Some("Remote build".into()),
                true,
            )),
            ..user_message("linked", "Can you check the build on your machine?")
        },
        UserMessage {
            attribution: Some(Attribution::Automation),
            scheduled_task: Some(ScheduledTaskId(task.to_owned())),
            ..user_message(
                "automation",
                "Run the deploy checks and report what failed.",
            )
        },
        UserMessage {
            attribution: Some(Attribution::Server),
            ..user_message("server", "The server restarted the turn.")
        },
        UserMessage {
            attribution: Some(Attribution::Server),
            ..user_message("server-long", &long_text())
        },
        UserMessage {
            images: images("images-one", 1),
            ..user_message("images-one", "Here is the screenshot of the report.")
        },
        UserMessage {
            images: images("images-three", 3),
            ..user_message("images-three", "Three shots from the run.")
        },
        UserMessage {
            images: images("images-five", 5),
            ..user_message("images-five", "")
        },
        UserMessage {
            images: images("images-loading", 2),
            ..user_message("images-loading", "Two more on the way.")
        },
        UserMessage {
            images: images("chips", 1),
            chips: Some(chip_text()),
            ..user_message("chips", "Compare screenshot.png with notes.md.")
        },
    ]
}

/// The question a provider waits on: the second of two, with a choice of
/// one of two options. With `multi`, it takes several.
pub fn question(multi: bool) -> ActiveQuestion {
    let option = |label: &str, description: &str| UserInputOption {
        label: label.to_owned(),
        description: description.to_owned(),
        value: None,
    };
    ActiveQuestion {
        request: RuntimeRequestId("request-question".to_owned()),
        index: 1,
        count: 2,
        question: UserInputQuestion {
            id: "schema".to_owned(),
            header: "Schema".to_owned(),
            question: "Should the report prefer strict schemas or UI flexibility?".to_owned(),
            options: vec![
                option(
                    "Strict schemas (Recommended)",
                    "Validate each row before it shows.",
                ),
                option("UI flexibility", "Show rows as they come."),
            ],
            multi_select: Some(multi),
            allow_custom_answer: None,
            initial_answer: None,
            required: None,
        },
        can_respond: true,
    }
}

/// A message waiting in the queue, as the thread holds it.
#[derive(Debug, Clone, PartialEq)]
pub struct Queued {
    pub run: RunId,
    pub text: String,
    /// The run under way it joins on Send now, when it can.
    pub steer_into: Option<RunId>,
    /// Whether Send now starts its own run, as no run is under way.
    pub starts_now: bool,
    pub attribution: Option<Attribution>,
    pub scheduled_task: Option<ScheduledTaskId>,
    /// For a message an agent sent, its thread.
    pub sender: Option<ThreadId>,
}

impl Queued {
    /// The message as the queue shows it.
    pub fn message(&self) -> QueuedMessage<'_> {
        QueuedMessage {
            run: &self.run,
            text: &self.text,
            attachments: Vec::new(),
            steer_into: self.steer_into.as_ref(),
            starts_now: self.starts_now,
            attribution: self.attribution,
            scheduled_task: self.scheduled_task.as_ref(),
            sender: self.sender.as_ref().map(|thread| Sender {
                thread,
                title: None,
                linked: false,
            }),
        }
    }
}

/// A queue behind the run under way: two of the user's messages, another
/// agent's, a schedule's prompt and one that waits for the run to end, so
/// it folds to its first two.
pub fn queue() -> Vec<Queued> {
    let under_way = RunId("run-under-way".to_owned());
    let queued = |run: &str, text: &str| Queued {
        run: RunId(run.to_owned()),
        text: text.to_owned(),
        steer_into: Some(under_way.clone()),
        starts_now: false,
        attribution: None,
        scheduled_task: None,
        sender: None,
    };
    let (sender, _) = SENDER;
    let (task, _) = TASK;
    vec![
        queued("run-tests", "Then run the tests."),
        queued("run-changelog", "Also add a line to the changelog."),
        Queued {
            attribution: Some(Attribution::Agent),
            sender: Some(ThreadId(sender.to_owned())),
            ..queued(
                "run-agent",
                "Please review the release notes draft and tell me what is missing.",
            )
        },
        Queued {
            attribution: Some(Attribution::Automation),
            scheduled_task: Some(ScheduledTaskId(task.to_owned())),
            ..queued(
                "run-schedule",
                "Run the deploy checks and report what failed.",
            )
        },
        Queued {
            steer_into: None,
            ..queued("run-later", "Write the summary once the run ends.")
        },
    ]
}

/// A message just sent to the queue, which the server does not hold yet:
/// its key and its text.
pub const SENDING: (&str, &str) = ("sending", "And bump the version.");
