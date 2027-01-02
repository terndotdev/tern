//! The connect form while tern follows no server, with the card that adds
//! this Mac's server: `cargo run -p tern-connections-view --example connect`.
//! ‘Use this Mac’ saves the server in tern's list under `HOME`, so run it
//! with a scratch `HOME` and `TERN_KEYCHAIN=off`.

use std::collections::BTreeSet;

use gpui_kit::component::{ActiveTheme as _, Theme};
use gpui_kit::*;
use tern_connections::form::{Form, Step};
use tern_connections::servers::ServerKey;
use tern_connections_view::connect::{Fields, render_connect};
use tern_connections_view::host::Host;
use tern_connections_view::prefs::Prefs;
use tern_core::Endpoint;
use tern_ui::text;

/// The window's content: the form, as it fills the window while there is no
/// server.
struct Example {
    form: Form,
    fields: Fields,
}

impl Host for Example {
    fn connect_form(&self) -> &Form {
        &self.form
    }

    fn step_form(&mut self, step: Step, cx: &mut Context<Self>) {
        self.form.take(step);
        cx.notify();
    }

    fn connect_fields(&self) -> &Fields {
        &self.fields
    }

    fn following_any(&self) -> bool {
        false
    }

    fn follows(&self, _: &ServerKey) -> bool {
        false
    }

    fn show_notice(&mut self, notice: SharedString, _: &mut Context<Self>) {
        self.form.take(Step::Say(Some(notice.into())));
    }

    fn withdraw_notice(&mut self, _: &SharedString, _: &mut Context<Self>) {}

    fn follow_node_lock(&mut self, _: &mut Context<Self>) -> bool {
        false
    }

    fn open_node_setting(&mut self, _: &mut Window, _: &mut Context<Self>) {}

    fn connect(&mut self, _: Endpoint, _: &mut Context<Self>) {}

    fn follow(&mut self, _: Endpoint, _: &mut Context<Self>) {}

    fn drop_server(&mut self, _: &ServerKey, _: &mut Context<Self>) {}
}

impl Render for Example {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(render_connect(self, None, cx))
    }
}

fn main() {
    gpui_kit::application()
        .with_assets(tern_ui::assets::AppAssets)
        .run(|cx| {
            gpui_kit::init(cx);
            cx.set_global(text::SystemLocale(text::system_locale()));
            cx.set_global(text::ChosenLocale(None));
            cx.set_global(Prefs {
                local_port: None,
                node_path: None,
                save_node_path: |_, _| {},
                dismissed_local: BTreeSet::new(),
                save_local_dismissed: |_, _, _| {},
            });
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(640.), px(480.)),
                    cx,
                ))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                tern_ui::theme::install(cx);
                Theme::sync_system_appearance(Some(window), cx);
                let locale = text::locale(cx);
                cx.new(|cx| Example {
                    form: Form::new(),
                    fields: Fields::new(locale, window, cx),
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
