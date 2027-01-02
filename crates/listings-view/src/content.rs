//! What the pages show of the window, and how they ask it for something.

use std::collections::HashSet;

use gpui_kit::{App, ClickEvent, Entity, ImageSource, MouseButton, Pixels, Point};
use tern_backend::Backend;
use tern_protocol::ids::{ProjectId, ThreadId};
use tern_protocol::shell::ThreadShell;
use tern_ui::Sends;

/// A project a page can narrow its list to.
#[derive(Debug, Clone, PartialEq)]
pub struct ListProject {
    pub id: ProjectId,
    pub title: String,
}

/// How a link was clicked.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum LinkClick {
    Open { other_way: bool },
    Menu(Point<Pixels>),
}

/// What the user asks of the window.
#[derive(Debug, Clone, PartialEq)]
pub enum Ask {
    /// To leave the page for a thread.
    OpenThread(ThreadId),
    /// To leave the page for a new thread in a project, its composer holding this prompt.
    StartThread(ProjectId, String),
    /// To leave the page for the threads.
    Back,
    /// To open a link, or to show its menu.
    OpenLink(String, LinkClick),
}

/// What the server on screen has for the pages.
#[derive(Default)]
pub struct OfServer {
    /// While it is connected.
    pub backend: Option<Backend>,
    /// In the sidebar's order.
    pub projects: Vec<ListProject>,
    /// Those that the detail panels link.
    pub threads: Vec<ThreadShell>,
    /// Which of them say how the agents of workflow runs that go on stand. They are on no
    /// thread list, and mark the rows all the same.
    pub steps: HashSet<ThreadId>,
}

/// The app keeps one for as long as the window is there. It says what is so by now each time
/// it draws the window, and before a page reads its list.
pub struct Content {
    asks: Sends<Ask>,
    /// What a body's or a comment's image at an address is drawn from. The text view has no
    /// network of its own, so tern reads web images for it.
    image: fn(&str) -> ImageSource,
    of_server: OfServer,
    fake: bool,
}

impl Content {
    pub fn new(asks: Sends<Ask>, image: fn(&str) -> ImageSource) -> Self {
        let mut content = Self {
            asks,
            image,
            of_server: OfServer::default(),
            fake: false,
        };
        #[cfg(debug_assertions)]
        if std::env::var_os("TERN_FAKE_LISTINGS").is_some() {
            content.show_fake();
        }
        content
    }

    /// Shows made-up pull requests, issues and threads in place of the server's, as the
    /// example does. A debug build also does with `TERN_FAKE_LISTINGS` set.
    #[cfg(debug_assertions)]
    pub fn show_fake(&mut self) {
        self.fake = true;
        self.of_server.threads = tern_listings::testing::threads();
    }

    /// Draws nothing again: the app says this as it draws the page.
    pub fn show_server(&mut self, server: OfServer) {
        let made_up = self
            .fake
            .then(|| std::mem::take(&mut self.of_server.threads));
        self.of_server = server;
        if let Some(threads) = made_up {
            self.of_server.threads = threads;
        }
    }

    /// Whether what it shows is made up.
    pub(crate) fn fake(&self) -> bool {
        self.fake
    }

    pub(crate) fn backend(&self) -> Option<&Backend> {
        self.of_server.backend.as_ref()
    }

    pub(crate) fn projects(&self) -> &[ListProject] {
        &self.of_server.projects
    }

    pub(crate) fn threads(&self) -> &[ThreadShell] {
        &self.of_server.threads
    }

    pub(crate) fn steps(&self) -> &HashSet<ThreadId> {
        &self.of_server.steps
    }

    pub(crate) fn image(&self) -> fn(&str) -> ImageSource {
        self.image
    }

    pub(crate) fn asks(&self) -> &Sends<Ask> {
        &self.asks
    }
}

/// Opens the link that was clicked, or its menu where that was with the right button. Shift
/// opens it the other way from the user's choice.
pub(crate) fn click_link(asks: &Sends<Ask>, href: &str, event: &ClickEvent, cx: &mut App) {
    let click = match event {
        ClickEvent::Mouse(click) if click.up.button == MouseButton::Right => {
            LinkClick::Menu(click.up.position)
        }
        _ => LinkClick::Open {
            other_way: event.modifiers().shift,
        },
    };
    asks.send(Ask::OpenLink(href.to_owned(), click), cx);
}

/// Asks the window for this.
pub(crate) fn ask(content: &Entity<Content>, ask: Ask, cx: &mut App) {
    let asks = content.read(cx).asks().clone();
    asks.send(ask, cx);
}
