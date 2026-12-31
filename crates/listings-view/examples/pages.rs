//! The Pull Requests page on fake pull requests, without a server:
//! `cargo run -p tern-listings-view --example pages`, or the Issues page
//! with `-- issues`. A click on a row opens its detail, and the menus and
//! the search narrow the list as they do in the app. A right click on a link
//! shows its menu. Leaving the page, opening a thread or a link and starting
//! a thread print what they would do.

use std::collections::HashSet;

use gpui_kit::component::Theme;
use gpui_kit::*;
use tern_listings_view::host::{Host, LinkClick, ListProject};
use tern_listings_view::issues_page::IssuesPage;
use tern_listings_view::link_menu::{Asks, Closed, LinkMenu, OpenLink};
use tern_listings_view::pulls_page::PullRequestsPage;
use tern_protocol::ids::ProjectId;
use tern_ui::{Sends, text};

fn main() {
    let issues = std::env::args().nth(1).as_deref() == Some("issues");
    gpui_kit::application()
        .with_assets(tern_ui::assets::AppAssets)
        .run(move |cx| {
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
                step_threads: |_| HashSet::new(),
                open_thread: |id, _, _| println!("open thread {id}"),
                start_thread: |project, prompt, _, _| {
                    println!("start a thread in {project}:\n{prompt}")
                },
                back: |_, _| println!("back to the threads"),
                // The made-up bodies show no images, and the example reads none.
                open_link: |href, click, window, cx| {
                    let page = cx.global::<Shown>().0.clone();
                    // The page lives as long as the example's window.
                    let _ = page.update(cx, |page, cx| match click {
                        LinkClick::Open { .. } => println!("open {href}"),
                        LinkClick::Menu(position) => page.open_menu(href, position, window, cx),
                    });
                },
                image: |src| ImageSource::from(src.to_owned()),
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
            gpui_kit::open_window(options, cx, move |window, cx| {
                tern_ui::theme::install(cx);
                Theme::sync_system_appearance(Some(window), cx);
                let page: AnyView = if issues {
                    cx.new(|cx| IssuesPage::new(None, window, cx)).into()
                } else {
                    cx.new(|cx| PullRequestsPage::new(None, window, cx)).into()
                };
                let page = cx.new(|_| Page { page, menu: None });
                cx.set_global(Shown(page.downgrade()));
                page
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

/// The page the example shows, either one, with the menu of a link in it.
struct Page {
    page: AnyView,
    menu: Option<LinkMenu>,
}

/// The page the links reach.
struct Shown(WeakEntity<Page>);

impl Global for Shown {}

impl Page {
    fn open_menu(
        &mut self,
        href: &str,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (page, handle) = (cx.weak_entity(), window.window_handle());
        let asks = Asks::new(
            Sends::new(
                page.clone(),
                handle,
                |asked| asked,
                |_, OpenLink { href, place }, _, _| println!("open {href} in {place:?}"),
            ),
            Sends::new(
                page,
                handle,
                |asked| asked,
                |page: &mut Self, Closed, _, cx| {
                    page.menu = None;
                    cx.notify();
                },
            ),
        );
        let menu = LinkMenu::new(href.to_owned(), true, position, asks, window, cx);
        self.menu = Some(menu);
        cx.notify();
    }
}

impl Render for Page {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .child(self.page.clone())
            .children(self.menu.as_ref().map(LinkMenu::render))
    }
}
