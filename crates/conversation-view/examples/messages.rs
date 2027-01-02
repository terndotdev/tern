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
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::PopupMenu;
use gpui_kit::component::{ActiveTheme as _, Sizable as _, Theme, h_flex, v_flex};
use gpui_kit::*;
use tern_conversation::Author;
use tern_conversation::questions::{self, ShownQuestion};
use tern_conversation_view::images::{ImageAsk, Images};
use tern_conversation_view::message_menu::{self, MessageTarget};
use tern_conversation_view::over::Over;
use tern_conversation_view::question_banner::{self, QuestionAsk};
use tern_conversation_view::queue::{self, QueueAsk};
use tern_conversation_view::rewind_dialog::{self, Chosen, Rewind};
use tern_conversation_view::rows::{RowAsk, RowContext};
use tern_conversation_view::testing::{self, Queued, UserMessage};
use tern_conversation_view::{chip_text, older, sent_images, user_messages};
use tern_protocol::ids::RunId;
use tern_ui::{Sends, text};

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
/// own.
struct Example {
    messages: Vec<UserMessage>,
    heights: Rc<RefCell<HashMap<SharedString, f32>>>,
    queue: Vec<Queued>,
    queue_open: HashSet<RunId>,
    show_all: bool,
    editing: Option<RunId>,
    over: Entity<Over>,
    older: Older,
    context: RowContext,
    question: ShownQuestion,
    focus: FocusHandle,
}

/// The question, with nothing picked for it yet.
fn asked(multi: bool) -> ShownQuestion {
    ShownQuestion {
        active: testing::question(multi),
        folded: false,
        draft: None,
        responding: false,
    }
}

impl Example {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let asks = Sends::new(
            cx.weak_entity(),
            window.window_handle(),
            |ask| ask,
            |_, ask, _, _| match ask {
                ImageAsk::View { index, .. } => println!("Open the viewer at image {index}"),
                ImageAsk::Menu { index, .. } => println!("Open the menu of image {index}"),
            },
        );
        let rows = Sends::new(
            cx.weak_entity(),
            window.window_handle(),
            |ask| ask,
            Self::take_row_ask,
        );
        Self {
            messages: testing::user_messages(),
            heights: Rc::default(),
            queue: testing::queue(),
            queue_open: HashSet::new(),
            show_all: false,
            editing: None,
            over: cx.new(|_| Over::default()),
            older: Older::Loading,
            context: RowContext {
                images: Images {
                    asks,
                    sent: testing::sent_images(),
                },
                ..testing::row_context(rows)
            },
            question: asked(false),
            focus: cx.focus_handle(),
        }
    }

    fn take_row_ask(&mut self, ask: RowAsk, window: &mut Window, cx: &mut Context<Self>) {
        match ask {
            RowAsk::Toggle { id, .. } => {
                let expanded = Rc::make_mut(&mut self.context.expanded);
                if !expanded.remove(id.as_ref()) {
                    expanded.insert(id.to_string());
                }
            }
            // It asks as the conversation does, with the files offered too.
            RowAsk::Rewind(rewind) => {
                let chosen = Sends::heard_by(|chosen: Chosen, _| {
                    let Rewind {
                        turn_count, text, ..
                    } = chosen.rewind;
                    let what = if chosen.restore_files {
                        "and its files "
                    } else {
                        ""
                    };
                    println!(
                        "Rewind the conversation {what}to turn {turn_count}, before \"{text}\""
                    );
                });
                rewind_dialog::ask(rewind, true, chosen, window, cx);
            }
            RowAsk::Menu {
                target,
                link,
                selected,
                position,
            } => {
                let (rows, uses) = (self.context.asks.clone(), self.context.uses.clone());
                let menu = PopupMenu::build(window, cx, move |menu, _, cx| {
                    message_menu::menu(menu, &target, link.as_ref(), &selected, &rows, &uses, cx)
                });
                let over = self.over.clone();
                over.update(cx, |over, cx| over.open_menu(menu, position, window, cx));
            }
            RowAsk::LoadOlder => self.older = Older::Loading,
            RowAsk::Window(ask) => testing::tell(&ask),
            // The example's column takes each row's height as it draws, and does not
            // follow its newest rows.
            _ => {}
        }
        cx.notify();
    }

    fn take_question_ask(&mut self, ask: QuestionAsk, _: &mut Window, cx: &mut Context<Self>) {
        let shown = &mut self.question;
        match ask {
            QuestionAsk::Fold(_) => shown.folded = !shown.folded,
            QuestionAsk::Pick { value, .. } => {
                let (question, draft) = (&shown.active.question, shown.draft.as_ref());
                shown.draft = Some(questions::toggle(question, draft, &value));
            }
        }
        cx.notify();
    }

    fn take_queue_ask(&mut self, ask: QueueAsk, _: &mut Window, cx: &mut Context<Self>) {
        match ask {
            QueueAsk::SendNow(run) => println!("Send {} now", run.as_str()),
            QueueAsk::Edit(run) => self.editing = Some(run),
            QueueAsk::CancelEdit => self.editing = None,
            QueueAsk::OpenThread(thread) => println!("Open the thread {}", thread.as_str()),
            QueueAsk::Remove(run) => self.queue.retain(|queued| queued.run != run),
            QueueAsk::Fold(run) => {
                if !self.queue_open.remove(&run) {
                    self.queue_open.insert(run);
                }
            }
            QueueAsk::ShowAll => self.show_all = !self.show_all,
        }
        cx.notify();
    }
}

/// The window's content: the messages, the question and the switch to
/// multiple choice.
struct Page {
    host: Entity<Example>,
    _observe: Subscription,
}

impl Page {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let host = cx.new(|cx| Example::new(window, cx));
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
        let context = &example.context;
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
                        rewind: &message.rewind,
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
                                    None,
                                    context,
                                    cx,
                                )
                            }) as Box<dyn FnOnce(&App) -> AnyElement>
                        }),
                        images: (!message.images.is_empty()).then(|| {
                            Box::new(|has_bubble, cx: &App| {
                                sent_images::sent_images(
                                    &message.id,
                                    &message.images,
                                    &context.images,
                                    has_bubble,
                                    cx,
                                )
                            })
                                as Box<dyn FnOnce(bool, &App) -> AnyElement>
                        }),
                    },
                    &example.heights,
                    context,
                    None,
                    cx,
                );
                let target = MessageTarget {
                    author: Author::User,
                    text: message.text.clone(),
                    fork: None,
                    rewind: message.rewind.clone(),
                };
                message_menu::with_menu(row, &message.id, target, &context.asks)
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
                blocked: false,
                open: &example.queue_open,
                titles: &context.titles,
                words: (context.uses.queue)(cx),
            },
            &context.images,
            &Sends::new(
                view.clone(),
                window.window_handle(),
                |ask| ask,
                Example::take_queue_ask,
            ),
            &context.uses,
            cx,
        );
        let older = older::status(
            example.older == Older::Loading,
            (example.older == Older::Failed).then_some("The server did not answer."),
            &context.asks,
            cx,
        );
        let over = example.over.clone();
        let banner = question_banner::banner(
            &example.question,
            &example.focus,
            &Sends::new(
                view.clone(),
                window.window_handle(),
                |ask| ask,
                Example::take_question_ask,
            ),
            cx,
        );
        let multi = example.question.active.question.multi_select == Some(true);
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
                    example.question = asked(!multi);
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
            .child(over)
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
                cx.new(|cx| Page::new(window, cx))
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
