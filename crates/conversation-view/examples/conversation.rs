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

use gpui_kit::component::button::Button;
use gpui_kit::component::{ActiveTheme as _, Sizable as _, Theme, h_flex, v_flex};
use gpui_kit::*;
use serde_json::{Value, json};
use tern_conversation::mcp::MutedNotices;
use tern_conversation_view::conversation::{self, Ask, Conversation, Parts, Setup, finding};
use tern_conversation_view::rows::Changes;
use tern_conversation_view::{Uses, testing};
use tern_protocol::ids::{ThreadId, TurnItemId};
use tern_protocol::thread::{ThreadProjection, ThreadStreamItem};
use tern_ui::scroller::ScrollerState;
use tern_ui::{Sends, text};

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

static USES: Uses = Uses {
    changes: turn_changes,
    ..testing::USES
};

/// The conversation, with no composer under it.
struct Example {
    conversation: Entity<Conversation>,
}

impl Example {
    fn new(snapshot: ThreadStreamItem, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let setup = Setup {
            scroller: cx.new(|cx| ScrollerState::new(0, cx)),
            look: testing::LOOK,
            muted_notices: MutedNotices::default(),
            uses: &USES,
            images: Sends::unheard(),
            home: cx.focus_handle(),
            on_read: Box::new(|_, _| {}),
        };
        let conversation = cx.new(|cx| Conversation::new(setup, cx));
        cx.observe(&conversation, |_, _, cx| cx.notify()).detach();
        let asks = Sends::new(cx.weak_entity(), window.window_handle(), |ask| ask, take);
        conversation.update(cx, |conversation, cx| {
            conversation.ask_by(asks);
            conversation.go(Some(ThreadId("thread".into())), cx);
            conversation.apply(snapshot, cx);
        });
        let example = Self { conversation };
        example.open_find(window, cx);
        example
    }

    fn open_find(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.conversation.update(cx, |conversation, cx| {
            finding::open_at(conversation, "clamp".to_owned(), None, window, cx);
        });
    }
}

/// Says what the conversation asks, and takes an approval that is answered away.
fn take(example: &mut Example, ask: Ask, _: &mut Window, cx: &mut Context<Example>) {
    match ask {
        Ask::Respond { request, decision } => {
            println!("Answer {} with {decision:?}", request.0);
            example.conversation.update(cx, |conversation, cx| {
                if let Some(projection) = &mut conversation.thread.projection {
                    projection
                        .runtime_requests
                        .retain(|pending| pending.id != request);
                }
                conversation.set_rows(cx);
            });
        }
        Ask::Rewind { .. } => println!("Rewind the thread"),
        Ask::Fork(thread, run) => println!("Fork {} from {}", thread.as_str(), run.as_str()),
        Ask::RunInTerminal(command) => println!("Run {command} in a terminal"),
        Ask::OpenAttachment(_, name) => println!("Open {name}"),
        Ask::ShowChanges(turn) => println!("Show the changes of turn {turn}"),
        Ask::ChangeProjectFolder => println!("Change the project's folder"),
        Ask::McpSignIn(target, _) => println!("Sign in to {}", target.server),
        // The `messages` example opens the menu itself.
        Ask::Menu(..) => println!("Open the menu of a message"),
        Ask::Fail(why) => println!("{why}"),
        // The snapshot holds the whole thread, and the items all their details. None of them
        // carries an image, and no message waits.
        Ask::Fetch(_)
        | Ask::Send(_)
        | Ask::SendQueued(_)
        | Ask::EditQueued(_)
        | Ask::CancelEdit
        | Ask::CancelQueued(_)
        | Ask::Echoed(_) => {}
    }
}

/// The page's place with its attachment, as a page is drawn in a web view of the app's.
fn page(attachment: &SharedString, height: f32, cx: &App) -> AnyElement {
    let theme = cx.theme();
    h_flex()
        .h(px(height))
        .justify_center()
        .rounded_md()
        .border_1()
        .border_color(theme.border)
        .text_color(theme.muted_foreground)
        .child(attachment.clone())
        .into_any_element()
}

impl Render for Example {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let parts = Parts {
            beside: px(0.),
            over: None,
            page: Box::new(page),
        };
        let (body, rail, find_open) = self.conversation.update(cx, |conversation, cx| {
            let body = div()
                .relative()
                .flex_1()
                .min_h_0()
                .child(conversation::prepare_texts(conversation, cx))
                .child(conversation::body(conversation, parts, cx))
                .children(conversation.find_bar(Empty, cx));
            let rail = conversation::message_rail(px(0.), cx).into_any_element();
            (body, rail, conversation.find_open())
        });
        let open = (!find_open).then(|| {
            h_flex().p_2().child(
                Button::new("open-find")
                    .xsmall()
                    .label("Find")
                    .on_click(cx.listener(|example, _, window, cx| example.open_find(window, cx))),
            )
        });
        v_flex()
            .relative()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(body)
            .children(open)
            .child(rail)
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
