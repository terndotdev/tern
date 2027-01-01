//! The sidebar: the search with the buttons that add a project and a thread,
//! and the list under it, the threads as cards under their servers, project
//! groups and shelves, or what the app lists in their place.
//!
//! The list draws only the rows on screen. `tern_sidebar::rows` works them
//! out, and a change splices in only the rows that differ, so the rows around
//! keep their place. The app gives what a row shows as it is drawn ([`Reads`]), and hears
//! what the user [asks](Ask) for there.

mod reorder;

use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::InputState;
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_protocol::ids::{ProjectId, ThreadId};
use tern_sidebar::badge::Badge;
use tern_sidebar::menus::ProjectMenu;
use tern_sidebar::rows::{self, List, Row};
use tern_sidebar::shown::ShownThread;
use tern_sidebar::{Group, Heading, Shelf};
use tern_ui::Sends;
use tern_ui::hover_card::{OnRest, hover_card_on};
use tern_ui::look;

use crate::card::{self, Card, GROUP_GAP, ROW_INSET, card_height, heading_row};
use crate::menus;
use crate::text::t;

/// The rows the list shows and how far it is scrolled. `S` names a server.
pub struct SidebarList<S> {
    state: ListState,
    rows: Vec<Row<S>>,
    /// What they are of.
    list: List<S>,
}

impl<S> Default for SidebarList<S> {
    fn default() -> Self {
        Self {
            state: ListState::new(0, ListAlignment::Top, px(200.)),
            rows: Vec::new(),
            list: List::default(),
        }
    }
}

impl<S: Clone + PartialEq> SidebarList<S> {
    /// Whether the list has a card of `thread`, one of the active server's.
    pub fn lists(&self, thread: &ThreadId) -> bool {
        let active = self.list.active.as_ref();
        active.is_some_and(|active| rows::lists(&self.rows, active, thread))
    }

    pub fn row(&self, at: usize) -> Option<&Row<S>> {
        self.rows.get(at)
    }

    /// The server on screen, which found those at the end of the list.
    pub fn active(&self) -> Option<&S> {
        self.list.active.as_ref()
    }

    /// Shows the rows of `list`, splicing in only those that differ.
    pub fn show(&mut self, list: List<S>) {
        if list == self.list {
            return;
        }
        let rows = list.rows();
        if let Some(change) = rows::change(&self.rows, &rows) {
            // The list keeps the row at its top in view, so rows put in
            // above it would scroll the list down. A list at its top stays
            // there instead, as does one that was empty.
            let top = ListOffset {
                item_ix: 0,
                offset_in_item: px(0.),
            };
            let at_top = self.rows.is_empty() || self.state.logical_scroll_top() == top;
            self.state.splice(change.old, change.new);
            if at_top {
                self.state.scroll_to(top);
            }
        }
        self.rows = rows;
        self.list = list;
    }
}

/// A server, whose address tells the ids of its rows from those of others.
#[derive(Debug, Clone)]
pub struct At<S> {
    pub server: S,
    pub origin: SharedString,
}

/// What a row of the list shows.
pub enum ShownRow<S> {
    /// A server's name over its threads, with the color of how its connection is.
    Server {
        at: At<S>,
        name: SharedString,
        color: Hsla,
    },
    /// How a server's connection is, in words, where that may be why threads are missing.
    Note(SharedString),
    /// What is over the threads that were found by their messages.
    FoundHeading,
    Shelf {
        at: At<S>,
        heading: Heading,
    },
    Group {
        at: At<S>,
        group: Group,
        /// Whether it is that of the No project.
        no_project: bool,
        /// Whether it has the menu of its project, as on the server on screen.
        has_menu: bool,
    },
    Thread(Box<ThreadRow<S>>),
    /// A thread that has gone since the list was worked out, whose card had this many lines.
    Gone {
        lines: usize,
    },
}

/// A thread's card and where it is.
pub struct ThreadRow<S> {
    pub at: At<S>,
    pub thread: ThreadId,
    pub shown: ShownThread,
    /// The mark of the agent that runs it.
    pub agent: AnyElement,
    /// Whether the user has not seen yet what it notified of.
    pub unseen: bool,
    /// How many lines the card has, which sets its height.
    pub lines: usize,
    /// Whether the card sits in a project group, under the group's name.
    pub grouped: bool,
    /// Whether the card is on the working shelf.
    pub working: bool,
    /// Whether its server is on screen. The cards of others only open.
    pub on_screen: bool,
}

/// Gives what the list shows, as it draws or opens it.
pub struct Reads<S> {
    /// What the row at this place shows, if there is one.
    pub row: ReadsRow<S>,
    pub hover_card: ReadsOf<S, ThreadId, AnyElement>,
    /// What the menu of a thread is about.
    pub thread_menu: ReadsOf<S, ThreadId, menus::OfThread<S>>,
    /// What the menu of a project is about.
    pub project_menu: ReadsOf<S, ProjectId, ProjectMenu<S>>,
}

pub type ReadsRow<S> = Rc<dyn Fn(usize, &mut App) -> Option<ShownRow<S>>>;
/// Gives something of the `Id` of a server, unless that has gone.
pub type ReadsOf<S, Id, T> = Rc<dyn Fn(&S, &Id, &App) -> Option<T>>;

/// What the user asks for in the list, and above it.
#[derive(Debug, Clone)]
pub enum Ask<S> {
    AddProject,
    /// For a new thread in the project on screen.
    NewThread,
    NewThreadIn {
        server: S,
        project: ProjectId,
    },
    /// To open this shelf, or fold it.
    ToggleShelf(Shelf),
    /// To fold the group with this key, or open it.
    ToggleGroup(String),
    /// To work on this server.
    OpenServer(S),
    /// To forget the server, which goes by this name, once they are sure.
    RemoveServer {
        server: S,
        name: SharedString,
    },
    /// To open the thread, or to pick it with others, as the keys say that were held.
    Open {
        server: S,
        thread: ThreadId,
        modifiers: Modifiers,
    },
    /// Nothing yet, but the pointer rests on the thread.
    Rest(ThreadId),
    /// To have `thread` before `beside` in their group, or after it.
    Reorder {
        server: S,
        group: String,
        thread: ThreadId,
        beside: ThreadId,
        after: bool,
    },
    OfMenu(menus::Ask<S>),
}

/// What the sidebar shows around its list.
pub struct Frame {
    pub width: Pixels,
    pub focus: FocusHandle,
    pub key_context: &'static str,
    /// What is listed in place of the search and the threads, such as the
    /// workflows.
    pub instead: Option<AnyElement>,
    /// What shows between the list and the footer.
    pub banner: Option<AnyElement>,
    pub footer: AnyElement,
}

/// The search and the threads it finds.
pub struct Threads<'a, S> {
    pub list: &'a SidebarList<S>,
    pub search: &'a Entity<InputState>,
    /// Whether there is a server to add projects and threads to.
    pub connected: bool,
    /// Whether nothing in the sidebar works but the way to the settings, as
    /// while the window is held to its start screen.
    pub locked: bool,
    pub reads: Reads<S>,
    pub asks: Sends<Ask<S>>,
}

/// The sidebar, with the rows its list has now or what takes their place.
pub fn sidebar<S: Clone + PartialEq + 'static>(
    threads: Threads<'_, S>,
    frame: Frame,
    cx: &App,
) -> Div {
    let body = match frame.instead {
        Some(instead) => instead,
        None => self::threads(threads, cx).into_any_element(),
    };
    let theme = cx.theme();
    v_flex()
        .key_context(frame.key_context)
        .track_focus(&frame.focus)
        .w(frame.width)
        .flex_none()
        .h_full()
        .bg(theme.sidebar)
        .text_color(theme.sidebar_foreground)
        .border_r_1()
        .border_color(theme.sidebar_border)
        .child(div().flex_1().min_h_0().w_full().child(body))
        .children(frame.banner)
        .child(frame.footer)
}

/// `part` while the sidebar is locked: dimmed as what is disabled is
/// (`docs/ui.md`, "States"), and under a layer that takes every press, scroll
/// and hover meant for what is in it. The keyboard goes past the layer, so a
/// button or field in it is disabled too.
fn turned_off(part: Div) -> Div {
    part.relative()
        .opacity(0.5)
        .child(div().absolute().inset_0().occlude())
}

/// Asks for `ask` on a click.
fn asking<S: Clone + 'static>(
    asks: &Sends<Ask<S>>,
    ask: Ask<S>,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    let asks = asks.clone();
    move |_, _, cx| asks.send(ask.clone(), cx)
}

/// The search and the threads it finds.
fn threads<S: Clone + PartialEq + 'static>(threads: Threads<'_, S>, cx: &App) -> Div {
    let Threads {
        list: shown,
        search,
        connected,
        locked,
        reads,
        asks,
    } = threads;
    let t = t(cx);
    let theme = cx.theme();
    let query = search.read(cx).value();
    let none_match = rows::none_match(&shown.rows, &query);
    let button = |id: &'static str, icon: &'static str, tooltip: &'static str, ask| {
        Button::new(id)
            .ghost()
            .small()
            .size(px(28.))
            .icon(Icon::empty().path(icon))
            .tooltip(tooltip)
            .disabled(!connected || locked)
            .on_click(asking(&asks, ask))
    };
    let header = v_flex()
        .w_full()
        .gap_2()
        .px_2()
        .pt_2()
        .pb_1()
        .child(
            h_flex()
                .gap_1()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(look::search_input(search, cx).disabled(locked)),
                )
                .child(button(
                    "sidebar-add-project",
                    "icons/folder-plus.svg",
                    t.add_project,
                    Ask::AddProject,
                ))
                .child(button(
                    "sidebar-new-thread",
                    "icons/square-pen.svg",
                    t.new_thread,
                    Ask::NewThread,
                )),
        )
        .when(none_match, |this| {
            this.child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(t.no_thread_matches),
            )
        });
    let rows = Rows {
        reads,
        asks,
        locked,
        searching: !query.trim().is_empty(),
    };
    let list = list(shown.state.clone(), move |at, _, cx| {
        draw_row(&rows, at, cx)
    })
    .size_full();
    v_flex().size_full().child(header).child(
        div()
            .flex_1()
            .min_h_0()
            .px_2()
            .child(list)
            .when(locked, turned_off),
    )
}

/// Draws the rows.
struct Rows<S> {
    reads: Reads<S>,
    asks: Sends<Ask<S>>,
    locked: bool,
    searching: bool,
}

fn draw_row<S: Clone + PartialEq + 'static>(rows: &Rows<S>, at: usize, cx: &mut App) -> AnyElement {
    let Some(row) = (rows.reads.row)(at, cx) else {
        return div().into_any_element();
    };
    match row {
        ShownRow::Server { at, name, color } => server_row(rows, at, name, color, cx),
        ShownRow::Note(says) => div()
            .w_full()
            .h(px(22.))
            .px_2()
            .text_xs()
            .text_color(cx.theme().muted_foreground)
            .truncate()
            .child(says)
            .into_any_element(),
        ShownRow::FoundHeading => {
            heading_row("heading-found".into(), t(cx).in_messages.into(), None, cx)
                .into_any_element()
        }
        ShownRow::Shelf { at, heading } => shelf_row(rows, &at, heading, cx),
        ShownRow::Group {
            at,
            group,
            no_project,
            has_menu,
        } => group_row(rows, &at, group, no_project, has_menu, cx),
        ShownRow::Thread(row) => thread_row(rows, *row, cx),
        ShownRow::Gone { lines } => div().h(card_height(lines)).into_any_element(),
    }
}

/// Header actions handle their own clicks without activating the row around them.
fn header_actions() -> Stateful<Div> {
    h_flex()
        .id("header-actions")
        .flex_none()
        .on_click(|_, _, cx| cx.stop_propagation())
}

/// A server's name over its threads, with how its connection is.
fn server_row<S: Clone + PartialEq + 'static>(
    rows: &Rows<S>,
    at: At<S>,
    name: SharedString,
    color: Hsla,
    cx: &App,
) -> AnyElement {
    let At { server, origin } = at;
    let open = Ask::OpenServer(server.clone());
    let remove = Ask::RemoveServer {
        server,
        name: name.clone(),
    };
    let asks = rows.asks.clone();
    h_flex()
        .id(SharedString::from(format!("server-{origin}")))
        .w_full()
        .h(px(28.))
        .px_2()
        .gap_2()
        .text_xs()
        .font_medium()
        .text_color(cx.theme().sidebar_foreground.opacity(0.7))
        .child(div().flex_none().size_2().rounded_full().bg(color))
        .child(div().flex_1().min_w_0().truncate().child(name))
        .child(
            header_actions().child(
                Button::new(SharedString::from(format!("server-menu-{origin}")))
                    .ghost()
                    .xsmall()
                    .disabled(rows.locked)
                    .icon(IconName::Ellipsis)
                    .dropdown_menu(move |menu, _, cx| {
                        menu.item(
                            PopupMenuItem::new(t(cx).remove_server)
                                .on_click(asking(&asks, remove.clone())),
                        )
                    }),
            ),
        )
        .on_click(asking(&rows.asks, open))
        .into_any_element()
}

/// The header over a shelf, which opens or folds it.
fn shelf_row<S: Clone + PartialEq + 'static>(
    rows: &Rows<S>,
    at: &At<S>,
    heading: Heading,
    cx: &App,
) -> AnyElement {
    let t = t(cx);
    // How many a shelf has, whether it is open, and which it is.
    let (label, shelf) = match heading {
        Heading::Pinned => (t.pinned, None),
        Heading::Snoozed { count, open } => (t.snoozed, Some((count, open, Shelf::Snoozed))),
        Heading::Settled { count, open } => (t.settled, Some((count, open, Shelf::Settled))),
    };
    let id = SharedString::from(format!("heading-{}-{label}", at.origin));
    let row = heading_row(id, label.into(), shelf.map(|(count, _, _)| count), cx);
    // While searching, matches always show, so there is nothing to fold.
    match shelf.filter(|_| !rows.searching) {
        Some((_, open, shelf)) => row
            .child(chevron(open).text_color(cx.theme().muted_foreground))
            .cursor_pointer()
            .on_click(asking(&rows.asks, Ask::ToggleShelf(shelf)))
            .into_any_element(),
        None => row.into_any_element(),
    }
}

/// The mark of a header that folds what is under it.
fn chevron(open: bool) -> Icon {
    Icon::new(if open {
        IconName::ChevronDown
    } else {
        IconName::ChevronRight
    })
    .size_3()
}

/// A project group's header: its badge, name and thread count, folding
/// its threads on a click, with the project's menu.
fn group_row<S: Clone + PartialEq + 'static>(
    rows: &Rows<S>,
    at: &At<S>,
    group: Group,
    no_project: bool,
    has_menu: bool,
    cx: &App,
) -> AnyElement {
    let Group {
        key,
        project,
        title,
        count,
        collapsed,
    } = group;
    let theme = cx.theme();
    let badge = if no_project {
        Badge::NoProject
    } else {
        Badge::Project(&title)
    };
    let menu = has_menu.then(|| {
        let (read, server) = (rows.reads.project_menu.clone(), at.server.clone());
        let project = project.clone();
        let read = Rc::new(move |cx: &App| read(&server, &project, cx));
        menus::of_project(read, rows.asks.with(Ask::OfMenu))
    });
    let id = |part: &str| SharedString::from(format!("{part}-{}-{key}", at.origin));
    let hover = id("group");
    let new_thread = Ask::NewThreadIn {
        server: at.server.clone(),
        project,
    };
    let header = h_flex()
        .id(id("group-header"))
        .group(hover.clone())
        .w_full()
        // Upstream's folder header (`SidebarProjectFolderHeader`): 32px,
        // 10px in, the 16px icon and the name 10px apart, so the name
        // starts 36px in, where the rows under it start too.
        .h_8()
        .mt_1()
        .px(px(ROW_INSET))
        .gap(px(GROUP_GAP))
        .rounded(px(look::RADIUS_MD))
        .cursor_pointer()
        .text_sm()
        .hover(|this| this.bg(theme.sidebar_accent.opacity(0.5)))
        .child(card::project_badge(badge, cx))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .font_medium()
                .text_color(theme.sidebar_foreground.opacity(0.9))
                .child(title.clone()),
        )
        .child(
            header_actions()
                .invisible()
                .group_hover(hover, |this| this.visible())
                .when_some(menu.clone(), |this, menu| {
                    this.child(
                        Button::new(id("project-menu"))
                            .ghost()
                            .xsmall()
                            .disabled(rows.locked)
                            .icon(IconName::Ellipsis)
                            .dropdown_menu(move |popup, window, cx| menu(popup, window, cx)),
                    )
                })
                .child(
                    Button::new(id("new-thread"))
                        .ghost()
                        .xsmall()
                        .disabled(rows.locked)
                        .icon(IconName::Plus)
                        .tooltip(t(cx).new_thread)
                        .on_click(asking(&rows.asks, new_thread)),
                ),
        )
        .child(
            div()
                .flex_none()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(count.to_string()),
        )
        .child(chevron(!collapsed).text_color(theme.muted_foreground))
        .on_click(asking(&rows.asks, Ask::ToggleGroup(key.clone())));
    match menu {
        Some(menu) => header
            .context_menu(move |popup, window, cx| menu(popup, window, cx))
            .into_any_element(),
        None => header.into_any_element(),
    }
}

/// A thread's card: the lines its row layout gives, as a shelf card when
/// it is on the working shelf, with its hover card.
fn thread_row<S: Clone + PartialEq + 'static>(
    rows: &Rows<S>,
    row: ThreadRow<S>,
    cx: &App,
) -> AnyElement {
    let ThreadRow {
        at: At { server, origin },
        thread,
        shown,
        agent,
        unseen,
        lines,
        grouped,
        working,
        on_screen,
    } = row;
    let id = SharedString::from(format!("card-{origin}-{thread}"));
    let card = card::card(
        Card {
            id: id.clone(),
            shown: &shown,
            agent,
            grouped,
            working,
            lines,
            unseen,
        },
        cx,
    );
    // The pointer resting on a row reads the branch of the folder it
    // works in, which its card compares with its own.
    let on_rest: Option<OnRest> = on_screen.then(|| {
        let (asks, rest) = (rows.asks.clone(), Ask::Rest(thread.clone()));
        Rc::new(move |_: &mut Window, cx: &mut App| asks.send(rest.clone(), cx)) as OnRest
    });
    let hover_card = |cx: &App| (rows.reads.hover_card)(&server, &thread, cx);
    let card = hover_card_on(card, id, on_rest, hover_card, cx)
        .debug_selector(|| format!("sidebar-thread-{thread}"));
    // A search shows just a subset of the group, and shelves have their
    // own ordering. Only a complete project group can be rearranged.
    let card = match &shown.group {
        Some(group) if grouped && !rows.searching => {
            let title = shown.title.clone().into();
            reorder::draggable(card, &server, group, &thread, title, &rows.asks)
        }
        Some(_) | None => card,
    };
    let card = card.on_click({
        let (asks, server, thread) = (rows.asks.clone(), server.clone(), thread.clone());
        move |event, _, cx| {
            let ask = Ask::Open {
                server: server.clone(),
                thread: thread.clone(),
                modifiers: event.modifiers(),
            };
            asks.send(ask, cx);
        }
    });
    if !on_screen {
        return card.into_any_element();
    }
    let read = rows.reads.thread_menu.clone();
    let read = Rc::new(move |cx: &App| read(&server, &thread, cx));
    let menu = menus::of_thread(read, rows.asks.with(Ask::OfMenu));
    card.context_menu(move |popup, window, cx| menu(popup, window, cx))
        .into_any_element()
}

#[cfg(test)]
mod tests;
