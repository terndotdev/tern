//! Find over a conversation, with no thread:
//! `cargo run -p tern-conversation-view --example find`.
//!
//! It opens on `clamp`, which each kind of row that find searches holds: a
//! message as typed with a file mention, an answer with a list, a table and
//! code, a message whose text holds a thread's chip, a plan and a long
//! message that opens when its match is selected. Enter, Shift-Enter and the
//! buttons step through the matches and scroll to each, Escape and × close
//! find, and Find opens it again. What a link, a fork or a code block's Run
//! would do prints, as there is no thread to do it in.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::rc::Rc;

use gpui_kit::component::button::Button;
use gpui_kit::component::text::TextViewState;
use gpui_kit::component::{ActiveTheme as _, Sizable as _, Theme, h_flex, v_flex};
use gpui_kit::*;
use tern_conversation::timeline::Entry;
use tern_conversation::{Author, Message};
use tern_conversation_view::chip_text::{self, ChipText};
use tern_conversation_view::find::{self, Drawn, Find};
use tern_conversation_view::images::{ImageHost, Items, SentImages};
use tern_conversation_view::user_messages::{self, ScheduleLabels};
use tern_conversation_view::{answers, testing};
use tern_l10n::Locale;
use tern_protocol::command::ContextRecord;
use tern_protocol::ids::{RunId, ScheduledTaskId, ThreadId, TurnItemId};
use tern_ui::scroller::{Scroller, ScrollerState};
use tern_ui::text;

/// How far below the top the selected match's row lands, clear of the bar.
const MARGIN: Pixels = px(96.);

/// Who a row is by, or that it is a plan.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Asked,
    Answered,
    Planned,
}

struct Row {
    item: TurnItemId,
    kind: Kind,
    text: SharedString,
    context: Vec<ContextRecord>,
    /// Its text with its chips, for a message that holds some.
    chips: Option<ChipText>,
}

impl Row {
    fn new(id: &str, kind: Kind, text: &str, context: Vec<ContextRecord>) -> Self {
        let chips = (kind == Kind::Asked)
            .then(|| chip_text::chip_text::<Example>(text, &context, &[], Locale::English))
            .flatten();
        Self {
            item: TurnItemId(id.to_owned()),
            kind,
            text: text.to_owned().into(),
            context,
            chips,
        }
    }

    fn id(&self) -> SharedString {
        self.item.0.clone().into()
    }

    /// The row as the conversation holds it, which find reads.
    fn entry(&self) -> Entry<'_> {
        let author = match self.kind {
            Kind::Asked => Author::User,
            Kind::Answered => Author::Assistant,
            Kind::Planned => {
                return Entry::Plan {
                    id: &self.item,
                    markdown: &self.text,
                };
            }
        };
        Entry::Message(Message {
            id: &self.item,
            author,
            text: &self.text,
            attribution: None,
            sender: None,
            steer: None,
            streaming: false,
            attachments: Vec::new(),
            context: &self.context,
            fork: None,
            unfinished: None,
            updated_at: None,
            scheduled_task: None,
            started_at: None,
            run: None,
        })
    }

    /// What the row draws its text from, which find marks.
    fn drawn(&self) -> Drawn<'_> {
        match (self.kind, &self.chips) {
            (Kind::Asked, Some(chips)) => Drawn::Chips(chips),
            (Kind::Asked, None) => Drawn::Typed,
            _ => Drawn::Markdown(&self.text),
        }
    }
}

/// The conversation find is open over.
fn rows() -> Vec<Row> {
    let (thread, title) = testing::SENDER;
    let notes = ContextRecord::Thread {
        version: 1,
        context_id: "thread_1".to_owned(),
        label: title.to_owned(),
        environment_id: "example".to_owned(),
        thread_id: ThreadId(thread.to_owned()),
        title: title.to_owned(),
    };
    let log = (1..=16)
        .map(|line| format!("Line {line} of a log the user pasted."))
        .collect::<Vec<_>>()
        .join("\n");
    vec![
        Row::new(
            "asked",
            Kind::Asked,
            "Add clamp to [math.ts](src/math.ts), please.",
            Vec::new(),
        ),
        Row::new("answered", Kind::Answered, testing::ANSWER, Vec::new()),
        Row::new(
            "chips",
            Kind::Asked,
            &format!("Does [{title}](tern-context://v1/thread/thread_1) name clamp too?"),
            vec![notes],
        ),
        Row::new("planned", Kind::Planned, testing::PLAN, Vec::new()),
        Row::new(
            "long",
            Kind::Asked,
            &format!("{log}\nThe last line names clamp."),
            Vec::new(),
        ),
    ]
}

/// The conversation, with find while it is open over it.
struct Example {
    rows: Rc<[Row]>,
    find: Option<Find>,
    scroller: Entity<ScrollerState>,
    expanded: Rc<HashSet<SharedString>>,
    heights: Rc<RefCell<HashMap<SharedString, f32>>>,
    sent: SentImages,
}

impl Example {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let rows: Rc<[Row]> = rows().into();
        let mut example = Self {
            scroller: cx.new(|cx| ScrollerState::new(rows.len(), cx)),
            rows,
            find: None,
            expanded: Rc::default(),
            heights: Rc::default(),
            sent: SentImages::default(),
        };
        example.open_find(window, cx);
        example
    }

    fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut find = Find::new(window, cx);
        let entries: Vec<Entry<'_>> = self.rows.iter().map(Row::entry).collect();
        find.read_rows::<Self>(&entries, text::locale(cx));
        find.set_query("clamp".to_owned(), None, window, cx);
        find.focus(window, cx);
        self.find = Some(find);
        self.search(cx);
    }

    fn search(&mut self, cx: &mut Context<Self>) {
        if let Some(find) = &mut self.find {
            find.search(None, cx);
        }
        self.show_hit(cx);
        cx.notify();
    }

    /// Opens the selected match's row when it is folded and scrolls to it.
    fn show_hit(&mut self, cx: &mut Context<Self>) {
        let Some((id, _)) = self.find.as_ref().and_then(Find::hit_row) else {
            return;
        };
        let Some(index) = self.rows.iter().position(|row| row.id() == id) else {
            return;
        };
        let opened = self.rows[index].kind == Kind::Asked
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
    // The example's conversation holds no images, so there is none to open.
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
        let expanded = Rc::make_mut(&mut self.expanded);
        if !expanded.remove(&key) {
            expanded.insert(key);
        }
        self.remeasure_row(row, cx);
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

    fn kept_text(&self, _: &SharedString) -> Option<Entity<TextViewState>> {
        None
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
        let view = cx.weak_entity();
        let (rows, expanded) = (self.rows.clone(), self.expanded.clone());
        let (heights, sent) = (self.heights.clone(), self.sent.clone());
        let paint = self.find.as_ref().and_then(|find| find.paint(cx));
        let state = self.scroller.clone();
        let list = Scroller::new(
            "conversation",
            self.scroller.clone(),
            move |index, window, cx| {
                let row = &rows[index];
                let id = row.id();
                let positioning = state.read(cx).is_positioning();
                let marks = paint
                    .as_ref()
                    .and_then(|paint| paint.marks(&id, row.drawn(), positioning, window, cx));
                let marks = marks.as_ref();
                let drawn = match row.kind {
                    Kind::Asked => user_messages::message(
                        user_messages::UserMessage {
                            index,
                            id: &id,
                            text: &row.text,
                            streaming: false,
                            attachments: &None,
                            rewind: None,
                            time: &None,
                            scheduled_task: None,
                            attribution: None,
                            sender: &None,
                            steer: None,
                            chips: row.chips.as_ref().map(|chips| {
                                let marked = marks.and_then(|marks| marks.text.as_ref());
                                let (id, sent, view) = (&id, &sent, &view);
                                Box::new(move |cx: &App| {
                                    chip_text::chip_text_view(
                                        id,
                                        chips,
                                        &[],
                                        sent,
                                        view,
                                        marked,
                                        cx,
                                    )
                                })
                                    as Box<dyn FnOnce(&App) -> AnyElement>
                            }),
                            images: None,
                        },
                        &expanded,
                        &heights,
                        &view,
                        marks,
                        cx,
                    ),
                    Kind::Answered => answers::answer(
                        answers::Answer {
                            id: &id,
                            text: &row.text,
                            streaming: false,
                            fork: &None,
                            unfinished: None,
                            time: &None,
                            closing: false,
                        },
                        &view,
                        marks,
                        cx,
                    ),
                    Kind::Planned => answers::plan(&id, &row.text, &view, marks, cx),
                };
                div().w_full().px_4().pb_4().child(drawn)
            },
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
    gpui_kit::application()
        .with_assets(tern_ui::assets::AppAssets)
        .run(|cx| {
            gpui_kit::init(cx);
            cx.set_global(text::SystemLocale(text::system_locale()));
            cx.set_global(text::ChosenLocale(None));
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(760.), px(640.)),
                    cx,
                ))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                tern_ui::theme::install(cx);
                Theme::sync_system_appearance(Some(window), cx);
                tern_ui::surfaces::apply_backdrop(cx);
                cx.new(|cx| Example::new(window, cx))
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
