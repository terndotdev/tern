//! The user's messages and the question banner, with no thread:
//! `cargo run -p tern-conversation-view --example messages`.
//!
//! They are `tern_conversation_view::testing`'s: a message that rewinds,
//! one with a file mention and an attachment, a long one that folds with
//! Show full message, two steers, another agent's message, one from a linked
//! server, a schedule's prompt and the server's messages, each with its
//! actions and time while the pointer is on it, and under them a question,
//! whose header folds it and whose options pick on a click or a digit.
//! Multiple choice switches it to take several. A rewind and what opens a
//! message's source print what they would do, as there is no thread to do
//! it in.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, Theme, h_flex, v_flex};
use gpui_kit::*;
use tern_conversation::questions::{self, Draft};
use tern_conversation_view::message_actions::MESSAGE_GROUP;
use tern_conversation_view::question_banner::{self, ActiveQuestion};
use tern_conversation_view::testing::{self, UserMessage};
use tern_conversation_view::user_messages::{self, ScheduleLabels};
use tern_protocol::ids::{RuntimeRequestId, ScheduledTaskId, ThreadId};
use tern_ui::text;

/// What the messages and the banner ask of: which messages are open, how
/// tall each measured, and the question with what was picked. The window's
/// content reads it while it draws, so it is an entity of its own, as the
/// thread view is to its list.
struct Example {
    messages: Vec<UserMessage>,
    expanded: HashSet<SharedString>,
    heights: Rc<RefCell<HashMap<SharedString, f32>>>,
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

    fn ask_rewind(
        &mut self,
        turn_count: u64,
        text: SharedString,
        _: &mut Window,
        _: &mut Context<Self>,
    ) {
        println!("Rewind to turn {turn_count}, before \"{text}\"");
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
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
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
                        chips: None,
                        images: None,
                    },
                    &example.expanded,
                    &example.heights,
                    &view,
                    None,
                    cx,
                );
                // In the hover group its actions show in, as the thread
                // view's message menu puts it.
                div()
                    .id(SharedString::from(format!("group-{}", message.id)))
                    .group(MESSAGE_GROUP)
                    .w_full()
                    .child(row)
            })
            .collect::<Vec<_>>();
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
        v_flex()
            .id("messages")
            .size_full()
            .p_4()
            .gap_2()
            .overflow_y_scroll()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .children(messages)
            .child(h_flex().child(switch))
            .child(banner)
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
