//! The notice of two runs that ended unexpectedly, and the dialog it opens:
//! `cargo run -p tern-crash-reports-view --example crash_report`. The reports
//! are made up and kept in a temporary folder. Copying one and opening the
//! issue page work as in the app.

use gpui_kit::component::*;
use gpui_kit::*;
use tern_crash_reports::{Redactor, SystemReports, testing};
use tern_ui::text;

struct Example;

impl Render for Example {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        h_flex()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(
                v_flex()
                    .w(px(260.))
                    .h_full()
                    .justify_end()
                    .bg(theme.sidebar)
                    .border_r_1()
                    .border_color(theme.sidebar_border)
                    .children(tern_crash_reports_view::notice(cx)),
            )
    }
}

fn main() -> std::io::Result<()> {
    let folder = tempfile::tempdir()?;
    for report in testing::unread() {
        let path = folder.path().join(format!("report-{}.json", report.id));
        std::fs::write(path, serde_json::to_vec(&report)?)?;
    }
    let reports = folder.path().to_owned();
    gpui_kit::application()
        .with_assets(tern_ui::assets::AppAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            cx.set_global(text::SystemLocale(text::system_locale()));
            let system = SystemReports::in_folders(Vec::new(), Redactor::default());
            tern_crash_reports_view::install(reports, system, cx);
            cx.on_window_closed(|cx, _| cx.quit()).detach();
            let bounds = Bounds::centered(None, size(px(1000.), px(720.)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                tern_ui::theme::install(cx);
                Theme::sync_system_appearance(Some(window), cx);
                tern_ui::surfaces::apply_backdrop(cx);
                cx.new(|_| Example)
            })
            .unwrap_or_else(|error| {
                eprintln!(
                    "Could not open the example window. Check your display and try again. {error}"
                );
                std::process::exit(1);
            });
            cx.activate(true);
        });
    Ok(())
}
