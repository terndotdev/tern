//! The Node path setting under Local server, on a path kept in memory:
//! `cargo run -p tern-connections-view --example node_setting`. It checks
//! the Node this Mac has, or the one typed or chosen.

use gpui_kit::component::{ActiveTheme as _, Theme};
use gpui_kit::*;
use tern_connections_view::node_setting::NodeSetting;
use tern_ui::text;

/// The window's content: the setting, as wide as the settings page shows it.
struct Example {
    setting: Entity<NodeSetting>,
}

impl Render for Example {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .p_6()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(div().w(px(640.)).child(self.setting.clone()))
    }
}

/// The path as the app keeps it: trimmed, and none when it is empty.
fn kept(path: Option<String>) -> Option<String> {
    path.map(|path| path.trim().to_owned())
        .filter(|path| !path.is_empty())
}

fn main() {
    gpui_kit::application()
        .with_assets(tern_ui::assets::AppAssets)
        .run(|cx| {
            gpui_kit::init(cx);
            cx.set_global(text::SystemLocale(text::system_locale()));
            cx.set_global(text::ChosenLocale(None));
            cx.set_global(tern_connections_view::prefs::Prefs {
                local_port: None,
                node_path: None,
                save_node_path: |path, cx| {
                    cx.update_global::<tern_connections_view::prefs::Prefs, _>(|prefs, _| {
                        prefs.node_path = kept(path)
                    });
                },
                dismissed_local: Default::default(),
                save_local_dismissed: |_, _, _| {},
            });
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(720.), px(240.)),
                    cx,
                ))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                tern_ui::theme::install(cx);
                Theme::sync_system_appearance(Some(window), cx);
                cx.new(|cx| Example {
                    setting: cx.new(|cx| NodeSetting::new(window, cx)),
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
