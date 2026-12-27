//! The sidebar: the search with the buttons that add a project and a thread,
//! and the list under it, the threads as cards under their servers, project
//! groups and shelves. On a server that runs workflows there are tabs over
//! both, and one has the runs in their place.
//!
//! The list draws only the rows on screen. `tern_sidebar::rows` works them
//! out, and a change splices in only the rows that differ, so the rows around
//! keep their place. The workspace says what a row needs and does what its
//! clicks ask, through [`Host`], and what its menus ask through
//! [`menus::Host`].

mod reorder;

use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::InputState;
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_core::Shell;
use tern_core::shell::Shelves;
use tern_protocol::ids::{ProjectId, ThreadId};
use tern_protocol::shell::{ProjectShell, ThreadShell};
use tern_sidebar::hover_card::Checkout;
use tern_sidebar::rows::{self, Key, Row};
use tern_sidebar::{Entry, Group, Heading};
use tern_ui::hover_card::{OnRest, hover_card_on};
use tern_ui::look;

use crate::card::{self, Badge, Card, GROUP_GAP, ROW_INSET, card_height, heading_row};
use crate::hover_card::{AgentModel, ThreadHover, branch_label, thread_hover_card};
use crate::menus;
use crate::tabs::{self, Live, Tab};
use crate::text::t;

/// The rows the list shows and how far it is scrolled. `S` names a server.
pub struct SidebarList<S> {
    state: ListState,
    rows: Rc<Vec<Row<S>>>,
    key: Option<Key<S>>,
}

impl<S> Default for SidebarList<S> {
    fn default() -> Self {
        Self {
            state: ListState::new(0, ListAlignment::Top, px(200.)),
            rows: Rc::default(),
            key: None,
        }
    }
}

impl<S: PartialEq> SidebarList<S> {
    /// Whether the rows are those of `key`, so there is nothing to show anew.
    pub fn is_of(&self, key: &Key<S>) -> bool {
        self.key.as_ref() == Some(key)
    }

    /// Whether the list has a card of `thread`, one of the active server's.
    pub fn lists(&self, thread: &ThreadId) -> bool {
        let active = self.key.as_ref().and_then(|key| key.active.as_ref());
        active.is_some_and(|active| rows::lists(&self.rows, active, thread))
    }

    /// Shows `rows`, worked out from `key`, splicing in only those that
    /// differ.
    pub fn show(&mut self, key: Key<S>, rows: Vec<Row<S>>) {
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
        self.rows = Rc::new(rows);
        self.key = Some(key);
    }
}

/// What a thread's hover card says of its agent and its server.
#[derive(Default)]
pub struct HoverFacts {
    /// The agent and model details, when the server lists the agent.
    pub agent: Option<AgentModel>,
    /// The agents that ran it before, by name.
    pub handed_off_from: Vec<String>,
    /// How many of its terminals run a process.
    pub terminals: usize,
}

/// The workspace the sidebar lists the threads of.
pub trait Host: menus::Host {
    /// The server's address, which tells its rows' ids from other servers'.
    fn origin(server: &Self::Server) -> &str;

    /// Whether nothing in the sidebar works but the way to the settings, as
    /// while the window is held to its start screen.
    fn is_locked(&self) -> bool;

    fn sidebar_list(&self) -> &SidebarList<Self::Server>;
    fn search_input(&self) -> &Entity<InputState>;
    /// The shelves the user opened.
    fn open_shelves(&mut self) -> &mut Shelves;

    /// The server's projects and threads, while it is followed.
    fn shell_of(&self, server: &Self::Server) -> Option<&Shell>;
    /// Whether the server is the one on screen.
    fn is_active(&self, server: &Self::Server) -> bool;
    fn name_of(&self, server: &Self::Server) -> Option<String>;
    /// Whether a project of the server is its No project
    /// (`tern_sidebar::no_project`).
    fn is_no_project(&self, server: &Self::Server, project: &ProjectShell) -> bool;
    /// How the server's connection is, in words.
    fn status_of(&self, server: &Self::Server, cx: &App) -> Option<SharedString>;
    /// The color of the dot beside the server's name.
    fn status_color_of(&self, server: &Self::Server, cx: &App) -> Option<Hsla>;

    /// An unseen desktop notification, including on an inactive server.
    fn has_alert(&self, server: &Self::Server, thread: &ThreadId, cx: &App) -> bool;

    /// Whether a thread of the active server is on screen, or picked while
    /// several are.
    fn is_selected(&self, thread: &ThreadId) -> bool;
    /// What a thread of the active server costs the machine, while that is a
    /// lot.
    fn pressure_of(&self, thread: &ThreadId) -> Option<SharedString>;
    /// What the server last read in the thread's working folder.
    fn checkout_of(&self, server: &Self::Server, thread: &ThreadShell) -> Checkout<'_>;
    /// The mark of the agent that runs the thread.
    fn agent_mark(&self, server: &Self::Server, thread: &ThreadShell, cx: &App) -> AnyElement;
    fn hover_facts(&self, server: &Self::Server, thread: &ThreadShell, cx: &App) -> HoverFacts;

    fn add_project(&mut self, window: &mut Window, cx: &mut Context<Self>);
    /// Opens a new thread in the project on screen.
    fn add_thread(&mut self, cx: &mut Context<Self>);
    /// Opens a new thread in a project of any server.
    fn add_thread_in(&mut self, server: &Self::Server, project: &ProjectId, cx: &mut Context<Self>);
    /// Makes the server the active one.
    fn open_server(&mut self, server: &Self::Server, cx: &mut Context<Self>);
    /// Asks before the server is forgotten.
    fn ask_remove_server(
        &mut self,
        server: &Self::Server,
        name: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    );
    /// Opens a thread of a server that is not the active one.
    fn open_thread_on(&mut self, server: &Self::Server, thread: &ThreadId, cx: &mut Context<Self>);
    /// Opens a thread of the active server, or picks it with others.
    fn press_thread(
        &mut self,
        thread: &ThreadId,
        modifiers: Modifiers,
        window: &mut Window,
        cx: &mut Context<Self>,
    );
    /// The pointer came to rest on a thread of the active server.
    fn rest_on_thread(&mut self, thread: &ThreadId, cx: &mut Context<Self>);
    /// Folds the project group with this key, or opens it.
    fn toggle_group(key: &str, cx: &mut App);
    /// Lists what a tab stands for.
    fn show_tab(&mut self, tab: Tab, window: &mut Window, cx: &mut Context<Self>);
}

/// The workflows, on a server that runs them.
pub struct Workflows {
    pub live: Live,
    /// The runs, in place of the threads while their tab is on.
    pub runs: Option<AnyElement>,
}

/// What the sidebar shows around its list.
pub struct Frame {
    pub width: Pixels,
    pub focus: FocusHandle,
    pub key_context: &'static str,
    /// Whether there is a server to add projects and threads to.
    pub connected: bool,
    /// What the tabs over the list need. There are none without it.
    pub workflows: Option<Workflows>,
    /// What shows between the list and the footer.
    pub banner: Option<AnyElement>,
    pub footer: AnyElement,
}

/// The sidebar, with the rows its list has now or the runs that take their
/// place.
pub fn sidebar<H: Host>(host: &H, frame: Frame, cx: &mut Context<H>) -> Div {
    let locked = host.is_locked();
    let (tabs, runs) = match frame.workflows {
        Some(Workflows { live, runs }) => {
            let tab = match runs.is_some() {
                true => Tab::Workflows,
                false => Tab::Threads,
            };
            let host = cx.weak_entity();
            let show = move |tab, window: &mut Window, cx: &mut App| {
                // A press comes from the sidebar the host draws.
                let _ = host.update(cx, |host, cx| host.show_tab(tab, window, cx));
            };
            (Some(tabs::tabs(tab, live, locked, show, cx)), runs)
        }
        None => (None, None),
    };
    let body = match runs {
        Some(runs) => runs,
        None => threads(host, frame.connected, cx).into_any_element(),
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
        .children(tabs.map(|tabs| {
            let tabs = div().flex_none().w_full().px_2().pt_2().child(tabs);
            tabs.when(locked, turned_off)
        }))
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

/// The search and the threads it finds.
fn threads<H: Host>(host: &H, connected: bool, cx: &mut Context<H>) -> Div {
    let t = t(cx);
    let theme = cx.theme();
    let locked = host.is_locked();
    let list = list(
        host.sidebar_list().state.clone(),
        cx.processor(|host, index: usize, _, cx| row(host, index, cx)),
    )
    .size_full();
    let search = host.search_input();
    let none_match = rows::none_match(&host.sidebar_list().rows, &search.read(cx).value());
    let button = |id: &'static str, icon: &'static str, tooltip: &'static str| {
        Button::new(id)
            .ghost()
            .small()
            .size(px(28.))
            .icon(Icon::empty().path(icon))
            .tooltip(tooltip)
            .disabled(!connected || locked)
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
                .child(
                    button(
                        "sidebar-add-project",
                        "icons/folder-plus.svg",
                        t.add_project,
                    )
                    .on_click(cx.listener(|host, _, window, cx| host.add_project(window, cx))),
                )
                .child(
                    button("sidebar-new-thread", "icons/square-pen.svg", t.new_thread)
                        .on_click(cx.listener(|host, _, _, cx| host.add_thread(cx))),
                ),
        )
        .when(none_match, |this| {
            this.child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(t.no_thread_matches),
            )
        });
    v_flex().size_full().child(header).child(
        div()
            .flex_1()
            .min_h_0()
            .px_2()
            .child(list)
            .when(locked, turned_off),
    )
}

/// Draws the list's row at `index`.
fn row<H: Host>(host: &H, index: usize, cx: &mut Context<H>) -> AnyElement {
    let list = host.sidebar_list();
    let Some(row) = list.rows.get(index) else {
        return div().into_any_element();
    };
    match row {
        Row::Server(server) => server_row(host, server, cx),
        Row::ServerNote(server) => div()
            .w_full()
            .h(px(22.))
            .px_2()
            .text_xs()
            .text_color(cx.theme().muted_foreground)
            .truncate()
            .child(host.status_of(server, cx).unwrap_or_default())
            .into_any_element(),
        Row::FoundHeading => {
            heading_row("heading-found".into(), t(cx).in_messages.into(), None, cx)
                .into_any_element()
        }
        Row::Found { id, lines } => {
            let Some(active) = list.key.as_ref().and_then(|key| key.active.as_ref()) else {
                return div().into_any_element();
            };
            let place = Place {
                lines: *lines,
                grouped: false,
                working: false,
            };
            thread_row(host, active, id, place, cx)
        }
        Row::Entry {
            server,
            entry,
            lines,
        } => {
            let place = |grouped, working| Place {
                lines: *lines,
                grouped,
                working,
            };
            match entry {
                Entry::Working(id) => thread_row(host, server, id, place(false, true), cx),
                Entry::Thread { id, grouped } => {
                    thread_row(host, server, id, place(*grouped, false), cx)
                }
                Entry::Group(group) => group_row(host, server, group, cx),
                Entry::Heading(heading) => shelf_row(host, server, *heading, cx),
            }
        }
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
fn server_row<H: Host>(host: &H, server: &H::Server, cx: &mut Context<H>) -> AnyElement {
    let Some(color) = host.status_color_of(server, cx) else {
        return div().into_any_element();
    };
    let origin = H::origin(server);
    let name = SharedString::from(host.name_of(server).unwrap_or_default());
    let (menu_server, menu_name, view) = (server.clone(), name.clone(), cx.weak_entity());
    let opened = server.clone();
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
                    .disabled(host.is_locked())
                    .icon(IconName::Ellipsis)
                    .dropdown_menu(move |menu, _, cx| {
                        let (server, name, view) =
                            (menu_server.clone(), menu_name.clone(), view.clone());
                        menu.item(PopupMenuItem::new(t(cx).remove_server).on_click(
                            move |_, window, cx| {
                                // The host outlives its menus.
                                let _ = view.update(cx, |host, cx| {
                                    host.ask_remove_server(&server, name.clone(), window, cx)
                                });
                            },
                        ))
                    }),
            ),
        )
        .on_click(cx.listener(move |host, _, _, cx| host.open_server(&opened, cx)))
        .into_any_element()
}

/// The header over a shelf, which opens or folds it.
fn shelf_row<H: Host>(
    host: &H,
    server: &H::Server,
    heading: Heading,
    cx: &mut Context<H>,
) -> AnyElement {
    let t = t(cx);
    // A shelf's count, whether it is open, and where that is kept.
    type Shelf = (usize, bool, fn(&mut Shelves) -> &mut bool);
    let (label, shelf): (&str, Option<Shelf>) = match heading {
        Heading::Pinned => (t.pinned, None),
        Heading::Snoozed { count, open } => (
            t.snoozed,
            Some((count, open, |shelves| &mut shelves.snoozed)),
        ),
        Heading::Settled { count, open } => (
            t.settled,
            Some((count, open, |shelves| &mut shelves.settled)),
        ),
    };
    let searching = !host.search_input().read(cx).value().trim().is_empty();
    let id = SharedString::from(format!("heading-{}-{label}", H::origin(server)));
    let row = heading_row(id, label.into(), shelf.map(|(count, _, _)| count), cx);
    // While searching, matches always show, so there is nothing to fold.
    match shelf.filter(|_| !searching) {
        Some((_, open, kept)) => row
            .child(chevron(open).text_color(cx.theme().muted_foreground))
            .cursor_pointer()
            .on_click(cx.listener(move |host, _, _, cx| {
                let open = kept(host.open_shelves());
                *open = !*open;
                cx.notify();
            }))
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
fn group_row<H: Host>(
    host: &H,
    server: &H::Server,
    group: &Group,
    cx: &mut Context<H>,
) -> AnyElement {
    let theme = cx.theme();
    let origin = H::origin(server);
    let project = host.shell_of(server).and_then(|shell| {
        let mut projects = shell.projects.iter();
        projects.find(|project| project.id == group.project)
    });
    let badge = match project {
        Some(project) if host.is_no_project(server, project) => Badge::NoProject,
        _ => Badge::Project(&group.title),
    };
    let menu = project
        .filter(|_| host.is_active(server))
        .map(|project| menus::of_project(host.project_menu(server, project), cx.weak_entity()));
    let id = |part: &str| SharedString::from(format!("{part}-{origin}-{}", group.key));
    let hover = id("group");
    let key = group.key.clone();
    let (new_on, new_in) = (server.clone(), group.project.clone());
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
                .child(group.title.clone()),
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
                            .disabled(host.is_locked())
                            .icon(IconName::Ellipsis)
                            .dropdown_menu(move |popup, window, cx| menu(popup, window, cx)),
                    )
                })
                .child(
                    Button::new(id("new-thread"))
                        .ghost()
                        .xsmall()
                        .disabled(host.is_locked())
                        .icon(IconName::Plus)
                        .tooltip(t(cx).new_thread)
                        .on_click(cx.listener(move |host, _, _, cx| {
                            host.add_thread_in(&new_on, &new_in, cx)
                        })),
                ),
        )
        .child(
            div()
                .flex_none()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(group.count.to_string()),
        )
        .child(chevron(!group.collapsed).text_color(theme.muted_foreground))
        .on_click(move |_, _, cx| H::toggle_group(&key, cx));
    match menu {
        Some(menu) => header
            .context_menu(move |popup, window, cx| menu(popup, window, cx))
            .into_any_element(),
        None => header.into_any_element(),
    }
}

/// Where a thread's card sits, and how tall it is.
#[derive(Clone, Copy)]
struct Place {
    lines: usize,
    /// Whether the card sits in a project group, under the group's name.
    grouped: bool,
    /// Whether the card is on the working shelf.
    working: bool,
}

/// A thread's card: the lines its row layout gives, as a shelf card when
/// it is on the working shelf, with its hover card.
fn thread_row<H: Host>(
    host: &H,
    server: &H::Server,
    id: &ThreadId,
    place: Place,
    cx: &mut Context<H>,
) -> AnyElement {
    let key = host.sidebar_list().key.as_ref();
    let Some((key, shell)) = key.zip(host.shell_of(server)) else {
        return div().into_any_element();
    };
    let Some(thread) = shell.threads.iter().find(|thread| &thread.id == id) else {
        return div().h(card_height(place.lines)).into_any_element();
    };
    let active = host.is_active(server);
    let project = shell
        .projects
        .iter()
        .find(|project| project.id == thread.project_id);
    let no_project = project.is_some_and(|project| host.is_no_project(server, project));
    let machine = host.name_of(server);
    let checkout = host.checkout_of(server, thread);
    let card_id = SharedString::from(format!("card-{}-{}", H::origin(server), thread.id));
    let card = card::card_with_pressure(
        Card {
            id: card_id.clone(),
            thread,
            branch: branch_label(thread, checkout, cx),
            project,
            no_project,
            machine: machine.clone().unwrap_or_default(),
            agent: &|cx| host.agent_mark(server, thread, cx),
            settings: &key.settings,
            grouped: place.grouped,
            working: place.working,
            lines: place.lines,
            selected: active && host.is_selected(id),
        },
        active.then(|| host.pressure_of(id)).flatten(),
        host.has_alert(server, id, cx),
        cx,
    );
    // The pointer resting on a row reads the branch of the folder it
    // works in, which its card compares with its own.
    let on_rest: Option<OnRest> = active.then(|| {
        let (view, id) = (cx.weak_entity(), id.clone());
        Rc::new(move |_: &mut Window, cx: &mut App| {
            let _ = view.update(cx, |host, cx| host.rest_on_thread(&id, cx));
        }) as OnRest
    });
    let hover_card = |cx: &App| {
        let facts = host.hover_facts(server, thread, cx);
        let hover = ThreadHover {
            thread,
            project,
            no_project,
            machine,
            checkout,
            agent: facts.agent,
            handed_off_from: facts.handed_off_from,
            terminals: facts.terminals,
        };
        Some(thread_hover_card(hover, cx).into_any_element())
    };
    let card = hover_card_on(card, card_id, on_rest, hover_card, cx);
    // A search shows just a subset of the group, and shelves have their
    // own ordering. Only a complete project group can be rearranged.
    let card = if place.grouped
        && key.query.trim().is_empty()
        && let Some(project) = project
    {
        reorder::draggable(card, server, project, thread, cx)
    } else {
        card
    };
    let id = id.clone();
    if !active {
        let server = server.clone();
        return card
            .on_click(cx.listener(move |host, _, _, cx| host.open_thread_on(&server, &id, cx)))
            .into_any_element();
    }
    let menu = menus::of_thread(host.thread_menu(thread, cx), cx.weak_entity());
    card.on_click(cx.listener(move |host, event: &ClickEvent, window, cx| {
        host.press_thread(&id, event.modifiers(), window, cx)
    }))
    .context_menu(move |popup, window, cx| menu(popup, window, cx))
    .into_any_element()
}

#[cfg(test)]
mod tests;
