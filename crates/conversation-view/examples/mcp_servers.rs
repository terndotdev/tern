//! The MCP servers settings section on a fake server, without a server:
//! `cargo run -p tern-conversation-view --example mcp_servers`.
//!
//! The section lists a command, an address, one turned off that asked to
//! sign in, and one of a kind tern cannot edit, with two startup notices
//! hidden. Adding, editing, switching and deleting a server change the fake
//! server's list, which keeps a typed secret as it is where a server would
//! hide it. Signing in marks the server signed in at once.

use std::collections::BTreeMap;
use std::rc::Rc;

use gpui_kit::component::{ActiveTheme as _, Theme};
use gpui_kit::*;
use tern_conversation::mcp::{Asked, MutedNotices, NoticeState};
use tern_conversation::testing;
use tern_conversation_view::mcp_servers::{Answer, Host, McpServersView};
use tern_protocol::mcp::McpServerConfig;
use tern_protocol::server::ServerSettings;
use tern_protocol::thread::McpStartupFailure;
use tern_ui::text;
use tokio::sync::oneshot;

/// The fake server's MCP servers, where its one sign-in is, and the notices
/// the user hid.
struct FakeServer {
    servers: BTreeMap<String, McpServerConfig>,
    signed_in: bool,
    muted: MutedNotices,
}

impl Global for FakeServer {}

/// The section's way to the fake server.
struct FakeHost;

impl Host for FakeHost {
    fn servers(&self, cx: &App) -> Option<BTreeMap<String, McpServerConfig>> {
        Some(cx.try_global::<FakeServer>()?.servers.clone())
    }

    fn connected(&self, cx: &App) -> bool {
        cx.has_global::<FakeServer>()
    }

    fn server(&self, _: &App) -> Option<String> {
        Some("http://127.0.0.1".to_owned())
    }

    fn send(
        &self,
        _: &str,
        patch: BTreeMap<String, Option<McpServerConfig>>,
        cx: &App,
    ) -> Option<Answer> {
        let (answer, receiver) = oneshot::channel();
        cx.spawn(async move |cx| {
            let servers = cx.update_global::<FakeServer, _>(|server, _| {
                // As the server does: a name with a config is saved whole,
                // a name without one is removed.
                for (name, config) in patch {
                    match config {
                        Some(config) => server.servers.insert(name, config),
                        None => server.servers.remove(&name),
                    };
                }
                server.servers.clone()
            });
            let _ = answer.send(Ok(ServerSettings {
                mcp_servers: servers,
                ..ServerSettings::default()
            }));
        })
        .detach();
        Some(receiver)
    }

    fn sign_in_request(&self, server: &str, cx: &App) -> Option<(Asked, NoticeState)> {
        let request = testing::sign_in_request();
        if request.target.server != server {
            return None;
        }
        let state = if cx.try_global::<FakeServer>()?.signed_in {
            NoticeState::SignedIn
        } else {
            NoticeState::Needed
        };
        Some((request, state))
    }

    fn sign_in(&self, _: Asked, _: &mut Window, cx: &mut App) {
        cx.update_global::<FakeServer, _>(|server, _| server.signed_in = true);
    }

    fn muted_notices(&self, cx: &App) -> MutedNotices {
        cx.try_global::<FakeServer>()
            .map(|server| server.muted.clone())
            .unwrap_or_default()
    }

    fn show_notices(&self, server: &str, failure: McpStartupFailure, cx: &mut App) {
        cx.update_global::<FakeServer, _>(|fake, _| {
            fake.muted.unmute(server, failure);
        });
    }

    fn observe(&self, cx: &mut Context<McpServersView>) -> Vec<Subscription> {
        vec![cx.observe_global::<FakeServer>(|_, cx| cx.notify())]
    }
}

/// The window's content: the section, as wide as the settings page shows it.
struct Example {
    section: Entity<McpServersView>,
    scroll: ScrollHandle,
}

impl Render for Example {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("example")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .p_6()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(div().w(px(640.)).child(self.section.clone()))
    }
}

fn main() {
    gpui_kit::application()
        .with_assets(tern_ui::assets::AppAssets)
        .run(|cx| {
            gpui_kit::init(cx);
            cx.set_global(text::SystemLocale(text::system_locale()));
            cx.set_global(text::ChosenLocale(None));
            cx.set_global(FakeServer {
                servers: testing::mcp_servers(),
                signed_in: false,
                muted: testing::muted_notices(),
            });
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(720.), px(800.)),
                    cx,
                ))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                tern_ui::theme::install(cx);
                Theme::sync_system_appearance(Some(window), cx);
                cx.new(|cx| Example {
                    section: cx.new(|cx| McpServersView::new(Rc::new(FakeHost), cx)),
                    scroll: ScrollHandle::new(),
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
