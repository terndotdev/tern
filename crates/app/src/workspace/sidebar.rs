//! The sidebar's wiring: what `tern_sidebar_view::list` draws is read from
//! the workspace's servers here, and what its rows ask is done here. The
//! footer, with the app's pages, and a thread's menu are drawn here.

use std::rc::Rc;

use tern_protocol::shell::ProjectShell;
use tern_providers_view::effort;
use tern_sidebar::hover_card::{self as hover_facts, Checkout};
use tern_sidebar::rows::{self, Listed};
use tern_sidebar::{View, width};
use tern_sidebar_view::card::card_lines;
use tern_sidebar_view::hover_card::{AgentModel, branch_label};
use tern_sidebar_view::list::{self, Frame, HoverFacts, Menu, SidebarList};
use tern_ui::resize::{NoDragImage, column_edge};

use super::*;

#[cfg(test)]
mod tests;

/// What shows in place of the conversation, as the sidebar's footer sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Shown {
    Thread,
    Archive,
    PullRequests,
    Issues,
    Settings,
}

/// What the sidebar's bottom row holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FooterRow {
    /// Settings, Pull requests, Issues, Usage and the archive as icon
    /// buttons.
    Icons,
    /// One wide Back button to the view the page replaced, as upstream's
    /// footer on a utility page (`SidebarUtilityMenu`).
    Back,
}

/// The footer's row for what shows: the Back button on the archive and the
/// Pull Requests and Issues pages, the icons otherwise, and none while
/// Settings shows, which draws its own sidebar with its own way back.
pub(super) fn footer_row(shown: Shown) -> Option<FooterRow> {
    match shown {
        Shown::Thread => Some(FooterRow::Icons),
        Shown::Archive | Shown::PullRequests | Shown::Issues => Some(FooterRow::Back),
        Shown::Settings => None,
    }
}

/// Dragged to resize the sidebar.
#[derive(Clone)]
pub(super) struct SidebarResize;

impl Workspace {
    /// The width the sidebar has now, as dragged or as set.
    pub(super) fn sidebar_width(&self, window: &Window, cx: &App) -> f32 {
        let window = f32::from(window.viewport_size().width);
        let set = self
            .dragged_sidebar_width
            .unwrap_or_else(|| f32::from(prefs::get(cx).sidebar_width));
        width::clamp(set, window)
    }

    /// Follows the sidebar's edge as it is dragged.
    pub(super) fn drag_sidebar_edge(&mut self, x: Pixels, window: &Window, cx: &mut Context<Self>) {
        let window = f32::from(window.viewport_size().width);
        self.dragged_sidebar_width = Some(width::clamp(f32::from(x), window));
        cx.notify();
    }

    /// Keeps the width a drag on the sidebar's edge left.
    pub(super) fn end_sidebar_drag(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.drag_sidebar_edge(window.mouse_position().x, window, cx);
        if let Some(width) = self.dragged_sidebar_width.take() {
            prefs::set_sidebar_width(width, cx);
        }
    }

    /// Asks the server for the threads whose messages match the search, once
    /// typing pauses.
    pub(super) fn search_messages(&mut self, cx: &mut Context<Self>) {
        let Some(query) = search::server_query(&self.search.read(cx).value()) else {
            self.message_search = None;
            self._search_wait = None;
            return;
        };
        if self
            .message_search
            .as_ref()
            .is_some_and(|(searched, _)| *searched == query)
        {
            return;
        }
        self._search_wait = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(search::DEBOUNCE_MS))
                .await;
            let _ = this.update(cx, |this, _| {
                if let Some(backend) = this.backend() {
                    backend.search_threads(query);
                }
            });
        }));
    }

    /// Opens find in `thread`, just opened from the sidebar, at the message
    /// the search listed it for, as upstream's sidebar opens a message match.
    pub(super) fn find_message_match(
        &mut self,
        thread: &ThreadId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let query = self.search.read(cx).value().to_string();
        if !self
            .found_in_messages(&query)
            .iter()
            .any(|listed| &listed.id == thread)
        {
            return;
        }
        let Some(found) = self
            .message_search
            .as_ref()
            .and_then(|(_, matches)| matches.iter().find(|found| &found.thread_id == thread))
        else {
            return;
        };
        let find = tern_conversation::find::query_for_snippet(&found.snippet, &query);
        let message = found.message_id.clone();
        self.thread_view
            .update(cx, |view, cx| view.open_find_at(find, message, window, cx));
    }

    /// The threads to list for their messages under the current search.
    fn found_in_messages(&self, query: &str) -> Vec<&ThreadShell> {
        search::found(self.shell(), query, self.message_search.as_ref())
    }

    /// The active server's list as the sidebar shows it now, for the
    /// shortcuts that step through it.
    pub(super) fn listing(&self, cx: &App) -> tern_sidebar::Listing {
        let prefs = prefs::get(cx);
        let query = self.search.read(cx).value();
        self.shell().sidebar(&View {
            settings: &prefs.sidebar,
            query: &query,
            shelves: rows::shelves_shown(self.shelves, &query),
            collapsed: &prefs.collapsed_groups,
            now: Timestamp::now(),
        })
    }

    /// Works the rows out again when what they depend on changed.
    fn sync_sidebar(&mut self, cx: &App) {
        let prefs = prefs::get(cx);
        let query = self.search.read(cx).value().to_string();
        let now = Timestamp::now();
        let found: Vec<ThreadId> = self
            .found_in_messages(&query)
            .into_iter()
            .map(|thread| thread.id.clone())
            .collect();
        let key = rows::Key {
            epoch: self.sidebar_epoch,
            active: self.servers.active_key().cloned(),
            query,
            shelves: self.shelves,
            settings: prefs.sidebar.clone(),
            collapsed: prefs.collapsed_groups.clone(),
            found,
            minute: now.as_second() / 60,
        };
        if self.sidebar.is_of(&key) {
            return;
        }
        if key.settings.shows_branches() {
            self.read_sidebar_branches(Reread::Never);
        }
        let servers: Vec<_> = self
            .servers
            .iter()
            .map(|(key, server)| Listed {
                server: key,
                shell: &server.shell,
                connected: matches!(server.status, ConnectionStatus::Connected),
            })
            .collect();
        let rows = key.rows(&servers, now, |server, thread, grouped| {
            let checkout = self.checkout_for(thread, self.servers.is_active(server));
            let has_branch = branch_label(thread, checkout, cx).is_some();
            card_lines(&key.settings, thread, has_branch, grouped)
        });
        self.sidebar.show(key, rows);
    }

    pub(super) fn render_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        self.sync_sidebar(cx);
        let frame = Frame {
            width: px(self.sidebar_width(window, cx)),
            focus: self.sidebar_focus.clone(),
            key_context: super::find::SIDEBAR_CONTEXT,
            connected: self.backend().is_some(),
            banner: self.pressure_banner(cx).map(IntoElement::into_any_element),
            footer: self.render_sidebar_footer(cx).into_any_element(),
        };
        list::sidebar(self, frame, cx)
    }

    /// The sidebar's right edge, drawn after the pane beside it so presses on
    /// its overlap stop here before reaching what lies on either side.
    pub(super) fn render_sidebar_edge(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let width = self.sidebar_width(window, cx);
        let dragging = self.dragged_sidebar_width.is_some();
        column_edge("sidebar-edge", dragging, cx)
            .left(px(width - 3.))
            .on_drag(SidebarResize, |_, _, _, cx| cx.new(|_| NoDragImage))
            .on_click(cx.listener(|this, event: &ClickEvent, _, cx| {
                if event.click_count() == 2 {
                    this.dragged_sidebar_width = None;
                    prefs::set_sidebar_width(width::DEFAULT, cx);
                }
            }))
    }

    /// What shows in place of the conversation.
    fn shown(&self) -> Shown {
        if self.settings.is_some() {
            Shown::Settings
        } else if self.archive.is_some() {
            Shown::Archive
        } else if self.listing_shows(listings::ListingKind::Pulls) {
            Shown::PullRequests
        } else if self.listing_shows(listings::ListingKind::Issues) {
            Shown::Issues
        } else {
            Shown::Thread
        }
    }

    /// Goes back from the archive or a listing page to the view it replaced,
    /// as Esc does.
    fn leave_page_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.archive.is_some() {
            self.close_archive(window, cx);
        } else {
            self.close_listing(window, cx);
        }
    }

    /// The footer: news and errors, the servers, and a row of the app's
    /// pages, or the Back button while one of them shows.
    fn render_sidebar_footer(&self, cx: &mut Context<Self>) -> Div {
        let row = match footer_row(self.shown()) {
            Some(FooterRow::Back) => self.render_footer_back(cx).into_any_element(),
            Some(FooterRow::Icons) => self.render_footer_icons(cx).into_any_element(),
            None => div().into_any_element(),
        };
        let t = t(cx);
        let st = sidebar_text(cx);
        let theme = cx.theme();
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
            // The connection, followed by a dot in its color, and the
            // server buttons on one line. With more servers, each server's
            // row says how it is, so the line keeps only the buttons.
            .child({
                let workspace = cx.weak_entity();
                let active = self
                    .server_names()
                    .into_iter()
                    .find(|(key, _)| self.servers.is_active(key));
                let lone = self.servers.len() < 2;
                h_flex()
                    .w_full()
                    .min_h(px(24.))
                    .gap_1p5()
                    .when(lone, |this| {
                        this.child(div().min_w_0().truncate().child(self.status_text(cx)))
                            .children(
                                self.servers
                                    .active()
                                    .map(|server| dot(status_color(server, cx)).into_any_element()),
                            )
                    })
                    .child(div().flex_1())
                    .when(!self.servers.is_empty(), |this| {
                        this.child(
                            look::icon_button("add-server", IconName::Plus, t.add_server).on_click(
                                cx.listener(|this, _, window, cx| {
                                    tern_connections_view::connect::add_server(this, window, cx)
                                }),
                            ),
                        )
                        .children(active.map(|(key, name)| {
                            look::icon_button(
                                "remove-server",
                                Icon::empty().path("icons/server-off.svg"),
                                t.remove_server,
                            )
                            .on_click(move |_, window, cx| {
                                remove_server_dialog(
                                    key.clone(),
                                    name.clone().into(),
                                    workspace.clone(),
                                    window,
                                    cx,
                                )
                            })
                        }))
                    })
            })
            .when_some(self.undos.notice(), |this, (action, count)| {
                this.child(
                    h_flex()
                        .w_full()
                        .gap_1()
                        .justify_between()
                        .child(div().min_w_0().child((st.undo_notice)(action, count)))
                        .child(
                            Button::new("undo-thread-action")
                                .ghost()
                                .xsmall()
                                .label((st.undo_with_shortcut)(
                                    crate::keymap::symbols_for("thread.undo", cx).as_deref(),
                                ))
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.undo_thread_action(cx)),
                                ),
                        ),
                )
            })
            .when_some(self.notice.clone(), |this, notice| {
                this.child(tern_providers_view::email::text_with(
                    &notice,
                    self.notice_email.as_deref(),
                ))
                .child(
                    Button::new("dismiss-notice")
                        .ghost()
                        .xsmall()
                        .label(t.dismiss)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.notice = None;
                            cx.notify();
                        })),
                )
            })
            .when_some(self.error.clone(), |this, error| {
                this.child(div().text_color(theme.danger).child(error.says(cx)))
                    .child(
                        Button::new("dismiss-error")
                            .ghost()
                            .xsmall()
                            .label(t.dismiss)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.error = None;
                                cx.notify();
                            })),
                    )
            });
        v_flex()
            .w_full()
            .flex_none()
            .gap_1()
            .pt_1()
            .pb_1()
            .border_t_1()
            .border_color(theme.sidebar_border)
            .child(notes)
            .child(row)
    }

    /// Upstream's footer: 32px buttons, 4px apart, Settings then the
    /// workspace's pull requests and issues, then the archive. The thread's
    /// own pull request opens from the menus, the palette and the tool panel.
    fn render_footer_icons(&self, cx: &mut Context<Self>) -> Div {
        let t = t(cx);
        let st = sidebar_text(cx);
        let listings = tern_listings_view::text::t(cx);
        let connected = self.backend().is_some();
        let icon = |id: &'static str, icon: Icon, tooltip: &'static str| {
            look::icon_button(id, icon, tooltip).size(px(32.))
        };
        h_flex()
            .px_2()
            .gap_1()
            .child(
                icon(
                    "sidebar-settings",
                    IconName::Settings.into(),
                    t.settings_title,
                )
                .on_click(cx.listener(|this, _, window, cx| this.open_settings(window, cx))),
            )
            .child(
                icon(
                    "sidebar-pull-requests",
                    Icon::empty().path("icons/git-pull-request.svg"),
                    listings.pull_requests,
                )
                .disabled(!connected)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.toggle_listing(listings::ListingKind::Pulls, window, cx)
                })),
            )
            .child(
                icon(
                    "sidebar-issues",
                    Icon::empty().path("icons/circle-dot.svg"),
                    listings.issues,
                )
                .disabled(!connected)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.toggle_listing(listings::ListingKind::Issues, window, cx)
                })),
            )
            .child(
                icon(
                    "sidebar-usage",
                    Icon::empty().path("icons/chart-no-axes-column.svg"),
                    tern_usage_view::text::t(cx).usage,
                )
                .disabled(!connected)
                .on_click(cx.listener(|this, _, window, cx| this.toggle_usage(window, cx))),
            )
            .child(
                icon(
                    "sidebar-archive",
                    IconName::Inbox.into(),
                    st.archived_threads,
                )
                .disabled(!connected)
                .on_click(cx.listener(|this, _, window, cx| this.toggle_archive(window, cx))),
            )
            // Upstream's update pill, at the row's end once there is a
            // release to get. It is 32px and the server buttons above are
            // 24px, so it reaches 4px into the padding to line its icon up
            // with theirs.
            .children(
                tern_updater_view::sidebar_button(
                    crate::updater::phase(cx),
                    cx,
                    crate::updater::act,
                )
                .map(|button| div().ml_auto().mr(px(-4.)).child(button)),
            )
    }

    /// Upstream's Back button on a utility page (`SidebarMenuButton`): the
    /// row's full width, 32px high, an arrow and the word in medium muted
    /// text, filled only under the pointer. Going back needs no server, so it
    /// stays enabled while the server is away.
    fn render_footer_back(&self, cx: &mut Context<Self>) -> Div {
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
                .on_click(cx.listener(|this, _, window, cx| this.leave_page_back(window, cx)))
                .child(Icon::new(IconName::ArrowLeft).size_4())
                .child(div().min_w_0().truncate().child(sidebar_text(cx).back)),
        )
    }

    /// What a thread's menu offers, read when its row is drawn.
    fn thread_menu(&self, thread: &ThreadShell, cx: &App) -> ThreadMenu {
        let now = Timestamp::now();
        let pinned = thread.pinned_at.is_some();
        // Where the thread sits in the pinned list, and how long the list is.
        let (pin_index, pin_count) = if pinned {
            let list = self.shell().pinned_threads(now);
            let index = list.iter().position(|row| row.id == thread.id);
            (index, list.len())
        } else {
            (None, 0)
        };
        let snoozed = tern_core::shell::is_snoozed(thread, now);
        ThreadMenu {
            id: thread.id.clone(),
            title: thread.title.clone().into(),
            pinned,
            can_move_up: pin_index.is_some_and(|index| index > 0),
            can_move_down: pin_index.is_some_and(|index| index + 1 < pin_count),
            settled: is_settled(thread),
            regenerating: thread.title_regeneration.is_some()
                || self.regenerating.iter().any(|(id, _)| id == &thread.id),
            snoozed,
            snoozable: !snoozed && snooze::can_snooze(thread),
            destinations: self
                .shell()
                .projects
                .iter()
                .filter(|project| project.id != thread.project_id)
                .map(|project| (project.id.clone(), project.title.clone().into()))
                .collect(),
            extras: self.thread_extras(thread, cx),
        }
    }
}

impl list::Host for Workspace {
    type Server = ServerKey;

    fn origin(server: &ServerKey) -> &str {
        server.origin()
    }

    fn sidebar_list(&self) -> &SidebarList<ServerKey> {
        &self.sidebar
    }

    fn search_input(&self) -> &Entity<InputState> {
        &self.search
    }

    fn open_shelves(&mut self) -> &mut Shelves {
        &mut self.shelves
    }

    fn shell_of(&self, server: &ServerKey) -> Option<&Shell> {
        self.servers.get(server).map(|server| &server.shell)
    }

    fn is_active(&self, server: &ServerKey) -> bool {
        self.servers.is_active(server)
    }

    fn name_of(&self, server: &ServerKey) -> Option<String> {
        self.server_names()
            .into_iter()
            .find(|(key, _)| key == server)
            .map(|(_, name)| name)
    }

    fn status_of(&self, server: &ServerKey, cx: &App) -> Option<SharedString> {
        self.servers
            .get(server)
            .map(|server| server_status(server, cx))
    }

    fn status_color_of(&self, server: &ServerKey, cx: &App) -> Option<Hsla> {
        self.servers
            .get(server)
            .map(|server| status_color(server, cx))
    }

    fn is_selected(&self, thread: &ThreadId) -> bool {
        if self.picked.is_empty() {
            self.selected.as_ref() == Some(thread)
        } else {
            self.picked.contains(thread)
        }
    }

    fn pressure_of(&self, thread: &ThreadId) -> Option<SharedString> {
        self.thread_pressure(thread)
    }

    fn checkout_of(&self, server: &ServerKey, thread: &ThreadShell) -> Checkout<'_> {
        self.checkout_for(thread, self.servers.is_active(server))
    }

    fn agent_mark(&self, server: &ServerKey, thread: &ThreadShell, cx: &App) -> AnyElement {
        let config = self
            .servers
            .get(server)
            .and_then(|server| server.config.as_ref());
        let driver = config.and_then(|config| hover_facts::driver(thread, &config.providers));
        tern_providers_view::usage::provider_icon(driver, 12., cx)
    }

    fn hover_facts(&self, server: &ServerKey, thread: &ThreadShell, cx: &App) -> HoverFacts {
        let owner = self.servers.get(server);
        let providers = owner
            .and_then(|owner| owner.config.as_ref())
            .map_or(&[][..], |config| config.providers.as_slice());
        let provider = hover_facts::provider(thread, providers);
        let agent = provider.and_then(|provider| {
            let driver = provider.driver.as_deref()?;
            let slug = thread
                .model_selection
                .0
                .get("model")
                .and_then(|model| model.as_str())
                .unwrap_or_default();
            let model = provider.models.iter().find(|model| model.slug == slug);
            let name = model.map_or_else(
                || slug.to_owned(),
                |model| models::short_name(&model.name, model.short_name.as_deref(), Some(driver)),
            );
            let options = model
                .and_then(|model| model.capabilities.as_ref())
                .map_or(&[][..], |capabilities| {
                    capabilities.option_descriptors.as_slice()
                });
            let effort = effort::chosen(&thread.model_selection, options, text::locale(cx));
            let instance = provider
                .display_name
                .as_ref()
                .filter(|_| hover_facts::names_instance(provider, providers))
                .cloned();
            Some(AgentModel {
                mark: tern_providers_view::usage::provider_icon(Some(driver), 12., cx),
                model: name,
                instance,
                effort,
            })
        });
        HoverFacts {
            agent,
            handed_off_from: hover_facts::handed_off_from(thread, providers),
            terminals: owner.map_or(0, |owner| owner.terminals.running(&thread.id)),
        }
    }

    fn menu_of_thread(&self, thread: &ThreadShell, cx: &Context<Self>) -> Menu {
        let menu = self.thread_menu(thread, cx);
        let workspace = cx.weak_entity();
        Rc::new(move |popup, window, cx| {
            if menus::is_picked(&workspace, &menu.id, cx) {
                return menus::picked_menu(popup, &workspace, cx);
            }
            thread_menu(popup, &menu, &workspace, window, cx)
        })
    }

    fn menu_of_project(
        &self,
        server: &ServerKey,
        project: &ProjectShell,
        cx: &Context<Self>,
    ) -> Menu {
        let target = menus::ProjectTarget {
            id: project.id.clone(),
            server: server.clone(),
            title: project.title.clone().into(),
            folder: project.workspace_root.clone().into(),
            local: self.on_this_mac(),
            workspace: cx.weak_entity(),
        };
        Rc::new(move |popup, window, cx| menus::project_menu(popup, &target, window, cx))
    }

    fn add_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pick_project(window, cx);
    }

    fn add_thread(&mut self, cx: &mut Context<Self>) {
        self.new_thread_here(cx);
    }

    fn add_thread_in(&mut self, server: &ServerKey, project: &ProjectId, cx: &mut Context<Self>) {
        self.new_thread_on(ServerProject::new(server.clone(), project.clone()), cx);
    }

    fn open_server(&mut self, server: &ServerKey, cx: &mut Context<Self>) {
        self.switch_server(server.clone(), |_, _| {}, cx);
    }

    fn ask_remove_server(
        &mut self,
        server: &ServerKey,
        name: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        remove_server_dialog(server.clone(), name, cx.weak_entity(), window, cx);
    }

    fn open_thread_on(&mut self, server: &ServerKey, thread: &ThreadId, cx: &mut Context<Self>) {
        self.select_on(ServerThread::new(server.clone(), thread.clone()), cx);
    }

    fn press_thread(
        &mut self,
        thread: &ThreadId,
        modifiers: Modifiers,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.click_thread(thread.clone(), modifiers, window, cx);
    }

    fn rest_on_thread(&mut self, thread: &ThreadId, cx: &mut Context<Self>) {
        self.ask_folder_branch(thread);
        cx.notify();
    }

    fn toggle_group(key: &str, cx: &mut App) {
        prefs::toggle_group(key, cx);
    }
}

/// What a thread's menu needs, read when its row is drawn.
#[derive(Clone)]
pub(super) struct ThreadMenu {
    pub id: ThreadId,
    title: SharedString,
    pinned: bool,
    can_move_up: bool,
    can_move_down: bool,
    settled: bool,
    regenerating: bool,
    snoozed: bool,
    snoozable: bool,
    /// The projects the thread can move to.
    destinations: Vec<(ProjectId, SharedString)>,
    extras: menus::ThreadExtras,
}

/// The menu of one thread's row.
fn thread_menu(
    menu: PopupMenu,
    data: &ThreadMenu,
    workspace: &WeakEntity<Workspace>,
    window: &mut Window,
    cx: &mut App,
) -> PopupMenu {
    let t = t(cx);
    let st = sidebar_text(cx);
    let action =
        |label: &'static str,
         act: fn(ThreadId, SharedString, WeakEntity<Workspace>, &mut Window, &mut App)| {
            let (id, title, workspace) = (data.id.clone(), data.title.clone(), workspace.clone());
            PopupMenuItem::new(label).on_click(move |_, window, cx| {
                act(id.clone(), title.clone(), workspace.clone(), window, cx)
            })
        };
    let pin = if data.pinned {
        action(st.unpin, |id, _, workspace, _, cx| {
            dispatch(&workspace, sidebar_command::unpin_thread(id), cx)
        })
    } else {
        action(st.pin, |id, _, workspace, _, cx| {
            let key = workspace
                .upgrade()
                .and_then(|this| pin_order::top_key(this.read(cx).shell()));
            dispatch(&workspace, sidebar_command::pin_thread(id, key), cx)
        })
    };
    let settle = if data.settled {
        action(st.unsettle, |id, _, workspace, _, cx| {
            dispatch(&workspace, sidebar_command::unsettle_thread(id), cx)
        })
    } else {
        action(st.settle, |id, _, workspace, _, cx| {
            // The workspace outlives its menus.
            let _ = workspace.update(cx, |workspace, cx| workspace.settle(id, cx));
        })
    };
    let wake = action(st.wake, |id, _, workspace, _, cx| {
        dispatch(&workspace, sidebar_command::wake_thread(id), cx)
    });
    let move_up = action(st.move_up, |id, _, workspace, _, cx| {
        move_pin(&workspace, id, true, cx)
    });
    let move_down = action(st.move_down, |id, _, workspace, _, cx| {
        move_pin(&workspace, id, false, cx)
    });
    let (snooze_id, snooze_workspace) = (data.id.clone(), workspace.clone());
    let (move_id, move_workspace, destinations) = (
        data.id.clone(),
        workspace.clone(),
        data.destinations.clone(),
    );
    menu.when(!data.settled, |menu| menu.item(pin))
        .when(data.can_move_up, |menu| menu.item(move_up))
        .when(data.can_move_down, |menu| menu.item(move_down))
        .item(settle)
        .when(data.snoozed, |menu| menu.item(wake))
        .when(data.snoozable, |menu| {
            let presets = PopupMenu::build(window, cx, move |menu, _, cx| {
                let now = jiff::ZonedDateTime::now();
                snooze::presets(&now, text::locale(cx))
                    .into_iter()
                    .fold(menu, |menu, preset| {
                        let (id, workspace) = (snooze_id.clone(), snooze_workspace.clone());
                        let label = if preset.when.is_empty() {
                            preset.label
                        } else {
                            format!("{}  {}", preset.label, preset.when)
                        };
                        menu.item(PopupMenuItem::new(label).on_click(move |_, _, cx| {
                            let until = preset.until.clone();
                            dispatch(
                                &workspace,
                                sidebar_command::snooze_thread(id.clone(), until),
                                cx,
                            )
                        }))
                    })
            });
            menu.item(PopupMenuItem::submenu(st.snooze, presets))
        })
        .when(!destinations.is_empty(), |menu| {
            let projects = PopupMenu::build(window, cx, move |menu, _, _| {
                destinations.iter().fold(menu, |menu, (project, title)| {
                    let (id, project, workspace) =
                        (move_id.clone(), project.clone(), move_workspace.clone());
                    menu.item(PopupMenuItem::new(title.clone()).on_click(move |_, _, cx| {
                        let (id, project) = (id.clone(), project.clone());
                        // The workspace outlives its menus.
                        let _ = workspace.update(cx, |this, cx| this.move_thread(id, project, cx));
                    }))
                })
            });
            menu.item(PopupMenuItem::submenu(st.move_to_project, projects))
        })
        .map(|menu| menus::thread_extra_items(menu, &data.extras, workspace, window, cx))
        .item(action(t.rename, rename_thread_dialog))
        .item(
            action(st.regenerate_title, |id, _, workspace, _, cx| {
                // The workspace outlives its menus.
                let _ = workspace.update(cx, |workspace, cx| workspace.regenerate_title(id, cx));
            })
            .disabled(data.regenerating),
        )
        .item(action(st.archive, |id, _, workspace, _, cx| {
            dispatch(&workspace, sidebar_command::archive_thread(id), cx)
        }))
        .separator()
        .item(action(st.delete_ellipsis, delete_dialog))
}

fn move_pin(workspace: &WeakEntity<Workspace>, thread: ThreadId, up: bool, cx: &mut App) {
    // The workspace outlives its menus.
    let _ = workspace.update(cx, |workspace, cx| workspace.move_pin(&thread, up, cx));
}
