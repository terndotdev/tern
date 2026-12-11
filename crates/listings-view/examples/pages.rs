//! The Pull Requests page on fake pull requests, without a server:
//! `cargo run -p tern-listings-view --example pages`. A click on a row
//! opens its detail, and the menus and the search narrow the list as they do
//! in the app. Leaving the page, opening a thread and starting one print what
//! they would do.

use gpui_kit::component::Theme;
use gpui_kit::*;
use tern_listings_view::host::{Host, ListProject};
use tern_listings_view::pulls_page::PullRequestsPage;
use tern_protocol::ids::ProjectId;
use tern_ui::text;

fn main() {
    gpui_kit::application()
        .with_assets(tern_ui::assets::AppAssets)
        .run(|cx| {
            gpui_kit::init(cx);
            cx.set_global(text::SystemLocale(text::system_locale()));
            cx.set_global(text::ChosenLocale(None));
            cx.set_global(Host {
                backend: |_| None,
                projects: |_| {
                    vec![
                        ListProject {
                            id: ProjectId("tern".into()),
                            title: "tern".into(),
                        },
                        ListProject {
                            id: ProjectId("demo".into()),
                            title: "demo".into(),
                        },
                    ]
                },
                threads: |_| Vec::new(),
                open_thread: |id, _, _| println!("open thread {id}"),
                start_thread: |project, prompt, _, _| {
                    println!("start a thread in {project}:\n{prompt}")
                },
                back: |_, _| println!("back to the threads"),
                // The pages read made-up rows in place of a server's.
                fake: true,
            });
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(1280.), px(820.)),
                    cx,
                ))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                tern_ui::theme::install(cx);
                Theme::sync_system_appearance(Some(window), cx);
                cx.new(|cx| PullRequestsPage::new(window, cx))
            })
            .expect("failed to open the example window");
            cx.activate(true);
        });
}
