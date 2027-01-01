//! The sidebar's wiring: what `tern_sidebar_view::list` draws is read from
//! the workspace's servers here, and what its rows ask is done here, as with
//! its footer (`tern_sidebar_view::footer`). [`runs`] has the workflows it lists
//! in the threads' place.

use tern_conversation_view::unsaved;
use tern_protocol::shell::ProjectShell;
use tern_providers_view::effort;
use tern_sidebar::card::Shows;
use tern_sidebar::hover_card::{self as hover_facts, Branch, Checkout};
use tern_sidebar::rows::{self, Listed};
use tern_sidebar::{Shelf, View, width};
use tern_sidebar_view::edge;
use tern_sidebar_view::footer::{self, Footer, Page, Shown};
use tern_sidebar_view::hover_card::AgentModel;
use tern_sidebar_view::list::{self, Frame, HoverFacts, SidebarList};
use tern_sidebar_view::tabs::{Live, Tab};
use tern_updater_view::updater;

use super::*;
use crate::state::LeftUnsavedChange;

mod rename;
pub(crate) use rename::RENAME_CONTEXT;
pub(super) mod runs;

/// What the preferences keep of the sidebar's list.
pub(super) fn prefs_now(cx: &App) -> SidebarPrefs {
    let prefs = prefs::get(cx);
    SidebarPrefs {
        settings: prefs.sidebar,
        collapsed: prefs.collapsed_groups,
    }
}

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

    pub(super) fn change_sidebar(&mut self, change: SidebarChange, cx: &mut Context<Self>) {
        self.take(Input::Sidebar(change), cx);
    }

    /// Puts the sidebar away, or has it back.
    pub(super) fn hide_sidebar(&mut self, hidden: bool, cx: &mut Context<Self>) {
        self.change_sidebar(SidebarChange::Hidden(hidden), cx);
    }

    /// Has the state go by what the preferences keep of the sidebar.
    pub(super) fn follow_sidebar_prefs(&mut self, cx: &mut Context<Self>) {
        let prefs = prefs_now(cx);
        if prefs != *self.state.sidebar_prefs() {
            self.change_sidebar(SidebarChange::Prefs(prefs), cx);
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
        self.stage
            .conversations
            .main
            .update(cx, |view, cx| view.open_find_at(find, message, window, cx));
    }

    /// The threads to list for their messages under the current search.
    fn found_in_messages(&self, query: &str) -> Vec<&ThreadShell> {
        search::found(self.shell(), query, self.message_search.as_ref())
    }

    /// The active server's list as the sidebar shows it now, for the
    /// shortcuts that step through it.
    pub(super) fn listing(&self, cx: &App) -> tern_sidebar::Listing {
        let prefs = self.state.sidebar_prefs();
        let query = self.search.read(cx).value();
        self.shell().sidebar(&View {
            origin: self.servers().active_key().map_or("", ServerKey::origin),
            settings: &prefs.settings,
            query: &query,
            shelves: rows::shelves_shown(self.state.shelves(), &query),
            collapsed: &prefs.collapsed,
            now: Timestamp::now(),
        })
    }

    /// Works the rows out again when what they depend on changed.
    fn sync_sidebar(&mut self, cx: &mut Context<Self>) {
        let now = Timestamp::now();
        let SidebarPrefs {
            settings,
            collapsed,
        } = self.state.sidebar_prefs().clone();
        // The state has heard of them by the time the window draws.
        debug_assert_eq!(prefs_now(cx), *self.state.sidebar_prefs());
        let query = self.search.read(cx).value().to_string();
        let found = self.found_in_messages(&query).into_iter();
        let found = found.map(|thread| thread.id.clone()).collect();
        let key = rows::Key {
            epoch: self.sidebar_epoch,
            active: self.servers().active_key().cloned(),
            query,
            shelves: self.state.shelves(),
            settings,
            collapsed,
            found,
            minute: now.as_second() / 60,
        };
        if self.sidebar.is_of(&key) {
            return;
        }
        if key.settings.shows_branches() {
            self.read_sidebar_branches(Reread::Never, cx);
        }
        let servers: Vec<_> = self
            .servers()
            .iter()
            .map(|(key, server)| Listed {
                server: key,
                origin: key.origin(),
                shell: server.shell(),
                connected: server.is_connected(),
            })
            .collect();
        let rows = key.rows(&servers, now, |server, thread, grouped| {
            let checkout = self.state.checkout_on(server, thread);
            let shows = Shows::of(thread, Branch::of(thread, checkout).is_some());
            shows.line_count(&key.settings.row_layout, grouped)
        });
        self.sidebar.show(key, rows);
    }

    pub(super) fn render_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        self.sync_sidebar(cx);
        // Without a server the connect form says it.
        let has_server = !self.servers().is_empty();
        let unsaved = has_server.then(|| self.left_unsaved(cx)).flatten();
        let frame = Frame {
            width: px(self.sidebar_width(window, cx)),
            focus: self.sidebar_focus.clone(),
            key_context: super::find::SIDEBAR_CONTEXT,
            connected: self.backend().is_some(),
            instead: self.sidebar_workflows(),
            banner: self.sidebar_notices(cx),
            footer: footer::footer(self.sidebar_footer(unsaved, cx), cx).into_any_element(),
        };
        let sidebar = list::sidebar(self, frame, cx);
        if self.state.lock_reason().is_some() {
            return sidebar;
        }
        sidebar
            .on_action(
                cx.listener(|this, _: &RenameThread, window, cx| this.press_rename(window, cx)),
            )
            .capture_key_down(
                cx.listener(|this, event, window, cx| this.sidebar_key_down(event, window, cx)),
            )
    }

    /// Takes the focus out of the sidebar once that is hidden, where the keys would
    /// lead nowhere.
    pub(super) fn leave_hidden_sidebar(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.sidebar_hidden() && self.sidebar_focus.contains_focused(window, cx) {
            self.focus_shown(window, cx);
        }
    }

    /// Moves focus to what the sidebar is beside. The Workflows page has keys of
    /// its own.
    pub(super) fn focus_shown(&self, window: &mut Window, cx: &mut Context<Self>) {
        let page = self.open_workflows_page();
        let page = page.map(|page| page.focus_handle(cx));
        let to = page.unwrap_or_else(|| self.stage.chrome.focus_handle.clone());
        to.focus(window, cx);
    }

    /// The sidebar's right edge.
    pub(super) fn render_sidebar_edge(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let width = self.sidebar_width(window, cx);
        let dragging = self.dragged_sidebar_width.is_some();
        let reset = |this: &mut Self, cx: &mut Context<Self>| {
            this.dragged_sidebar_width = None;
            prefs::set_sidebar_width(width::DEFAULT, cx);
        };
        edge::edge(width, dragging, reset, cx)
    }

    /// What shows in place of the conversation.
    pub(super) fn shown(&self) -> Shown {
        let layers = self.state.layers().map(|(layer, _)| layer);
        // The usage lies over the window and has nothing's place.
        let in_place = layers.filter(|layer| *layer != Layer::Usage).last();
        match in_place {
            Some(Layer::Archive) => Shown::Archive,
            Some(Layer::Listing(ListingKind::Pulls)) => Shown::PullRequests,
            Some(Layer::Listing(ListingKind::Issues)) => Shown::Issues,
            Some(Layer::Workflows) => Shown::Workflows,
            Some(Layer::Settings) => Shown::Settings,
            None | Some(Layer::Usage) => Shown::Thread,
        }
    }

    /// What tells the user of the files that servers went without the last edits of.
    pub(super) fn left_unsaved(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let left = self.state.left_unsaved()?;
        let open = self.sending(
            LeftUnsavedChange::Open,
            |this, change, _, cx| this.take(Input::LeftUnsaved(change), cx),
            cx,
        );
        Some(unsaved::left(left.files(), left.is_open(), open, cx))
    }

    /// What the footer shows: news and errors, the servers, and the app's
    /// pages.
    /// `unsaved` is what it says of files that servers went without the last edits of.
    pub(super) fn sidebar_footer(
        &self,
        unsaved: Option<AnyElement>,
        cx: &App,
    ) -> Footer<ServerKey> {
        let lone = self.servers().len() < 2;
        let connection = if self.state.lock_reason().is_some() {
            // The server that cannot start is not connecting either.
            (t(cx).not_connected.into(), Some(cx.theme().danger))
        } else {
            match self.servers().active().map(state::Server::status) {
                Some(status) => (status_text(status, cx), Some(status_color(status, cx))),
                None => (t(cx).not_connected.into(), None),
            }
        };
        let undo = self.state.undo_notice();
        let notice = self.state.notice().map(|notice| {
            tern_providers_view::email::text_with(&notice.says, notice.email.as_deref())
        });
        Footer {
            shown: match self.shown() {
                // The buttons over the sidebar lead back from it.
                Shown::Workflows if self.state.lists_workflows() => Shown::Thread,
                shown => shown,
            },
            connected: self.backend().is_some(),
            locked: self.state.lock_reason().is_some(),
            servers: footer::Servers {
                connection: lone.then_some(connection),
                any: !self.servers().is_empty(),
                active: self.servers().active_key().and_then(|key| {
                    let name = self.state.server_name(key)?;
                    Some((key.clone(), name.into()))
                }),
            },
            undo_shortcut: undo.and_then(|_| crate::keymap::symbols_for("thread.undo", cx)),
            undo,
            notice: match (notice, unsaved) {
                (None, None) => None,
                // Why a server went comes before what it went without.
                (notice, unsaved) => {
                    let both = v_flex().w_full().min_w_0().children(notice);
                    Some(both.children(unsaved).into_any_element())
                }
            },
            error: self.state.failure().map(|failure| footer::Failure {
                says: failure_text(failure, cx),
                folder_missing: failure.without_folder.is_some(),
            }),
            update: update(cx),
        }
    }
}

/// The update's button, and the callout over it until the person answers it.
fn update(cx: &App) -> Option<footer::Update> {
    let offer = updater::offer(cx);
    let phase = updater::phase(cx);
    let button = tern_updater_view::sidebar_button(phase, offer.is_some(), cx, updater::act)?;
    let callout = offer.map(|offer| tern_updater_view::callout(offer, cx, updater::dismiss_offer));
    Some(footer::Update { button, callout })
}

impl footer::Host for Workspace {
    fn open_page(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        match page {
            Page::Settings => self.open_settings(window, cx),
            Page::PullRequests => self.toggle_listing(ListingKind::Pulls, window, cx),
            Page::Issues => self.toggle_listing(ListingKind::Issues, window, cx),
            Page::Usage => self.toggle_usage(window, cx),
            Page::Archive => self.toggle_archive(window, cx),
        }
    }

    fn go_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.is_open(Layer::Archive) {
            self.close_archive(window, cx);
        } else if self.state.is_open(Layer::Workflows) {
            self.close_workflows(window, cx);
        } else {
            self.close_listing(window, cx);
        }
    }

    fn add_server(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        tern_connections_view::connect::add_server(self, window, cx);
    }

    fn undo(&mut self, cx: &mut Context<Self>) {
        self.take(Input::Undo(Timestamp::now()), cx);
    }

    fn dismiss_notice(&mut self, cx: &mut Context<Self>) {
        self.take(Input::Notice(None), cx);
        self.take(Input::LeftUnsaved(LeftUnsavedChange::PutAway), cx);
    }

    fn dismiss_error(&mut self, cx: &mut Context<Self>) {
        self.forget_failure(cx);
        cx.notify();
    }

    fn change_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let failure = self.state.failure();
        if let Some(project) = failure.and_then(|failure| failure.without_folder.clone()) {
            self.change_project_folder(project, window, cx);
        }
    }
}

impl list::Host for Workspace {
    fn origin(server: &ServerKey) -> &str {
        server.origin()
    }

    fn is_locked(&self) -> bool {
        self.state.lock_reason().is_some()
    }

    fn sidebar_list(&self) -> &SidebarList<ServerKey> {
        &self.sidebar
    }

    fn search_input(&self) -> &Entity<InputState> {
        &self.search
    }

    fn toggle_shelf(&mut self, shelf: Shelf, cx: &mut Context<Self>) {
        self.change_sidebar(SidebarChange::ToggleShelf(shelf), cx);
    }

    fn shell_of(&self, server: &ServerKey) -> Option<&Shell> {
        self.servers().get(server).map(|server| server.shell())
    }

    fn is_active(&self, server: &ServerKey) -> bool {
        self.servers().is_active(server)
    }

    fn name_of(&self, server: &ServerKey) -> Option<String> {
        self.state.server_name(server)
    }

    fn is_no_project(&self, server: &ServerKey, project: &ProjectShell) -> bool {
        self.servers()
            .get(server)
            .is_some_and(|server| server.is_no_project(project))
    }

    fn status_of(&self, server: &ServerKey, cx: &App) -> Option<SharedString> {
        self.servers()
            .get(server)
            .map(|server| status_text(server.status(), cx))
    }

    fn status_color_of(&self, server: &ServerKey, cx: &App) -> Option<Hsla> {
        self.servers()
            .get(server)
            .map(|server| status_color(server.status(), cx))
    }

    fn has_alert(&self, server: &ServerKey, thread: &ThreadId, cx: &App) -> bool {
        notify::unseen(&ServerThread::new(server.clone(), thread.clone()).key(), cx)
    }

    fn is_selected(&self, thread: &ThreadId) -> bool {
        if self.state.lock_reason().is_some() {
            // The start screen shows in its place.
            false
        } else if self.picked.is_empty() {
            self.state.selected() == Some(thread)
        } else {
            self.picked.contains(thread)
        }
    }

    fn pressure_of(&self, thread: &ThreadId) -> Option<SharedString> {
        self.thread_pressure(thread)
    }

    fn checkout_of(&self, server: &ServerKey, thread: &ThreadShell) -> Checkout<'_> {
        self.state.checkout_on(server, thread)
    }

    fn agent_mark(&self, server: &ServerKey, thread: &ThreadShell, cx: &App) -> AnyElement {
        let config = self
            .servers()
            .get(server)
            .and_then(|server| server.config());
        let driver = config.and_then(|config| hover_facts::driver(thread, &config.providers));
        tern_providers_view::usage::provider_icon(driver, 12., cx)
    }

    fn hover_facts(&self, server: &ServerKey, thread: &ThreadShell, cx: &App) -> HoverFacts {
        let owner = self.servers().get(server);
        let providers = owner
            .and_then(|owner| owner.config())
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
            terminals: self
                .servers()
                .get(server)
                .map_or(0, |server| server.terminals().running(&thread.id)),
        }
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
        #[expect(clippy::disallowed_methods, reason = "not moved to tern-state yet")]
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
        self.ask_folder_branch(thread, cx);
        cx.notify();
    }

    fn toggle_group(key: &str, cx: &mut App) {
        prefs::toggle_group(key, cx);
    }
}

#[cfg(test)]
mod tests;
