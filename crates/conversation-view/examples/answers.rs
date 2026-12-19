//! The lines a turn opens with, a plan and an answer, with no thread:
//! `cargo run -p tern-conversation-view --example answers`.
//!
//! They are `tern_conversation_view::testing`'s: a folded turn and an open
//! one, whose lines open and close on a click, the line of the turn under
//! way, which Stop and Keep Working switch between counting and stopping,
//! the plan, and the answer with its table, code and diagram. A code
//! block's Run prints its command, as there is no terminal to run it in.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::text::TextViewState;
use gpui_kit::component::{ActiveTheme as _, Sizable as _, Theme, h_flex, v_flex};
use gpui_kit::*;
use tern_conversation_view::answers;
use tern_conversation_view::images::{ImageHost, Items, SentImages};
use tern_conversation_view::testing::{self, TurnLine};
use tern_conversation_view::turns;
use tern_protocol::ids::{RunId, ThreadId};
use tern_ui::text;

/// What the lines and the answer ask of: the turns and whether the run is
/// being stopped. The window's content reads it while it draws, so it is an
/// entity of its own, as the thread view is to its list.
struct Example {
    turns: Vec<TurnLine>,
    since: SharedString,
    stopping: bool,
    sent: SentImages,
}

impl Example {
    fn new() -> Self {
        Self {
            turns: testing::turn_lines(),
            since: testing::working_since(),
            stopping: false,
            sent: SentImages::default(),
        }
    }
}

/// The example's answer shows no images, so there is no viewer to open.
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
}

/// The window's content: the lines, Stop, the plan and the answer.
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
            .child(h_flex().child(stop))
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
