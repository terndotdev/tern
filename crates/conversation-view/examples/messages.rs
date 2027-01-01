//! The user's messages, the queue and the question banner, with no thread:
//! `cargo run -p tern-conversation-view --example messages`.
//!
//! They are `tern_conversation_view::testing`'s: a message that rewinds,
//! one with a file mention and an attachment, a long one that folds with
//! Show full message, two steers, another agent's message, one from a linked
//! server, a schedule's prompt and the server's messages, messages with
//! their images (one, three with one that did not load, five, and two
//! still loading) and one whose text holds chips, each with its
//! actions and time while the pointer is on it and its menu on a right
//! click, then the queue folded to its first two, with a message just sent
//! under it, and a question, whose header folds it and whose options pick
//! on a click or a digit. Multiple choice switches it to take several, and
//! Older rows steps the pill over the top through loading, failed and gone.
//! A rewind asks in its dialog; what it and the queue's buttons would do,
//! and what opens a message's source, print, as there is no thread to do it
//! in.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::PopupMenu;
use gpui_kit::component::text::TextViewState;
use gpui_kit::component::{ActiveTheme as _, Sizable as _, Theme, h_flex, v_flex};
use gpui_kit::*;
use tern_conversation::Author;
use tern_conversation::file_links::{self, LinkItem};
use tern_conversation::questions::{self, ActiveQuestion, Draft};
use tern_conversation_view::images::{ImageHost, Items, SentImages};
use tern_conversation_view::message_menu::{self, MessageTarget};
use tern_conversation_view::question_banner;
use tern_conversation_view::rewind_dialog::{self, Rewind};
use tern_conversation_view::testing::{self, Queued, UserMessage};
use tern_conversation_view::user_messages::{self, ScheduleLabels};
use tern_conversation_view::{answers, older, queue};
use tern_conversation_view::{chip_text, sent_images};
use tern_l10n::Locale;
use tern_protocol::ids::{RunId, RuntimeRequestId, ScheduledTaskId, ThreadId};
use tern_ui::text;

/// Where the older rows stand, which the pill over the top shows.
#[derive(Clone, Copy, PartialEq)]
enum Older {
    Loading,
    Failed,
    Done,
}

/// What the messages, the queue and the banner ask of: which messages are
/// open, how tall each measured, the queue with what is open and edited,
/// the menu open, the older rows, and the question with what was picked.
/// The window's content reads it while it draws, so it is an entity of its
/// own, as the thread view is to its list.
struct Example {
    messages: Vec<UserMessage>,
    expanded: HashSet<SharedString>,
    heights: Rc<RefCell<HashMap<SharedString, f32>>>,
    queue: Vec<Queued>,
    queue_open: HashSet<RunId>,
    show_all: bool,
    editing: Option<RunId>,
    menu: Option<(Entity<PopupMenu>, Point<Pixels>, Subscription)>,
    older: Older,
    sent_images: SentImages,
    question: ActiveQuestion,
    folded: bool,
    draft: Option<Draft>,
    focus: FocusHandle,
}

impl Example {
    fn new(cx: &mut Context<Self>) -> Self {
        Self {
            messages: testing::user_messages(),
            expanded: HashSet::new(),
            heights: Rc::default(),
            queue: testing::queue(),
            queue_open: HashSet::new(),
            show_all: false,
            editing: None,
            menu: None,
            older: Older::Loading,
            sent_images: testing::sent_images(),
            question: testing::question(false),
            folded: false,
            draft: None,
            focus: cx.focus_handle(),
        }
    }

    /// Picks `value`, as a click on its option does.
    fn pick(&mut self, value: &str, cx: &mut Context<Self>) {
        self.draft = Some(questions::toggle(
            &self.question.question,
            self.draft.as_ref(),
            value,
        ));
        cx.notify();
    }
}

impl user_messages::Host for Example {
    fn toggle(&mut self, key: SharedString, _: usize, cx: &mut Context<Self>) {
        if !self.expanded.remove(&key) {
            self.expanded.insert(key);
        }
        cx.notify();
    }

    fn pause_following_tail(&self, _: &App) {
        // The example's list does not follow its newest rows.
    }

    fn remeasure_row(&mut self, _: usize, cx: &mut Context<Self>) {
        // The example's column takes each row's height as it draws.
        cx.notify();
    }

    /// Asks as the thread view does, with the files offered too.
    fn ask_rewind(
        &mut self,
        turn_count: u64,
        text: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let rewind = Rewind {
            thread: ThreadId("example".into()),
            turn_count,
            text,
        };
        rewind_dialog::ask(rewind, true, cx.weak_entity(), window, cx);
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

    fn task_title(task: &ScheduledTaskId, _: &App) -> Option<String> {
        let (id, title) = testing::TASK;
        (task.0 == id).then(|| title.to_owned())
    }

    fn open_scheduled_tasks(_: &mut Window, _: &mut App) {
        println!("Open the scheduled tasks");
    }

    /// The labels in English, as the scheduled tasks are another feature's.
    fn schedule_labels(_: &App) -> ScheduleLabels {
        ScheduleLabels {
            message: "Automation",
            open_task: "Open task",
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
}

impl rewind_dialog::Host for Example {
    fn rewind(&mut self, rewind: Rewind, files: bool, _: &mut Context<Self>) {
        let Rewind {
            thread: _,
            turn_count,
            text,
        } = rewind;
        let what = if files { "and its files " } else { "" };
        println!("Rewind the conversation {what}to turn {turn_count}, before \"{text}\"");
    }
}

impl ImageHost for Example {
    fn open_viewer(&mut self, _: Items, index: usize, _: &mut Window, _: &mut Context<Self>) {
        println!("Open the viewer at image {index}");
    }

    fn open_image_menu(
        &mut self,
        _: Items,
        index: usize,
        _: bool,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) {
        println!("Open the menu of image {index}");
    }

    fn sent_images(&self) -> &SentImages {
        &self.sent_images
    }
}

impl chip_text::Host for Example {
    fn open_attachment(&mut self, attachment: String, file_name: String, _: &mut Context<Self>) {
        println!("Open {file_name}, the attachment {attachment}");
    }

    fn open_link(href: &str, other_way: bool, _: &mut Window, _: &mut App) {
        let way = if other_way { " the other way" } else { "" };
        println!("Open the link {href}{way}");
    }

    /// The size in kilobytes, as the composer's words are another feature's.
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

    fn link_clicked(href: &SharedString, event: &ClickEvent, _: &mut Window, cx: &mut App) {
        if message_menu::is_right_click(event) {
            message_menu::note_link(href, cx);
        } else {
            println!("Open {href}");
        }
    }
}

impl message_menu::Host for Example {
    /// Holds the menu as the thread view does, until it is dismissed.
    fn open_message_menu(
        &mut self,
        target: MessageTarget,
        link: Option<SharedString>,
        selected: String,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = cx.weak_entity();
        let menu = PopupMenu::build(window, cx, move |menu, _, cx| {
            message_menu::menu(menu, &target, link.as_ref(), &selected, &view, cx)
        });
        menu.focus_handle(cx).focus(window, cx);
        let dismissed = cx.subscribe(&menu, |this, _, _: &DismissEvent, cx| {
            this.menu = None;
            cx.notify();
        });
        self.menu = Some((menu, position, dismissed));
        cx.notify();
    }

    /// What a link offers with no workspace to open it in.
    fn link_items(_: &str, _: &App) -> Vec<LinkItem> {
        file_links::link_items(None, None, false)
    }

    fn act_on_link(href: &str, item: LinkItem, _: &mut Window, _: &mut App) {
        println!("{item:?} on {href}");
    }
}

impl queue::Host for Example {
    fn send_queued_now(&mut self, run: &RunId, _: &mut Context<Self>) {
        println!("Send {} now", run.as_str());
    }

    fn begin_queued_edit(&mut self, run: RunId, _: &mut Window, cx: &mut Context<Self>) {
        self.editing = Some(run);
        cx.notify();
    }

    fn cancel_queued_edit(&mut self, cx: &mut Context<Self>) {
        self.editing = None;
        cx.notify();
    }

    fn cancel_queued(&mut self, run: RunId, cx: &mut Context<Self>) {
        self.queue.retain(|queued| queued.run != run);
        cx.notify();
    }

    fn toggle_queued_fold(&mut self, run: &RunId, cx: &mut Context<Self>) {
        if !self.queue_open.remove(run) {
            self.queue_open.insert(run.clone());
        }
        cx.notify();
    }

    fn toggle_show_all(&mut self, cx: &mut Context<Self>) {
        self.show_all = !self.show_all;
        cx.notify();
    }

    /// The labels in English, as the composer's are another feature's.
    fn labels(_: &App) -> queue::Labels {
        queue::Labels {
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
        }
    }
}

impl older::Host for Example {
    fn load_older(&mut self, cx: &mut Context<Self>) {
        self.older = Older::Loading;
        cx.notify();
    }
}

impl question_banner::Host for Example {
    fn toggle_question_fold(&mut self, _: (RuntimeRequestId, usize), cx: &mut Context<Self>) {
        self.folded = !self.folded;
        cx.notify();
    }

    fn option_clicked(&mut self, value: String, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        self.pick(&value, cx);
    }

    fn question_key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(option) = event
            .keystroke
            .key
            .parse::<usize>()
            .ok()
            .and_then(|digit| digit.checked_sub(1))
            .and_then(|index| self.question.question.options.get(index))
        else {
            return;
        };
        let value = questions::option_value(option).to_owned();
        self.pick(&value, cx);
    }
}

/// The window's content: the messages, the question and the switch to
/// multiple choice.
struct Page {
    host: Entity<Example>,
    _observe: Subscription,
}

impl Page {
    fn new(cx: &mut Context<Self>) -> Self {
        let host = cx.new(Example::new);
        let observe = cx.observe(&host, |_, _, cx| cx.notify());
        Self {
            host,
            _observe: observe,
        }
    }
}

impl Render for Page {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = self.host.downgrade();
        let example = self.host.read(cx);
        let messages = example
            .messages
            .iter()
            .enumerate()
            .map(|(index, message)| {
                let row = user_messages::message(
                    user_messages::UserMessage {
                        index,
                        id: &message.id,
                        text: &message.text,
                        streaming: false,
                        attachments: &message.attachments,
                        rewind: message.rewind,
                        time: &message.time,
                        scheduled_task: message.scheduled_task.as_ref(),
                        attribution: message.attribution,
                        sender: &message.sender,
                        steer: message.steer,
                        chips: message.chips.as_ref().map(|chips| {
                            Box::new(|cx: &App| {
                                chip_text::chip_text_view(
                                    &message.id,
                                    chips,
                                    &message.images,
                                    &example.sent_images,
                                    &view,
                                    None,
                                    cx,
                                )
                            }) as Box<dyn FnOnce(&App) -> AnyElement>
                        }),
                        images: (!message.images.is_empty()).then(|| {
                            Box::new(|has_bubble, cx: &App| {
                                sent_images::sent_images(
                                    &message.id,
                                    &message.images,
                                    &example.sent_images,
                                    has_bubble,
                                    &view,
                                    cx,
                                )
                            })
                                as Box<dyn FnOnce(bool, &App) -> AnyElement>
                        }),
                    },
                    &example.expanded,
                    &example.heights,
                    &view,
                    None,
                    cx,
                );
                let target = MessageTarget {
                    author: Author::User,
                    text: message.text.clone(),
                    fork: None,
                    rewind: message.rewind,
                };
                message_menu::with_menu(row, &message.id, target, &view)
            })
            .collect::<Vec<_>>();
        let (sending, sending_text) = testing::SENDING;
        let queue = queue::queue(
            queue::Queue {
                queued: example.queue.iter().map(Queued::message).collect(),
                sending: vec![queue::Sending {
                    key: sending,
                    text: sending_text,
                    attachments: Vec::new(),
                }],
                show_all: example.show_all,
                editing: example.editing.clone(),
                blocked: None,
                open: &example.queue_open,
                steer_shortcut: Some("⌘↵".to_owned()),
                edit_shortcut: Some("⌥↑".to_owned()),
            },
            &self.host,
            window,
            cx,
        );
        let older = older::status(
            example.older == Older::Loading,
            (example.older == Older::Failed).then_some("The server did not answer."),
            &view,
            cx,
        );
        let menu = example.menu.as_ref().map(|(menu, position, _)| {
            deferred(
                anchored()
                    .position(*position)
                    .snap_to_window_with_margin(px(8.))
                    .child(menu.clone()),
            )
        });
        let banner = question_banner::banner(
            &example.question,
            example.folded,
            example.draft.as_ref(),
            false,
            &example.focus,
            &view,
            cx,
        );
        let multi = example.question.question.multi_select == Some(true);
        let next = match example.older {
            Older::Loading => Older::Failed,
            Older::Failed => Older::Done,
            Older::Done => Older::Loading,
        };
        let host = self.host.clone();
        let step_older = Button::new("older")
            .ghost()
            .xsmall()
            .label("Older rows")
            .on_click(move |_, _, cx| {
                host.update(cx, |example, cx| {
                    example.older = next;
                    cx.notify();
                })
            });
        let host = self.host.clone();
        let switch = Button::new("multi")
            .ghost()
            .xsmall()
            .label(if multi {
                "Single choice"
            } else {
                "Multiple choice"
            })
            .on_click(move |_, _, cx| {
                host.update(cx, |example, cx| {
                    example.question = testing::question(!multi);
                    example.draft = None;
                    cx.notify();
                })
            });
        div()
            .relative()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(
                v_flex()
                    .id("messages")
                    .size_full()
                    .p_4()
                    .pt_12()
                    .gap_2()
                    .overflow_y_scroll()
                    .children(messages)
                    .child(queue)
                    .child(h_flex().gap_2().child(switch).child(step_older))
                    .child(banner),
            )
            .children(older)
            .children(menu)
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
                    size(px(760.), px(900.)),
                    cx,
                ))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                tern_ui::theme::install(cx);
                Theme::sync_system_appearance(Some(window), cx);
                tern_ui::surfaces::apply_backdrop(cx);
                cx.new(Page::new)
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
