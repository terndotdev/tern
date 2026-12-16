//! A browser tab on its own, beside an empty pane as the conversation:
//! `cargo run -p tern-preview-view --example browser [address]`. With an
//! address, such as `localhost:5173` or a path to an HTML file, it opens
//! there; without one it lists two made-up local servers, which open
//! whatever listens on their ports. Stopping one reaches no server.
//! `TERN_EXAMPLE_ORIGIN=<x>,<y>` opens it there, in screen points.

#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use gpui_kit::component::{ActiveTheme as _, Theme, h_flex};
use gpui_kit::*;
use tern_preview_view::panel::{PreviewPanel, Surroundings};
use tern_protocol::preview::DiscoveredLocalServer;
use tern_ui::text;

struct Example {
    panel: Entity<PreviewPanel>,
}

impl Example {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let address = std::env::args().nth(1);
        let panel = cx.new(|cx| {
            let mut panel = PreviewPanel::new(window, cx);
            let surroundings = Surroundings {
                server: Some("example".into()),
                this_mac: true,
                folder: std::env::current_dir().ok(),
                ..Surroundings::default()
            };
            panel.set_surroundings(surroundings, None, cx);
            panel.set_servers(
                "example",
                vec![server(5173, "node"), server(8000, "python3")],
                cx,
            );
            panel.set_shown(true, cx);
            if let Some(address) = address {
                panel.open_address(&address, window, cx);
            }
            panel
        });
        Self { panel }
    }
}

fn server(port: u16, name: &str) -> DiscoveredLocalServer {
    DiscoveredLocalServer {
        host: "127.0.0.1".into(),
        port,
        url: format!("http://localhost:{port}/"),
        process_name: Some(name.into()),
        pid: None,
        terminal: None,
        agent: None,
    }
}

impl Render for Example {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        h_flex()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(
                div()
                    .w(px(320.))
                    .h_full()
                    .border_r_1()
                    .border_color(theme.border),
            )
            .child(div().flex_1().h_full().child(self.panel.clone()))
    }
}

fn main() {
    gpui_kit::application()
        .with_assets(tern_ui::assets::AppAssets)
        .run(|cx| {
            gpui_kit::init(cx);
            cx.set_global(text::SystemLocale(text::system_locale()));
            cx.set_global(text::ChosenLocale(None));
            tern_preview_view::panel::init(cx);
            let size = size(px(1100.), px(760.));
            let origin = std::env::var("TERN_EXAMPLE_ORIGIN")
                .ok()
                .and_then(|origin| {
                    let (x, y) = origin.split_once(',')?;
                    Some(point(
                        px(x.trim().parse().ok()?),
                        px(y.trim().parse().ok()?),
                    ))
                });
            let bounds = match origin {
                Some(origin) => Bounds::new(origin, size),
                None => Bounds::centered(None, size, cx),
            };
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                tern_ui::theme::install(cx);
                Theme::sync_system_appearance(Some(window), cx);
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
