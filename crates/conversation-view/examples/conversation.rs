//! A whole conversation, with find over it and no server behind it:
//! `cargo run -p tern-conversation-view --example conversation`.
//!
//! Its rows are read from thread items as the thread view reads them: a
//! finished turn folded under its line with the card of what it changed, a
//! message whose text holds a thread's chip, a plan, a long message, a page,
//! the steps of the turn under way and an approval. A click opens a turn, a
//! group, a step or the long message, and answering the approval takes it
//! away. Find is open on `clamp`: Enter, Shift-Enter and the buttons step
//! through the matches and scroll to each, opening the row that hides one,
//! Escape and × close it, and Find opens it again. What a link, a fork, a
//! sign-in or a code block's Run would do prints, as there is no thread to
//! do it in.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::rc::Rc;

use gpui_kit::component::button::Button;
use gpui_kit::component::text::TextViewState;
use gpui_kit::component::{ActiveTheme as _, Sizable as _, Theme, h_flex, v_flex};
use gpui_kit::*;
use serde_json::{Value, json};
use tern_conversation::file_links::{self, LinkItem};
use tern_conversation::mcp::Notices;
use tern_conversation::{Author, PendingApproval, timeline, work_log};
use tern_conversation_view::find::{self, Find};
use tern_conversation_view::images::{ImageHost, Items, SentImages};
use tern_conversation_view::message_menu::{self, MessageTarget};
use tern_conversation_view::rows::{self, Changes, List, LiveOutput, Row, Source, Texts};
use tern_conversation_view::steps::{self, Need};
use tern_conversation_view::testing::{self, Approval};
use tern_conversation_view::user_messages::{self, ScheduleLabels};
use tern_conversation_view::{answers, approvals, changes, chip_text, turns};
use tern_l10n::Locale;
use tern_protocol::ids::{RunId, RuntimeRequestId, ScheduledTaskId, ThreadId, TurnItemId};
use tern_protocol::mcp::McpSignInStartInput;
use tern_protocol::thread::{ApprovalDecision, McpStartupFailure, ProjectedTurnItem, Run};
use tern_ui::scroller::ScrollerState;
use tern_ui::text;

/// How far below the top the selected match's row lands, clear of the bar.
const MARGIN: Pixels = px(96.);

/// The conversation's items, in the order they came.
fn items() -> serde_json::Result<Vec<ProjectedTurnItem>> {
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
fn item(
    position: usize,
    run: &str,
    id: &str,
    content: Value,
) -> serde_json::Result<ProjectedTurnItem> {
    let mut item = json!({
        "id": id, "threadId": "thread", "runId": run, "ordinal": position,
        "status": "completed", "updatedAt": format!("2026-12-01T09:00:{position:02}Z"),
    });
    for (key, value) in content.as_object().into_iter().flatten() {
        item[key] = value.clone();
    }
    serde_json::from_value(json!({
        "position": position, "visibility": "local",
        "sourceThreadId": "thread", "sourceItemId": id, "item": item,
    }))
}

/// The turns: one that added the helper, one that planned, and the one under
/// way.
fn runs() -> serde_json::Result<Vec<Run>> {
    serde_json::from_value(json!([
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
    ]))
}

/// The conversation, what is open in it, and find while it is open over it.
struct Example {
    items: Vec<ProjectedTurnItem>,
    runs: Vec<Run>,
    approvals: Vec<Approval>,
    rows: Rc<[Row]>,
    texts: Texts,
    open_turns: HashSet<String>,
    open_groups: HashSet<String>,
    expanded: Rc<HashSet<SharedString>>,
    find: Option<Find>,
    scroller: Entity<ScrollerState>,
    heights: Rc<RefCell<HashMap<SharedString, f32>>>,
    sent: SentImages,
}

impl Example {
    fn new(
        items: Vec<ProjectedTurnItem>,
        runs: Vec<Run>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut example = Self {
            items,
            runs,
            approvals: testing::approvals().into_iter().take(1).collect(),
            rows: Rc::from([]),
            texts: Texts::default(),
            open_turns: HashSet::new(),
            open_groups: HashSet::new(),
            expanded: Rc::default(),
            find: None,
            scroller: cx.new(|cx| ScrollerState::new(0, cx)),
            heights: Rc::default(),
            sent: SentImages::default(),
        };
        example.open_find(window, cx);
        example
    }

    /// Reads the rows again, as the thread view does once anything in them
    /// changed.
    fn set_rows(&mut self, cx: &mut Context<Self>) {
        let locale = text::locale(cx);
        let fetched = HashMap::new();
        let entries = timeline::entries(&self.items, &fetched, None, locale);
        let closing = work_log::closing_answers(&entries);
        if let Some(find) = &mut self.find {
            find.read_rows::<Self>(&entries, locale);
        }
        let shown = work_log::rows(
            entries,
            work_log::Context {
                runs: &self.runs,
                working: true,
                open_turns: &self.open_turns,
                open_groups: &self.open_groups,
                locale,
            },
        );
        if let Some(find) = &mut self.find {
            find.set_folds(shown.iter().filter_map(|row| match row {
                work_log::Row::Turn(turn) => Some(turn),
                _ => None,
            }));
        }
        let testing::TurnChanges {
            turn_count,
            files,
            additions,
            deletions,
        } = testing::CHANGES;
        let answered = TurnItemId("answered".to_owned());
        let changes = Changes {
            id: "changes-run-1".into(),
            turn_count,
            files,
            additions,
            deletions,
        };
        let rows: Rc<[Row]> = rows::build::<Self>(
            shown,
            Source {
                old: &self.rows,
                rewinds: &HashMap::new(),
                closing: &closing,
                notices: &Notices::default(),
                retry: None,
                live: &LiveOutput::default(),
                changes: &HashMap::from([(&answered, changes)]),
                approvals: self
                    .approvals
                    .iter()
                    .map(|approval| PendingApproval {
                        request_id: &approval.request,
                        item: None,
                        kind: approval.kind,
                        prompt: approval.prompt.as_deref(),
                        server: approval.server,
                        reason: approval.reason.as_deref(),
                        options: approval.options.clone(),
                        can_respond: approval.can_respond,
                    })
                    .collect(),
                queue: false,
                locale,
            },
        )
        .into();
        let relayout = rows::relayout(&self.rows, &rows);
        self.rows = rows;
        self.texts.keep(&self.rows, cx);
        self.scroller.update(cx, |scroller, cx| {
            if let Some((gone, count)) = relayout.spliced {
                scroller.splice(gone, count, cx);
            }
            if let Some(resized) = relayout.resized {
                scroller.remeasure_items(resized, cx);
            }
        });
        cx.notify();
    }

    /// Opens or closes `key`, a step or a long message in the row `row`.
    fn toggle_open(&mut self, key: SharedString, row: usize, cx: &mut Context<Self>) {
        let expanded = Rc::make_mut(&mut self.expanded);
        if !expanded.remove(&key) {
            expanded.insert(key);
        }
        user_messages::Host::remeasure_row(self, row, cx);
    }

    fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.find = Some(Find::new(window, cx));
        self.set_rows(cx);
        if let Some(find) = &mut self.find {
            find.set_query("clamp".to_owned(), None, window, cx);
            find.focus(window, cx);
        }
        self.search(cx);
    }

    fn search(&mut self, cx: &mut Context<Self>) {
        if let Some(find) = &mut self.find {
            find.search(None, cx);
        }
        self.show_hit(cx);
        cx.notify();
    }

    /// Opens what hides the selected match, its turn or its long message,
    /// and scrolls to its row.
    fn show_hit(&mut self, cx: &mut Context<Self>) {
        let Some((id, turn)) = self.find.as_ref().and_then(Find::hit_row) else {
            return;
        };
        if let Some(turn) = turn.cloned()
            && self.open_turns.insert(turn)
        {
            self.set_rows(cx);
        }
        let Some(index) = self.rows.iter().position(|row| row.id() == &id) else {
            return;
        };
        let asked = matches!(
            &self.rows[index],
            Row::Message {
                author: Author::User,
                ..
            }
        );
        let opened = asked
            && Rc::make_mut(&mut self.expanded).insert(SharedString::from(format!("full-{id}")));
        self.scroller.update(cx, |scroller, cx| {
            if opened {
                scroller.remeasure_items(index..index + 1, cx);
            }
            scroller.scroll_to_item_below(index, MARGIN, cx);
        });
        cx.notify();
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
        if !self.open_turns.remove(key.as_ref()) {
            self.open_turns.insert(key.to_string());
        }
        self.set_rows(cx);
    }

    fn stopping(&self) -> bool {
        false
    }
}

impl steps::Host for Example {
    // The items hold all their details, so there is none to ask a server for.
    fn toggle_step(&mut self, step: SharedString, _: Need, row: usize, cx: &mut Context<Self>) {
        self.toggle_open(step, row, cx);
    }

    fn toggle_group(&mut self, group: SharedString, cx: &mut Context<Self>) {
        if !self.open_groups.remove(group.as_ref()) {
            self.open_groups.insert(group.to_string());
        }
        self.set_rows(cx);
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
        self.approvals
            .retain(|approval| approval.request != request);
        self.set_rows(cx);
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

impl find::Host for Example {
    fn find_typed(&mut self, cx: &mut Context<Self>) {
        self.search(cx);
    }

    fn find_step(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.find.as_mut().is_some_and(|find| find.step(delta)) {
            self.show_hit(cx);
        }
    }

    fn close_find(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.find = None;
        cx.notify();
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
        self.toggle_open(key, row, cx);
    }

    fn pause_following_tail(&self, cx: &App) {
        self.scroller.read(cx).pause_following_tail();
    }

    fn remeasure_row(&mut self, row: usize, cx: &mut Context<Self>) {
        self.scroller.update(cx, |scroller, cx| {
            scroller.remeasure_items(row..row + 1, cx)
        });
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
        self.texts.get(id)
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
        let list = rows::list(
            List {
                rows: self.rows.clone(),
                scroller: self.scroller.clone(),
                expanded: self.expanded.clone(),
                heights: self.heights.clone(),
                images: self.sent.clone(),
                find: self.find.as_ref().and_then(|find| find.paint(cx)),
                width: Some(px(680.)),
            },
            cx.weak_entity(),
        )
        .size_full();
        let bar = self
            .find
            .as_ref()
            .map(|find| find::bar(find, false, Empty, cx));
        let open = self.find.is_none().then(|| {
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
                    .child(list)
                    .children(bar),
            )
            .children(open)
    }
}

fn main() {
    let (items, runs) = match items().and_then(|items| Ok((items, runs()?))) {
        Ok(conversation) => conversation,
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
                cx.new(|cx| Example::new(items, runs, window, cx))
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
