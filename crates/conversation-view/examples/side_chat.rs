//! A side chat's tab, without a thread beside it:
//! `cargo run -p tern-conversation-view --example side_chat`.
//!
//! The tab opens before the server lists the side chat, so it cannot be
//! deleted yet. "List it" does what the server would. Deleting asks first and
//! leaves the note that it is gone, and closing puts the tab away until
//! "Open again".

use gpui_kit::component::button::Button;
use gpui_kit::component::*;
use gpui_kit::*;
use tern_conversation_view::side_chat::{self, Asks, Body, SideChatTab};
use tern_protocol::ids::ThreadId;
use tern_ui::{Sends, text};

/// Where the example's side chat is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Starting,
    Listed,
    Deleted,
    Closed,
}

/// The window's content: the tab, over the buttons that move it on.
struct Example {
    side: ThreadId,
    state: State,
}

impl Example {
    fn set(&mut self, state: State, cx: &mut Context<Self>) {
        self.state = state;
        cx.notify();
    }
}

/// What a button of the tab asks for, which moves the example on to `state`.
fn moves_to<T: 'static>(state: State, window: &Window, cx: &Context<Example>) -> Sends<T> {
    Sends::new(
        cx.weak_entity(),
        window.window_handle(),
        move |_| state,
        |this, state, _, cx| this.set(state, cx),
    )
}

impl Render for Example {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let conversation = |listed| Body::Conversation {
            view: div()
                .p_3()
                .text_sm()
                .child("The side chat's conversation goes here.")
                .into_any_element(),
            listed,
        };
        let body = match self.state {
            State::Starting => Some(conversation(false)),
            State::Listed => Some(conversation(true)),
            State::Deleted => Some(Body::Deleted),
            State::Closed => None,
        };
        let tab = body.map(|body| {
            let tab = SideChatTab {
                side: self.side.clone(),
                title: "Why does the archive sort by date?".into(),
                body,
                asks: Asks::new(
                    moves_to(State::Closed, window, cx),
                    moves_to(State::Deleted, window, cx),
                ),
            };
            side_chat::render(tab, cx)
        });
        let button = |id: &'static str, label: &'static str, to: State, from: State| {
            Button::new(id)
                .label(label)
                .disabled(self.state != from)
                .on_click(cx.listener(move |this, _, _, cx| this.set(to, cx)))
        };
        v_flex()
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(div().flex_1().min_h_0().children(tab))
            .child(
                h_flex()
                    .justify_center()
                    .gap_2()
                    .p_3()
                    .child(button("list", "List it", State::Listed, State::Starting))
                    .child(button("open", "Open again", State::Listed, State::Closed)),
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
                    size(px(480.), px(420.)),
                    cx,
                ))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                tern_ui::theme::install(cx);
                Theme::sync_system_appearance(Some(window), cx);
                cx.new(|_| Example {
                    side: ThreadId("side".to_owned()),
                    state: State::Starting,
                })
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
