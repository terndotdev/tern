//! The Pull Requests page on fake pull requests, without a server:
//! `cargo run -p tern-listings-view --example pages`, or the Issues page
//! with `-- issues`. A click on a row opens its detail, and the menus and
//! the search narrow the list as they do in the app. A right click on a link
//! shows its menu. Leaving the page, opening a thread or a link and starting
//! a thread print what they would do.

use gpui_kit::component::Theme;
use gpui_kit::*;
use tern_listings_view::content::{Ask, Content, LinkClick, ListProject, OfServer};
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
                cx.new(|cx| Page::new(issues, window, cx))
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

impl Page {
    fn new(issues: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let asks = Sends::new(
            cx.weak_entity(),
            window.window_handle(),
            |ask| ask,
            Self::take,
        );
        // The made-up bodies show no images, and the example reads none.
        let mut content = Content::new(asks, |src| src.to_owned().into());
        // The pages read made-up rows in place of a server's.
        #[cfg(debug_assertions)]
        content.show_fake();
        content.show_server(OfServer {
            projects: ["tern", "demo"]
                .map(|id| ListProject {
                    id: ProjectId(id.into()),
                    title: id.into(),
                })
                .into(),
            ..OfServer::default()
        });
        let content = cx.new(|_| content);
        let page = if issues {
            cx.new(|cx| IssuesPage::new(content, None, window, cx))
                .into()
        } else {
            cx.new(|cx| PullRequestsPage::new(content, None, window, cx))
                .into()
        };
        Self { page, menu: None }
    }

    fn take(&mut self, ask: Ask, window: &mut Window, cx: &mut Context<Self>) {
        match ask {
            Ask::OpenThread(thread) => println!("open thread {thread}"),
            Ask::StartThread(project, prompt) => {
                println!("start a thread in {project}:\n{prompt}");
            }
            Ask::Back => println!("back to the threads"),
            Ask::OpenLink(href, LinkClick::Open { .. }) => println!("open {href}"),
            Ask::OpenLink(href, LinkClick::Menu(position)) => {
                self.open_menu(&href, position, window, cx);
            }
        }
    }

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
