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

use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, Theme, h_flex, v_flex};
use gpui_kit::*;
use tern_conversation_view::conversation::Ask;
use tern_conversation_view::message_actions::MESSAGE_GROUP;
use tern_conversation_view::rows::{Changes, RowAsk, RowContext};
use tern_conversation_view::testing::{self, Approval, TurnLine};
use tern_conversation_view::{answers, approvals, changes, turns};
use tern_ui::{Sends, text};

/// The window's content: the lines, Stop, the plan, the answers, the card
/// and the approvals, with what they are drawn with.
struct Example {
    turns: Vec<TurnLine>,
    since: SharedString,
    approvals: Vec<Approval>,
    context: RowContext,
}

impl Example {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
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
        let asks = Sends::new(
            cx.weak_entity(),
            window.window_handle(),
            |ask| ask,
            Self::take,
        );
        Self {
            turns: testing::turn_lines(),
            since: testing::working_since(),
            approvals: testing::approvals(),
            context: RowContext {
                // A folder, so the shell block offers Run.
                folder: Some(env!("CARGO_MANIFEST_DIR").into()),
                ..testing::row_context(asks)
            },
        }
    }

    fn take(&mut self, ask: RowAsk, _: &mut Window, cx: &mut Context<Self>) {
        match ask {
            RowAsk::ToggleTurn(key) => {
                for turn in self.turns.iter_mut().filter(|turn| turn.key == key) {
                    turn.open = !turn.open;
                }
            }
            RowAsk::Window(ask) => {
                testing::tell(&ask);
                if let Ask::Respond { request, .. } = ask {
                    Rc::make_mut(&mut self.context.responding).insert(request);
                }
            }
            _ => {}
        }
        cx.notify();
    }
}

/// An answer's row, in the hover group its actions show in, as the thread
/// view's message menu puts it.
fn in_message_group(id: &'static str, row: AnyElement) -> Stateful<Div> {
    div().id(id).group(MESSAGE_GROUP).w_full().child(row)
}

impl Render for Example {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let context = &self.context;
        let turns = self.turns.iter();
        let turns = turns
            .map(|turn| turns::turn_line(&turn.key, &turn.label, turn.open, &context.asks, cx))
            .collect::<Vec<_>>();
        let silence = context.silence.as_ref();
        let working = turns::working_line(Some(&self.since), context.stopping, silence, cx);
        let silent = Button::new("silent")
            .ghost()
            .xsmall()
            .label("Silent")
            .on_click(cx.listener(|example, _, _, cx| {
                let shown = example.context.silence.take();
                example.context.silence = testing::next_silence(shown);
                cx.notify();
            }));
        let stop = Button::new("stop")
            .ghost()
            .xsmall()
            .label(if context.stopping {
                "Keep Working"
            } else {
                "Stop"
            })
            .on_click(cx.listener(|example, _, _, cx| {
                example.context.stopping = !example.context.stopping;
                cx.notify();
            }));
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
            context,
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
            context,
            None,
            cx,
        );
        let turn = testing::CHANGES;
        let changes = Changes {
            id: "changes".into(),
            turn_count: turn.turn_count,
            files: turn.files,
            additions: turn.additions,
            deletions: turn.deletions,
        };
        let card = changes::card(&changes, context, cx);
        let approvals = self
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
                    context,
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
                context,
                None,
                cx,
            ))
            .child(
                answers::markdown(
                    "answer".into(),
                    testing::ANSWER.into(),
                    cx.theme().foreground.opacity(0.9),
                    false,
                    context,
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
