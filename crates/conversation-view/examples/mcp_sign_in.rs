//! Signing an MCP server in, on a fake server:
//! `cargo run -p tern-conversation-view --example mcp_sign_in`.
//!
//! The window opens the dialog for `tern_conversation::testing`'s notice
//! that asked `linear` to sign in, and says where that sign-in is. The fake
//! server gives a made-up approval page a moment after the dialog asks.
//! Finishing with an address that holds `fail` fails, as a sign-in the user
//! did not approve; any other address signs in and closes the dialog.

use std::rc::Rc;
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Theme, v_flex};
use gpui_kit::*;
use jiff::Timestamp;
use tern_conversation::mcp::{Asked, NoticeState};
use tern_conversation::testing;
use tern_conversation_view::mcp_sign_in::{self, Finished, Host, McpSignIns, Started};
use tern_protocol::mcp::{
    McpSignInCompleteInput, McpSignInCompleteResult, McpSignInStartInput, McpSignInStartResult,
};
use tern_ui::text;
use tokio::sync::oneshot;

/// How long the fake server takes to answer, so the dialog's waiting shows.
const ANSWERS_IN: Duration = Duration::from_millis(800);

/// The fake server, answering on the app's executor.
struct FakeHost(BackgroundExecutor);

impl Host for FakeHost {
    fn start(&self, _: McpSignInStartInput) -> Started {
        let (answer, receiver) = oneshot::channel();
        let timer = self.0.timer(ANSWERS_IN);
        self.0
            .spawn(async move {
                timer.await;
                let _ = answer.send(Ok(McpSignInStartResult {
                    authorization_url: Some(
                        "https://auth.example.com/oauth/authorize?client_id=tern-example"
                            .to_owned(),
                    ),
                    signed_in_at: None,
                }));
            })
            .detach();
        receiver
    }

    fn complete(&self, input: McpSignInCompleteInput) -> Finished {
        let (answer, receiver) = oneshot::channel();
        let timer = self.0.timer(ANSWERS_IN);
        self.0
            .spawn(async move {
                timer.await;
                let _ = answer.send(if input.callback_url.contains("fail") {
                    Err("The sign-in was not approved. Try again from the start.".to_owned())
                } else {
                    Ok(McpSignInCompleteResult {
                        signed_in_at: Timestamp::now().to_string(),
                    })
                });
            })
            .detach();
        receiver
    }
}

/// The window's content: where the sign-in is, and the button that opens it.
struct Example {
    request: Asked,
    _sign_ins: Subscription,
}

impl Render for Example {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let state = cx
            .try_global::<McpSignIns>()
            .and_then(|sign_ins| sign_ins.0.request(&self.request.target.server))
            .map(|(_, state)| state);
        let state = match state {
            None | Some(NoticeState::Needed) => "Needs to sign in".to_owned(),
            Some(NoticeState::Running) => "Signing in".to_owned(),
            Some(NoticeState::Failed(message)) => format!("Failed: {message}"),
            Some(NoticeState::SignedIn) => "Signed in".to_owned(),
        };
        let request = self.request.clone();
        v_flex()
            .size_full()
            .p_6()
            .gap_4()
            .items_start()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .text_sm()
            .child(format!("{}: {state}", request.target.server))
            .child(
                Button::new("open-sign-in")
                    .primary()
                    .label("Sign in…")
                    .on_click(move |_, window, cx| {
                        let host = Rc::new(FakeHost(cx.background_executor().clone()));
                        let request = request.clone();
                        mcp_sign_in::open(request.target, request.at, host, window, cx);
                    }),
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
            let request = testing::sign_in_request();
            mcp_sign_in::update_notices(cx, |notices| {
                notices.ask(request.clone());
            });
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(720.), px(560.)),
                    cx,
                ))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                tern_ui::theme::install(cx);
                Theme::sync_system_appearance(Some(window), cx);
                cx.new(|cx| Example {
                    request,
                    _sign_ins: cx.observe_global::<McpSignIns>(|_, cx| cx.notify()),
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
