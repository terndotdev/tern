//! What the pages read from the app and ask of it: the active server, the
//! projects and threads, and leaving a page for a thread. The app puts its
//! functions in [`Host`].

use std::collections::HashSet;

use gpui_kit::{App, ClickEvent, Global, ImageSource, MouseButton, Pixels, Point, Window};
use tern_backend::Backend;
use tern_protocol::ids::{ProjectId, ThreadId};
use tern_protocol::shell::ThreadShell;

/// A project a page can narrow its list to.
#[derive(Debug, Clone, PartialEq)]
pub struct ListProject {
    pub id: ProjectId,
    pub title: String,
}

/// How a link was clicked.
#[derive(Clone, Copy)]
pub enum LinkClick {
    Open { other_way: bool },
    Menu(Point<Pixels>),
}

/// How the pages reach the active server and the threads.
#[derive(Clone, Copy)]
pub struct Host {
    /// The active server's backend while connected.
    pub backend: fn(&App) -> Option<Backend>,
    /// The active server's projects, in the sidebar's order.
    pub projects: fn(&App) -> Vec<ListProject>,
    /// The active server's threads, which the detail panels link.
    pub threads: fn(&App) -> Vec<ThreadShell>,
    /// Which of `threads` say how the agents of workflow runs that go on
    /// stand. They are on no thread list, and mark the rows all the same.
    pub step_threads: fn(&App) -> HashSet<ThreadId>,
    /// Leaves the page for a thread.
    pub open_thread: fn(ThreadId, &mut Window, &mut App),
    /// Leaves the page for a new thread in a project, its composer holding
    /// `prompt`.
    pub start_thread: fn(ProjectId, String, &mut Window, &mut App),
    /// Leaves the page for the threads.
    pub back: fn(&mut Window, &mut App),
    /// Opens a link or shows its menu.
    pub open_link: fn(&str, LinkClick, &mut Window, &mut App),
    /// What a body's or a comment's image at an address is drawn from. The
    /// text view has no network of its own, so tern reads web images for it.
    pub image: fn(&str) -> ImageSource,
    /// Shows made-up pull requests, issues and threads in place of the
    /// server's, as the example does. A debug build also does with
    /// `TERN_FAKE_LISTINGS` set.
    pub fake: bool,
}

impl Global for Host {}

pub(crate) fn host(cx: &App) -> Option<Host> {
    cx.try_global::<Host>().copied()
}

pub(crate) fn backend(cx: &App) -> Option<Backend> {
    (host(cx)?.backend)(cx)
}

pub(crate) fn projects(cx: &App) -> Vec<ListProject> {
    host(cx).map_or_else(Vec::new, |host| (host.projects)(cx))
}

pub(crate) fn threads(cx: &App) -> Vec<ThreadShell> {
    #[cfg(debug_assertions)]
    if fake(cx) {
        return tern_listings::testing::threads();
    }
    host(cx).map_or_else(Vec::new, |host| (host.threads)(cx))
}

pub(crate) fn step_threads(cx: &App) -> HashSet<ThreadId> {
    host(cx).map_or_else(HashSet::new, |host| (host.step_threads)(cx))
}

pub(crate) fn open_thread(thread: ThreadId, window: &mut Window, cx: &mut App) {
    if let Some(host) = host(cx) {
        (host.open_thread)(thread, window, cx);
    }
}

pub(crate) fn start_thread(project: ProjectId, prompt: String, window: &mut Window, cx: &mut App) {
    if let Some(host) = host(cx) {
        (host.start_thread)(project, prompt, window, cx);
    }
}

pub(crate) fn back(window: &mut Window, cx: &mut App) {
    if let Some(host) = host(cx) {
        (host.back)(window, cx);
    }
}

pub(crate) fn click_link(href: &str, event: &ClickEvent, window: &mut Window, cx: &mut App) {
    let click = match event {
        ClickEvent::Mouse(click) if click.up.button == MouseButton::Right => {
            LinkClick::Menu(click.up.position)
        }
        _ => LinkClick::Open {
            other_way: event.modifiers().shift,
        },
    };
    open_link(href, click, window, cx);
}

pub(crate) fn open_link(href: &str, click: LinkClick, window: &mut Window, cx: &mut App) {
    match host(cx) {
        Some(host) => (host.open_link)(href, click, window, cx),
        None => open_link_in_system(href, click, window, cx),
    }
}

/// The standalone pages use the system for link clicks.
pub fn open_link_in_system(href: &str, click: LinkClick, _: &mut Window, cx: &mut App) {
    if matches!(click, LinkClick::Open { .. }) {
        cx.open_url(href);
    }
}

/// Whether a debug build shows made-up pull requests, issues and threads in
/// place of the server's.
pub(crate) fn fake(cx: &App) -> bool {
    cfg!(debug_assertions)
        && (host(cx).is_some_and(|host| host.fake)
            || std::env::var_os("TERN_FAKE_LISTINGS").is_some())
}
