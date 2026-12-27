//! The sidebar's footer: how the connection is, with the buttons that add
//! and remove a server, what the last action on threads can undo, the app's
//! news and errors, and a row of the app's pages, or the Back button while
//! one of them shows. An update to tern has a button at the row's end, with a
//! callout over it ([`callout`]). The app says what it shows in a [`Footer`]
//! and does what it asks through [`Host`].

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_sidebar::undo::Action;
use tern_ui::look;

use crate::list;
use crate::tabs::Live;
use crate::text::t;

mod callout;
#[cfg(test)]
mod tests;

/// What shows in place of the conversation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shown {
    Thread,
    Archive,
    PullRequests,
    Issues,
    Workflows,
    Settings,
}

/// A page the footer opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Settings,
    PullRequests,
    Issues,
    Usage,
    Workflows,
    Archive,
}

/// What the footer's bottom row holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BottomRow {
    /// The pages as icon buttons ([`pages`]).
    Icons,
    /// One wide Back button to the view the page replaced, as upstream's
    /// footer on a utility page (`SidebarUtilityMenu`).
    Back,
}

/// The bottom row for what shows: the Back button on the archive and the
/// Pull Requests, Issues and Workflows pages, the icons otherwise, and none
/// while Settings shows, which draws its own sidebar with its own way back.
fn bottom_row(shown: Shown) -> Option<BottomRow> {
    match shown {
        Shown::Thread => Some(BottomRow::Icons),
        Shown::Archive | Shown::PullRequests | Shown::Issues | Shown::Workflows => {
            Some(BottomRow::Back)
        }
        Shown::Settings => None,
    }
}

/// What the footer shows. `S` names a server.
pub struct Footer<S> {
    pub shown: Shown,
    /// Whether there is a server to read the pages from.
    pub connected: bool,
    /// Whether nothing works but the way to the settings, as while the window
    /// is held to its start screen. The notes can still be put away, and tern
    /// updated.
    pub locked: bool,
    /// How many workflow runs go on, on a server that runs workflows. It has
    /// their page among the others.
    pub workflows: Option<Live>,
    pub servers: Servers<S>,
    /// The last action on threads that can be undone, and how many it
    /// changed.
    pub undo: Option<(Action, usize)>,
    /// The shortcut that undoes it.
    pub undo_shortcut: Option<String>,
    pub notice: Option<AnyElement>,
    pub error: Option<String>,
    /// An update to tern, while there is one to get.
    pub update: Option<Update>,
}

/// An update to tern, as the row of the app's pages has it.
pub struct Update {
    /// The 32px button at the row's end.
    pub button: AnyElement,
    /// What the callout over the button says, until the person answers it.
    pub callout: Option<AnyElement>,
}

/// The servers, as the footer's first line has them.
pub struct Servers<S> {
    /// How the connection is, and its dot's color. `None` with more servers
    /// than one, since each server's row in the list says how it is.
    pub connection: Option<(SharedString, Option<Hsla>)>,
    /// Whether tern follows any server.
    pub any: bool,
    /// The server on screen and its name, which the button removes.
    pub active: Option<(S, SharedString)>,
}

/// The workspace, as the footer reaches it.
pub trait Host: list::Host {
    fn open_page(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>);
    /// Goes back from a page to the view it replaced, as Esc does.
    fn go_back(&mut self, window: &mut Window, cx: &mut Context<Self>);
    /// Opens the form that adds a server.
    fn add_server(&mut self, window: &mut Window, cx: &mut Context<Self>);
    /// Undoes the last action on threads.
    fn undo(&mut self, cx: &mut Context<Self>);
    fn dismiss_notice(&mut self, cx: &mut Context<Self>);
    fn dismiss_error(&mut self, cx: &mut Context<Self>);
}

/// The footer: news and errors, the servers, and a row of the app's pages,
/// or the Back button while one of them shows.
pub fn footer<H: Host>(footer: Footer<H::Server>, cx: &mut Context<H>) -> Div {
    let (row, callout) = match bottom_row(footer.shown) {
        Some(BottomRow::Back) => (back(cx), None),
        Some(BottomRow::Icons) => {
            let pages = pages(footer.workflows.is_some());
            let live = footer.workflows.unwrap_or_default();
            let connected = footer.connected && !footer.locked;
            let (button, callout) = match footer.update {
                Some(Update { button, callout }) => (Some(button), callout),
                None => (None, None),
            };
            (icons(pages, live, connected, button, cx), callout)
        }
        None => (div(), None),
    };
    // The callout stays off the news, which would be lost under it.
    let news = footer.undo.is_some() || footer.notice.is_some() || footer.error.is_some();
    let servers = div()
        .relative()
        .w_full()
        .child(servers_line(footer.servers, footer.locked, cx))
        .children(callout.map(|content| callout::over_the_button(content, !news, cx)));
    let t = t(cx);
    let theme = cx.theme();
    let dismiss = |id: &'static str| Button::new(id).ghost().xsmall().label(t.dismiss);
    // The notes start where the list's headings' words do (10px margin
    // and 8px padding), so they read as one column.
    let notes = v_flex()
        .w_full()
        .min_w_0()
        .gap_1()
        .pl(px(18.))
        .pr_2()
        .text_xs()
        .text_color(theme.muted_foreground)
        .child(servers)
        .when_some(footer.undo, |this, (action, count)| {
            this.child(
                h_flex()
                    .w_full()
                    .gap_1()
                    .justify_between()
                    .child(div().min_w_0().child((t.undo_notice)(action, count)))
                    .child(
                        Button::new("undo-thread-action")
                            .ghost()
                            .xsmall()
                            .label((t.undo_with_shortcut)(footer.undo_shortcut.as_deref()))
                            .disabled(footer.locked)
                            .on_click(cx.listener(|host, _, _, cx| host.undo(cx))),
                    ),
            )
        })
        .when_some(footer.notice, |this, notice| {
            this.child(notice).child(
                dismiss("dismiss-notice")
                    .on_click(cx.listener(|host, _, _, cx| host.dismiss_notice(cx))),
            )
        })
        .when_some(footer.error, |this, error| {
            this.child(div().text_color(theme.danger).child(error))
                .child(
                    dismiss("dismiss-error")
                        .on_click(cx.listener(|host, _, _, cx| host.dismiss_error(cx))),
                )
        });
    // A border of the footer's own is painted over what it holds, and so
    // over the callout, which reaches past it.
    let edge = div().w_full().h(px(1.)).bg(theme.sidebar_border);
    v_flex()
        .w_full()
        .flex_none()
        .gap_1()
        .pb_1()
        .child(edge)
        .child(notes)
        .child(row)
}

/// The connection, followed by a dot in its color, and the server buttons on
/// one line. With more servers, each server's row says how it is, so the
/// line keeps only the buttons.
fn servers_line<H: Host>(servers: Servers<H::Server>, locked: bool, cx: &mut Context<H>) -> Div {
    let t = t(cx);
    h_flex()
        .w_full()
        .min_h(px(24.))
        .gap_1p5()
        .when_some(servers.connection, |this, (status, color)| {
            this.child(div().min_w_0().truncate().child(status))
                .children(color.map(|color| div().flex_none().size_2().rounded_full().bg(color)))
        })
        .child(div().flex_1())
        .when(servers.any, |this| {
            this.child(
                look::icon_button("add-server", IconName::Plus, t.add_server)
                    .disabled(locked)
                    .on_click(cx.listener(|host, _, window, cx| host.add_server(window, cx))),
            )
            .children(servers.active.map(|(server, name)| {
                look::icon_button(
                    "remove-server",
                    Icon::empty().path("icons/server-off.svg"),
                    t.remove_server,
                )
                .disabled(locked)
                .on_click(cx.listener(move |host, _, window, cx| {
                    host.ask_remove_server(&server, name.clone(), window, cx)
                }))
            }))
        })
}

/// The pages with a button in the footer, from the left. Upstream has
/// Settings, then the workspace's pull requests and issues, then the archive.
/// Before the archive tern adds Usage and, right of it as the maintainer
/// asked, the workflows, while the server runs them. The thread's own pull
/// request opens from the menus, the palette and the tool panel.
fn pages(workflows: bool) -> impl Iterator<Item = Page> {
    [
        Page::Settings,
        Page::PullRequests,
        Page::Issues,
        Page::Usage,
        Page::Workflows,
        Page::Archive,
    ]
    .into_iter()
    .filter(move |page| workflows || *page != Page::Workflows)
}

fn icons<H: Host>(
    pages: impl Iterator<Item = Page>,
    live: Live,
    connected: bool,
    update: Option<AnyElement>,
    cx: &mut Context<H>,
) -> Div {
    let t = t(cx);
    let runs = match live.words(t) {
        Some(words) => format!("{}. {words}", t.workflows),
        None => t.workflows.to_owned(),
    };
    let svg = |path: &'static str| Icon::empty().path(path);
    let buttons = pages.map(|page| {
        let (id, icon, tooltip) = match page {
            Page::Settings => ("sidebar-settings", IconName::Settings.into(), t.settings),
            Page::PullRequests => (
                "sidebar-pull-requests",
                svg("icons/git-pull-request.svg"),
                t.pull_requests,
            ),
            Page::Issues => ("sidebar-issues", svg("icons/circle-dot.svg"), t.issues),
            Page::Usage => (
                "sidebar-usage",
                svg("icons/chart-no-axes-column.svg"),
                t.usage,
            ),
            Page::Workflows => ("sidebar-workflows", svg("icons/workflow.svg"), &*runs),
            Page::Archive => (
                "sidebar-archive",
                IconName::Inbox.into(),
                t.archived_threads,
            ),
        };
        let button = look::icon_button(id, icon, tooltip.to_owned())
            // Only the settings open without a server.
            .disabled(!connected && page != Page::Settings)
            .on_click(cx.listener(move |host, _, window, cx| host.open_page(page, window, cx)));
        let mark = (page == Page::Workflows).then(|| live.color(cx)).flatten();
        (button, mark)
    });
    let buttons: Vec<_> = buttons.collect();
    icon_row(buttons, update)
}

/// The pages' `buttons`, 32px and 4px apart from the left, whatever else
/// shows and however wide the sidebar is, each with a dot in its corner if it
/// has a color for one. `tern_sidebar::width::MIN` has room for them and an
/// update's button.
fn icon_row(
    buttons: impl IntoIterator<Item = (Button, Option<Hsla>)>,
    update: Option<AnyElement>,
) -> Div {
    let buttons = buttons.into_iter().map(|(button, mark)| {
        let dot = mark.map(|color| {
            div()
                .debug_selector(|| "sidebar-page-mark".into())
                .absolute()
                .top(px(5.))
                .right(px(5.))
                .size_1p5()
                .rounded_full()
                .bg(color)
        });
        div()
            .flex_none()
            .relative()
            .child(button.size(px(32.)))
            .children(dot)
    });
    h_flex()
        .px_2()
        .gap_1()
        .children(buttons)
        // Upstream's update pill, at the row's end once there is a
        // release to get. It is 32px and the server buttons above are
        // 24px, so it reaches 4px into the padding to line its icon up
        // with theirs.
        .children(update.map(|button| div().ml_auto().mr(px(-4.)).child(button)))
}

/// Upstream's Back button on a utility page (`SidebarMenuButton`): the row's
/// full width, 32px high, an arrow and the word in medium muted text, filled
/// only under the pointer. Going back needs no server, so it stays enabled
/// while the server is away.
fn back<H: Host>(cx: &mut Context<H>) -> Div {
    let theme = cx.theme();
    let (muted, foreground) = (theme.muted_foreground, theme.sidebar_foreground);
    div().px_2().child(
        h_flex()
            .id("sidebar-back")
            .w_full()
            .h(px(32.))
            .px_2()
            .gap_2()
            .rounded(theme.radius)
            .text_sm()
            .font_medium()
            .text_color(muted.opacity(0.8))
            .cursor_pointer()
            .hover(|this| this.bg(look::hover_fill(cx)).text_color(foreground))
            .on_click(cx.listener(|host, _, window, cx| host.go_back(window, cx)))
            .child(Icon::new(IconName::ArrowLeft).size_4())
            .child(div().min_w_0().truncate().child(t(cx).back)),
    )
}
