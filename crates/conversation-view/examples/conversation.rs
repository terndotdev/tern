//! A whole conversation, with find over it and no server behind it:
//! `cargo run -p tern-conversation-view --example conversation`.
//!
//! It runs on the same state as the thread view, over a snapshot it holds: a
//! finished turn folded under its line with the card of what it changed, a
//! message whose text holds a thread's chip, a plan, a long message, a page,
//! the steps of the turn under way and an approval. A click opens a turn, a
//! group, a step or the long message, and answering the approval takes it
//! away. Find is open on `clamp`: Enter, Shift-Enter and the buttons step
//! through the matches and scroll to each, opening the row that hides one,
//! Escape and × close it, and Find opens it again. What a link, a fork, a
//! sign-in or a code block's Run would do prints, as there is no thread to
//! do it in.

use std::collections::HashMap;
use std::ops::Range;

use gpui_kit::component::button::Button;
use gpui_kit::component::text::TextViewState;
use gpui_kit::component::{ActiveTheme as _, Sizable as _, Theme, h_flex, v_flex};
use gpui_kit::*;
use serde_json::{Value, json};
use tern_conversation::Author;
use tern_conversation::file_links::{self, LinkItem};
use tern_conversation::mcp::MutedNotices;
use tern_conversation_view::conversation::{self, Conversation, Given};
use tern_conversation_view::find::{self, Find};
use tern_conversation_view::images::{ImageHost, Items, SentImages};
use tern_conversation_view::message_menu::{self, MessageTarget};
use tern_conversation_view::rows::{self, Changes, Row};
use tern_conversation_view::steps::{self, Need};
use tern_conversation_view::user_messages::{self, ScheduleLabels};
use tern_conversation_view::{answers, approvals, changes, chip_text, older, testing, turns};
use tern_l10n::Locale;
use tern_protocol::ids::{RunId, RuntimeRequestId, ScheduledTaskId, ThreadId, TurnItemId};
use tern_protocol::mcp::McpSignInStartInput;
use tern_protocol::thread::{
    ApprovalDecision, McpStartupFailure, ThreadProjection, ThreadStreamItem,
};
use tern_ui::text;

/// How far below the top the selected match's row lands, clear of the bar.
const MARGIN: Pixels = px(96.);

/// The conversation's items, in the order they came.
fn items() -> Vec<Value> {
    let (sender, title) = testing::SENDER;
    let log = (1..=16)
        .map(|line| format!("Line {line} of a log the user pasted."))
        .collect::<Vec<_>>()
        .join("\n");
    let asked = |id: &str, text: &str| {
        json!({
            "type": "user_message", "messageId": id, "inputIntent": "turn_start", "text": text,
        })
    };
    let ran = |input: &str, output: &str| json!({ "type": "command_execution", "input": input, "exitCode": 0, "output": output });
    let mut chips = asked(
        "chips",
        &format!("Does [{title}](tern-context://v1/thread/thread_1) name clamp too?"),
    );
    chips["context"] = json!({ "version": 1, "records": [{
        "kind": "thread", "type": "thread", "version": 1, "contextId": "thread_1",
        "label": title, "environmentId": "example", "threadId": sender, "title": title,
    }] });
    let mut running = ran("cargo clippy", "");
    running["status"] = json!("running");
    let conversation = [
        (
            "run-1",
            "asked",
            asked("asked", "Add clamp to [math.ts](src/math.ts), please."),
        ),
        (
            "run-1",
            "read",
            ran("cat src/math.ts", "export function sum() {}\n"),
        ),
        (
            "run-1",
            "tested",
            ran("cargo test clamp", "\u{1b}[32mok\u{1b}[0m 3 passed\n"),
        ),
        (
            "run-1",
            "answered",
            json!({
                "type": "assistant_message", "messageId": "answered", "text": testing::ANSWER,
            }),
        ),
        ("run-2", "chips", chips),
        (
            "run-2",
            "planned",
            json!({ "type": "proposed_plan", "markdown": testing::PLAN }),
        ),
        (
            "run-2",
            "page",
            json!({
                "type": "dynamic_tool", "toolName": "mcp__tern__html_render",
                "output": { "htmlRender": {
                    "attachmentId": "page", "title": "A chart the agent drew", "height": 120,
                } },
            }),
        ),
        (
            "run-3",
            "long",
            asked("long", &format!("{log}\nThe last line names clamp.")),
        ),
        ("run-3", "built", ran("cargo build", "Finished\n")),
        ("run-3", "linting", running),
    ];
    conversation
        .into_iter()
        .enumerate()
        .map(|(position, (run, id, content))| item(position, run, id, content))
        .collect()
}

/// The item `id` of `run`, with its own `content`.
fn item(position: usize, run: &str, id: &str, content: Value) -> Value {
    let mut item = json!({
        "id": id, "threadId": "thread", "runId": run, "ordinal": position,
        "status": "completed", "updatedAt": format!("2026-12-01T09:00:{position:02}Z"),
    });
    for (key, value) in content.as_object().into_iter().flatten() {
        item[key] = value.clone();
    }
    json!({
        "position": position, "visibility": "local",
        "sourceThreadId": "thread", "sourceItemId": id, "item": item,
    })
}

/// The turns: one that added the helper, one that planned, and the one under
/// way.
fn runs() -> Value {
    json!([
        {
            "id": "run-1", "ordinal": 1, "status": "completed", "userMessageId": "asked",
            "startedAt": "2026-12-01T09:00:00Z", "completedAt": "2026-12-01T09:00:48Z",
        },
        {
            "id": "run-2", "ordinal": 2, "status": "completed", "userMessageId": "chips",
            "startedAt": "2026-12-01T09:01:00Z", "completedAt": "2026-12-01T09:01:09Z",
        },
        {
            "id": "run-3", "ordinal": 3, "status": "running", "userMessageId": "long",
            "startedAt": testing::working_since().as_ref(),
        },
    ])
}

/// The thread as the server sends it, with an approval that waits.
fn snapshot() -> serde_json::Result<ThreadStreamItem> {
    let mut approval = item(
        10,
        "run-3",
        "asks",
        json!({
            "type": "approval_request", "requestId": "request-1", "requestKind": "command",
            "prompt": "cargo test --workspace",
            "reason": "Run the tests to check the new helper.",
        }),
    );
    serde_json::from_value(json!({
        "kind": "snapshot", "snapshotSequence": 0, "hasMoreHistory": false,
        "projection": {
            "thread": { "id": "thread" }, "runs": runs(), "attempts": [], "messages": [],
            "visibleTurnItems": items(), "turnItems": [approval["item"].take()],
            "runtimeRequests": [{
                "id": "request-1", "kind": "command", "status": "pending",
                "responseCapability": { "type": "live" },
            }],
        },
    }))
}

/// What the first turn changed, for the card after its last row.
fn turn_changes(projection: &ThreadProjection) -> HashMap<&TurnItemId, Changes> {
    let testing::TurnChanges {
        turn_count,
        files,
        additions,
        deletions,
    } = testing::CHANGES;
    let last = projection
        .visible_turn_items
        .iter()
        .map(|row| &row.item.id)
        .find(|id| id.0 == "answered");
    last.map(|last| {
        let changes = Changes {
            id: "changes-run-1".into(),
            turn_count,
            files,
            additions,
            deletions,
        };
        (last, changes)
    })
    .into_iter()
    .collect()
}

/// The conversation, with no composer under it.
struct Example {
    conversation: Conversation,
    sent: SentImages,
}

impl Example {
    fn new(snapshot: ThreadStreamItem, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut example = Self {
            conversation: Conversation::new(text::locale(cx), MutedNotices::default(), cx),
            sent: SentImages::default(),
        };
        example.conversation.thread.apply(snapshot);
        example.open_find(window, cx);
        example
    }

    fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.conversation.find = Some(Find::new(window, cx));
        conversation::Host::set_rows(self, cx);
        if let Some(find) = &mut self.conversation.find {
            find.set_query("clamp".to_owned(), None, window, cx);
            find.focus(window, cx);
        }
        self.search(cx);
    }

    fn search(&mut self, cx: &mut Context<Self>) {
        if let Some(find) = &mut self.conversation.find {
            find.search(None, cx);
        }
        self.show_hit(cx);
        cx.notify();
    }

    /// Opens what hides the selected match, its turn or its long message,
    /// and scrolls to its row.
    fn show_hit(&mut self, cx: &mut Context<Self>) {
        let Some((id, turn)) = self.conversation.find.as_ref().and_then(Find::hit_row) else {
            return;
        };
        if let Some(turn) = turn.cloned()
            && self.conversation.open_turn(turn)
        {
            conversation::Host::set_rows(self, cx);
        }
        let rows = self.conversation.rows();
        let Some(index) = rows.iter().position(|row| row.id() == &id) else {
            return;
        };
        if matches!(
            &rows[index],
            Row::Message {
                author: Author::User,
                ..
            }
        ) {
            self.conversation.open_message(index, cx);
        }
        self.conversation.scroller().update(cx, |scroller, cx| {
            scroller.scroll_to_item_below(index, MARGIN, cx);
        });
        cx.notify();
    }
}

impl conversation::Host for Example {
    fn conversation(&self) -> &Conversation {
        &self.conversation
    }

    fn conversation_mut(&mut self) -> &mut Conversation {
        &mut self.conversation
    }

    fn working(&self) -> bool {
        self.conversation.thread.is_working()
    }

    fn set_rows(&mut self, cx: &mut Context<Self>) {
        let given = Given {
            sent: Vec::new(),
            working: self.conversation.thread.is_working(),
            queue: false,
            rewinds: false,
            changes: turn_changes,
        };
        self.conversation.read::<Self>(given, cx);
        if let Some(find) = &mut self.conversation.find {
            find.refresh(cx);
        }
    }

    // The snapshot holds the whole thread, and the items all their details,
    // so there is none to ask a server for.
    fn fetch_older(&mut self, _: String, _: &mut Context<Self>) {}

    fn fetch_step(&mut self, _: TurnItemId, _: Need, _: &mut Context<Self>) {}
}

impl find::Host for Example {
    fn find_typed(&mut self, cx: &mut Context<Self>) {
        self.search(cx);
    }

    fn find_step(&mut self, delta: isize, cx: &mut Context<Self>) {
        let find = self.conversation.find.as_mut();
        if find.is_some_and(|find| find.step(delta)) {
            self.show_hit(cx);
        }
    }

    fn close_find(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.conversation.drop_find();
        cx.notify();
    }
}

impl older::Host for Example {
    fn load_older(&mut self, cx: &mut Context<Self>) {
        conversation::load_older(self, cx);
    }
}

impl rows::Host for Example {
    // No message waits in a queue here, so there is no such row to draw.
    fn render_queue(&self, _: &Entity<Self>, _: &Window, _: &App) -> AnyElement {
        div().into_any_element()
    }

    /// The page's place with its title, as a page is drawn in a web view of
    /// the app's.
    fn render_page(
        &self,
        _: &SharedString,
        title: &SharedString,
        height: f32,
        _: &Entity<Self>,
        cx: &App,
    ) -> AnyElement {
        let theme = cx.theme();
        h_flex()
            .h(px(height))
            .justify_center()
            .rounded_md()
            .border_1()
            .border_color(theme.border)
            .text_color(theme.muted_foreground)
            .child(title.clone())
            .into_any_element()
    }
}

impl turns::Host for Example {
    fn toggle_turn(&mut self, key: SharedString, cx: &mut Context<Self>) {
        conversation::toggle_turn(self, &key, cx);
    }

    fn stopping(&self) -> bool {
        false
    }
}

impl steps::Host for Example {
    fn toggle_step(&mut self, step: SharedString, need: Need, row: usize, cx: &mut Context<Self>) {
        conversation::toggle_step(self, step, need, row, cx);
    }

    fn toggle_group(&mut self, group: SharedString, cx: &mut Context<Self>) {
        conversation::toggle_group(self, &group, cx);
    }

    fn retry_restarted_run(&mut self, run: RunId, _: &mut Context<Self>) {
        println!("Continue {}", run.as_str());
    }

    fn sign_in(&mut self, target: McpSignInStartInput, _: Option<String>, _: &mut Context<Self>) {
        println!("Sign in to {}", target.server);
    }

    fn folder(&self) -> Option<SharedString> {
        None
    }

    fn text_size(_: &App) -> f32 {
        16.
    }

    fn mute_notices(server: &str, _: McpStartupFailure, _: &mut App) {
        println!("Hide the notices of {server}");
    }

    // The example has no Claude accounts to switch between.
    fn switch_account(_: &SharedString, _: &RunId, _: &App) -> Option<AnyElement> {
        None
    }
}

impl changes::Host for Example {
    fn show_changes(&mut self, turn_count: u64, _: &mut Context<Self>) {
        println!("Show the changes of turn {turn_count}");
    }

    /// The counts as plain text, as the Changes tab is another feature's.
    fn counts(additions: u64, deletions: u64, _: &App) -> AnyElement {
        format!("+{additions} −{deletions}").into_any_element()
    }
}

impl approvals::Host for Example {
    // An answer takes the approval away at once.
    fn responding(&self, _: &RuntimeRequestId) -> bool {
        false
    }

    fn respond(
        &mut self,
        request: RuntimeRequestId,
        decision: ApprovalDecision,
        cx: &mut Context<Self>,
    ) {
        println!("Answer {} with {decision:?}", request.0);
        if let Some(projection) = &mut self.conversation.thread.projection {
            projection
                .runtime_requests
                .retain(|pending| pending.id != request);
        }
        conversation::Host::set_rows(self, cx);
    }
}

impl message_menu::Host for Example {
    // The `messages` example opens the menu itself.
    fn open_message_menu(
        &mut self,
        target: MessageTarget,
        _: Option<SharedString>,
        _: String,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) {
        println!("Open the menu of \"{}\"", target.text);
    }

    fn link_items(_: &str, _: &App) -> Vec<LinkItem> {
        file_links::link_items(None, None, false)
    }

    fn act_on_link(href: &str, item: LinkItem, _: &mut Window, _: &mut App) {
        println!("{item:?} on {href}");
    }
}

impl ImageHost for Example {
    // No message or step here holds an image, so there is none to open.
    fn open_viewer(&mut self, _: Items, _: usize, _: &mut Window, _: &mut Context<Self>) {}

    fn open_image_menu(
        &mut self,
        _: Items,
        _: usize,
        _: bool,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) {
    }

    fn sent_images(&self) -> &SentImages {
        &self.sent
    }
}

impl user_messages::Host for Example {
    fn toggle(&mut self, key: SharedString, row: usize, cx: &mut Context<Self>) {
        conversation::toggle_step(self, key, Need::Nothing, row, cx);
    }

    fn pause_following_tail(&self, cx: &App) {
        self.conversation.pause_following_tail(cx);
    }

    fn remeasure_row(&mut self, row: usize, cx: &mut Context<Self>) {
        self.conversation.remeasure_row(row, cx);
        cx.notify();
    }

    fn ask_rewind(
        &mut self,
        turn_count: u64,
        _: SharedString,
        _: &mut Window,
        _: &mut Context<Self>,
    ) {
        println!("Rewind to turn {turn_count}");
    }

    fn text_size(_: &App) -> f32 {
        16.
    }

    fn thread_title(thread: &ThreadId, _: &App) -> Option<String> {
        let (sender, title) = testing::SENDER;
        (thread.as_str() == sender).then(|| title.to_owned())
    }

    fn open_thread(thread: ThreadId, _: &mut Window, _: &mut App) {
        println!("Open the thread {}", thread.as_str());
    }

    // No message here comes from a schedule.
    fn task_title(_: &ScheduledTaskId, _: &App) -> Option<String> {
        None
    }

    fn open_scheduled_tasks(_: &mut Window, _: &mut App) {}

    fn schedule_labels(_: &App) -> ScheduleLabels {
        ScheduleLabels {
            message: "Automation",
            open_task: "Open task",
        }
    }

    /// The one mention the example's messages hold, as the composer shows it.
    fn show_mentions(text: &str) -> (String, Vec<Range<usize>>) {
        let (mention, name) = ("[math.ts](src/math.ts)", "math.ts");
        match text.split_once(mention) {
            Some((before, after)) => (
                format!("{before}{name}{after}"),
                std::iter::once(before.len()..before.len() + name.len()).collect(),
            ),
            None => (text.to_owned(), Vec::new()),
        }
    }
}

impl chip_text::Host for Example {
    fn open_attachment(&mut self, _: String, file_name: String, _: &mut Context<Self>) {
        println!("Open {file_name}");
    }

    fn open_link(href: &str, _: bool, _: &mut Window, _: &mut App) {
        println!("Open {href}");
    }

    fn size_label(bytes: u64, _: Locale) -> String {
        format!("{} KB", bytes.div_ceil(1024))
    }
}

impl answers::Host for Example {
    fn folder(&self) -> Option<SharedString> {
        None
    }

    fn kept_text(&self, id: &SharedString) -> Option<Entity<TextViewState>> {
        self.conversation.kept_text(id)
    }

    fn run_in_terminal(&mut self, command: String, _: &mut Context<Self>) {
        println!("Run {command} in a terminal");
    }

    fn chat_diagrams(_: &App) -> bool {
        true
    }

    fn fork(&mut self, thread: ThreadId, run: RunId, _: &mut Context<Self>) {
        println!("Fork {} from {}", thread.as_str(), run.as_str());
    }

    fn link_clicked(href: &SharedString, _: &ClickEvent, _: &mut Window, _: &mut App) {
        println!("Open {href}");
    }
}

impl Render for Example {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = conversation::body(self, Some(px(680.)), None, cx);
        let bar = self.conversation.find_bar(Empty, cx);
        let open = (!self.conversation.find_open()).then(|| {
            h_flex().p_2().child(
                Button::new("open-find")
                    .xsmall()
                    .label("Find")
                    .on_click(cx.listener(|example, _, window, cx| example.open_find(window, cx))),
            )
        });
        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(body)
                    .children(bar),
            )
            .children(open)
    }
}

fn main() {
    let snapshot = match snapshot() {
        Ok(snapshot) => snapshot,
        Err(error) => {
            eprintln!("Could not read the example's conversation. Check its format: {error}");
            std::process::exit(1);
        }
    };
    gpui_kit::application()
        .with_assets(tern_ui::assets::AppAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            cx.set_global(text::SystemLocale(text::system_locale()));
            cx.set_global(text::ChosenLocale(None));
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(760.), px(720.)),
                    cx,
                ))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                tern_ui::theme::install(cx);
                Theme::sync_system_appearance(Some(window), cx);
                tern_ui::surfaces::apply_backdrop(cx);
                cx.new(|cx| Example::new(snapshot, window, cx))
            })
            .unwrap_or_else(|error| {
                eprintln!(
                    "Could not open the example window. Check your display and try again. {error}"
                );
                std::process::exit(1);
            });
            cx.activate(true);
        });
}
