use std::ops::Range;

// Named, not globbed: a glob brings in the kit's `test` macro in place of the
// built-in one its expansion uses.
use gpui_kit::{
    App, Context, Empty, Entity, IntoElement, Pixels, Point, Render, SharedString, TestAppContext,
    VisualTestContext, Window,
};
use serde_json::{Value, json};
use tern_l10n::Locale;
use tern_protocol::ids::{ScheduledTaskId, ThreadId, TurnItemId};

use super::{Conversation, Given, Host, toggle_step};
use crate::images::{ImageHost, Items, SentImages};
use crate::steps::Need;
use crate::{chip_text, user_messages};

/// A view that holds a conversation, draws none of it, and keeps what it
/// asked of the server.
struct View {
    conversation: Conversation,
    images: SentImages,
    asked: Vec<String>,
}

impl Host for View {
    fn conversation(&self) -> &Conversation {
        &self.conversation
    }

    fn conversation_mut(&mut self) -> &mut Conversation {
        &mut self.conversation
    }

    fn working(&self) -> bool {
        false
    }

    fn set_rows(&mut self, cx: &mut Context<Self>) {
        let given = Given {
            sent: Vec::new(),
            working: false,
            queue: false,
            rewinds: false,
            changes: |_| Default::default(),
        };
        self.conversation.read::<Self>(given, cx);
    }

    fn fetch_older(&mut self, cursor: String, _: &mut Context<Self>) {
        self.asked.push(cursor);
    }

    fn fetch_step(&mut self, item: TurnItemId, need: Need, _: &mut Context<Self>) {
        self.asked.push(format!("{need:?} {}", item.0));
    }
}

impl Render for View {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

// The rows are read and not drawn, so nothing asks for the rest.
impl ImageHost for View {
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
        &self.images
    }
}

impl user_messages::Host for View {
    fn toggle(&mut self, _: SharedString, _: usize, _: &mut Context<Self>) {}

    fn pause_following_tail(&self, _: &App) {}

    fn remeasure_row(&mut self, _: usize, _: &mut Context<Self>) {}

    fn ask_rewind(&mut self, _: u64, _: SharedString, _: &mut Window, _: &mut Context<Self>) {}

    fn text_size(_: &App) -> f32 {
        16.
    }

    fn thread_title(_: &ThreadId, _: &App) -> Option<String> {
        None
    }

    fn open_thread(_: ThreadId, _: &mut Window, _: &mut App) {}

    fn task_title(_: &ScheduledTaskId, _: &App) -> Option<String> {
        None
    }

    fn open_scheduled_tasks(_: &mut Window, _: &mut App) {}

    fn schedule_labels(_: &App) -> user_messages::ScheduleLabels {
        user_messages::ScheduleLabels {
            message: "",
            open_task: "",
        }
    }

    fn show_mentions(text: &str) -> (String, Vec<Range<usize>>) {
        (text.to_owned(), Vec::new())
    }
}

impl chip_text::Host for View {
    fn open_attachment(&mut self, _: String, _: String, _: &mut Context<Self>) {}

    fn open_link(_: &str, _: bool, _: &mut Window, _: &mut App) {}

    fn size_label(bytes: u64, _: Locale) -> String {
        bytes.to_string()
    }
}

/// The item `id` at `position`, of the finished turn `run-1`.
fn item(position: usize, id: &str, content: Value) -> Value {
    let mut item = json!({
        "id": id, "threadId": "thread", "runId": "run-1", "ordinal": position,
        "status": "completed", "updatedAt": format!("2026-12-01T09:00:{position:02}Z"),
    });
    for (key, value) in content.as_object().unwrap() {
        item[key] = value.clone();
    }
    json!({
        "position": position, "visibility": "local",
        "sourceThreadId": "thread", "sourceItemId": id, "item": item,
    })
}

/// A view of the thread that holds `items`, with older rows before `cursor`.
fn view<'a>(
    items: Vec<Value>,
    cursor: Option<&str>,
    cx: &'a mut TestAppContext,
) -> (Entity<View>, &'a mut VisualTestContext) {
    cx.update(gpui_kit::component::init);
    let (view, cx) = cx.add_window_view(|_, cx| View {
        conversation: Conversation::new(Locale::English, Default::default(), cx),
        images: Default::default(),
        asked: Vec::new(),
    });
    let snapshot = json!({
        "kind": "snapshot", "snapshotSequence": 0,
        "projection": {
            "thread": { "id": "thread" },
            "runs": [], "messages": [], "visibleTurnItems": items,
            "attempts": [], "runtimeRequests": [], "turnItems": [],
        },
        "historyCursor": cursor, "hasMoreHistory": cursor.is_some(),
    });
    view.update(cx, |view, cx| {
        let snapshot = serde_json::from_value(snapshot).unwrap();
        view.conversation.thread.apply(snapshot);
        view.set_rows(cx);
    });
    (view, cx)
}

#[gpui_kit::test]
fn a_step_is_fetched_the_first_time_it_opens(cx: &mut TestAppContext) {
    let content = json!({ "type": "command_execution", "input": "cargo test", "exitCode": 0 });
    let (view, cx) = view(vec![item(0, "c1", content)], None, cx);
    for _ in 0..3 {
        view.update(cx, |view, cx| {
            toggle_step(view, "c1".into(), Need::Fetch, 0, cx)
        });
    }
    view.read_with(cx, |view, _| {
        assert_eq!(view.asked, ["Fetch c1"]);
        assert!(view.conversation.expanded.contains("c1"));
    });
}
