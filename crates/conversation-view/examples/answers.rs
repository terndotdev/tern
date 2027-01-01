//! The lines a turn opens with, a plan, answers, a turn's changes and
//! approvals, with no thread:
//! `cargo run -p tern-conversation-view --example answers`.
//!
//! They are `tern_conversation_view::testing`'s: a folded turn and an open
//! one, whose lines open and close on a click, the line of the turn under
//! way, which Stop and Keep Working switch between counting and stopping and
//! Silent has say that the agent does not answer, by a longer name each time,
//! the plan, the answer with its table, code and diagram, an answer that
//! closes its response with copy, fork and its time under it while the
//! pointer is on it, an answer that stopped, the card of what a turn
//! changed, and approvals, whose buttons wait once pressed. A code block's
//! Run, a fork, a link, the card and an approval's answer print what they
//! would do, as there is no thread to do it in.

use std::collections::HashSet;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::text::TextViewState;
use gpui_kit::component::{ActiveTheme as _, Sizable as _, Theme, h_flex, v_flex};
use gpui_kit::*;
use tern_conversation::facts::Silence;
use tern_conversation_view::images::{ImageHost, Items, SentImages};
use tern_conversation_view::message_actions::MESSAGE_GROUP;
use tern_conversation_view::testing::{self, Approval, TurnLine};
use tern_conversation_view::{answers, approvals, changes, turns};
use tern_protocol::ids::{RunId, RuntimeRequestId, ThreadId};
use tern_protocol::thread::ApprovalDecision;
use tern_ui::text;

/// What the lines, the answers, the card and the approvals ask of: the
/// turns, whether the run is being stopped and the answers on their way.
/// The window's content reads it while it draws, so it is an entity of its
/// own, as the thread view is to its list.
struct Example {
    turns: Vec<TurnLine>,
    since: SharedString,
    stopping: bool,
    silence: Option<Silence>,
    sent: SentImages,
    approvals: Vec<Approval>,
    responding: HashSet<RuntimeRequestId>,
}

impl Example {
    fn new() -> Self {
        Self {
            turns: testing::turn_lines(),
            since: testing::working_since(),
            stopping: false,
            silence: None,
            sent: SentImages::default(),
            approvals: testing::approvals(),
            responding: HashSet::new(),
        }
    }
}

/// The example's answers show no images, so there is no viewer to open.
impl ImageHost for Example {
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

impl answers::Host for Example {
    fn folder(&self) -> Option<SharedString> {
        // A folder, so the shell block offers Run.
        Some(env!("CARGO_MANIFEST_DIR").into())
    }

    fn kept_text(&self, _: &SharedString) -> Option<Entity<TextViewState>> {
        // The text view keeps its own parsed text.
        None
    }

    fn run_in_terminal(&mut self, command: String, _: &mut Context<Self>) {
        println!("Run in a terminal: {command}");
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

impl turns::Host for Example {
    fn toggle_turn(&mut self, key: SharedString, cx: &mut Context<Self>) {
        for turn in &mut self.turns {
            if turn.key == key {
                turn.open = !turn.open;
            }
        }
        cx.notify();
    }

    fn stopping(&self) -> bool {
        self.stopping
    }

    fn silence(&self) -> Option<&Silence> {
        self.silence.as_ref()
    }
}

impl changes::Host for Example {
    fn show_changes(&mut self, turn_count: u64, _: &mut Context<Self>) {
        println!("Show what turn {turn_count} changed");
    }

    /// The counts as plain numbers, as the Changes tab is another
    /// feature's.
    fn counts(additions: u64, deletions: u64, cx: &App) -> AnyElement {
        let theme = cx.theme();
        h_flex()
            .gap_1()
            .child(
                div()
                    .text_color(theme.success)
                    .child(format!("+{additions}")),
            )
            .child(
                div()
                    .text_color(theme.danger)
                    .child(format!("−{deletions}")),
            )
            .into_any_element()
    }
}

impl approvals::Host for Example {
    fn responding(&self, request: &RuntimeRequestId) -> bool {
        self.responding.contains(request)
    }

    fn respond(
        &mut self,
        request: RuntimeRequestId,
        decision: ApprovalDecision,
        cx: &mut Context<Self>,
    ) {
        println!("Answer {} with {decision:?}", request.as_str());
        self.responding.insert(request);
        cx.notify();
    }
}

/// The window's content: the lines, Stop, the plan, the answers, the card
/// and the approvals.
struct Page {
    host: Entity<Example>,
    _observe: Subscription,
}

impl Page {
    fn new(cx: &mut Context<Self>) -> Self {
        let host = cx.new(|_| Example::new());
        let observe = cx.observe(&host, |_, _, cx| cx.notify());
        // The working line counts up each second, as the thread view's
        // clock repaints it.
        cx.spawn(async |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(1))
                    .await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        })
        .detach();
        Self {
            host,
            _observe: observe,
        }
    }
}

/// An answer's row, in the hover group its actions show in, as the thread
/// view's message menu puts it.
fn in_message_group(id: &'static str, row: AnyElement) -> Stateful<Div> {
    div().id(id).group(MESSAGE_GROUP).w_full().child(row)
}

impl Render for Page {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view = self.host.downgrade();
        let example = self.host.read(cx);
        let turns = example
            .turns
            .iter()
            .map(|turn| turns::turn_line(&turn.key, &turn.label, turn.open, &view, cx))
            .collect::<Vec<_>>();
        let working = turns::working_line(Some(&example.since), &view, cx);
        let host = self.host.clone();
        let silent = Button::new("silent")
            .ghost()
            .xsmall()
            .label("Silent")
            .on_click(move |_, _, cx| {
                host.update(cx, |example, cx| {
                    example.silence = testing::next_silence(example.silence.take());
                    cx.notify();
                })
            });
        let host = self.host.clone();
        let stop = Button::new("stop")
            .ghost()
            .xsmall()
            .label(if example.stopping {
                "Keep Working"
            } else {
                "Stop"
            })
            .on_click(move |_, _, cx| {
                host.update(cx, |example, cx| {
                    example.stopping = !example.stopping;
                    cx.notify();
                })
            });
        let fork = Some(testing::fork());
        let time = Some(SharedString::from(testing::ANSWER_TIME));
        let closing = answers::answer(
            answers::Answer {
                id: &"closing".into(),
                text: &testing::CLOSING_ANSWER.into(),
                streaming: false,
                fork: &fork,
                unfinished: None,
                time: &time,
                closing: true,
            },
            &view,
            None,
            cx,
        );
        let (stopped_text, stopped_status) = testing::UNFINISHED_ANSWER;
        let stopped = answers::answer(
            answers::Answer {
                id: &"stopped".into(),
                text: &stopped_text.into(),
                streaming: false,
                fork: &None,
                unfinished: Some(stopped_status),
                time: &time,
                closing: true,
            },
            &view,
            None,
            cx,
        );
        let turn = testing::CHANGES;
        let card = changes::card(
            &"changes".into(),
            turn.turn_count,
            turn.files,
            turn.additions,
            turn.deletions,
            &view,
            cx,
        );
        let approvals = example
            .approvals
            .iter()
            .enumerate()
            .map(|(index, approval)| {
                approvals::approval_row(
                    index,
                    &approval.request,
                    approval.kind,
                    approval.prompt.as_ref(),
                    approval.server,
                    approval.reason.as_ref(),
                    &approval.options,
                    approval.can_respond,
                    &view,
                    cx,
                )
            })
            .collect::<Vec<_>>();
        v_flex()
            .id("answers")
            .size_full()
            .p_4()
            .gap_2()
            .overflow_y_scroll()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .children(turns)
            .child(working)
            .child(h_flex().child(stop).child(silent))
            .child(answers::plan(
                &"plan".into(),
                &testing::PLAN.into(),
                &view,
                None,
                cx,
            ))
            .child(
                answers::markdown(
                    "answer".into(),
                    testing::ANSWER.into(),
                    cx.theme().foreground.opacity(0.9),
                    false,
                    &view,
                    None,
                    cx,
                )
                .motion(answers::stream_fade(false)),
            )
            .child(in_message_group("closing-group", closing))
            .child(card)
            .child(in_message_group("stopped-group", stopped))
            .children(approvals)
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
