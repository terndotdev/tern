//! The sidebar's wiring: where its list is and how wide it is, and its footer
//! (`tern_sidebar_view::footer`). [`rows`] has what the list shows and asks, and [`runs`] the
//! workflows it lists in the threads' place.

use tern_conversation_view::unsaved;
use tern_sidebar::width;
use tern_sidebar_view::edge;
use tern_sidebar_view::footer::{self, Footer, Page, Shown};
use tern_sidebar_view::list::{self, Frame};
use tern_sidebar_view::tabs::{Live, Tab};
use tern_ui::Sends;
use tern_updater_view::updater;

use super::*;
use crate::state::LeftUnsavedChange;

mod rename;
pub(crate) use rename::RENAME_CONTEXT;
mod rows;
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
            .stage
            .chrome
            .sidebar
            .dragged_width
            .unwrap_or_else(|| f32::from(prefs::get(cx).sidebar_width));
        width::clamp(set, window)
    }

    /// Follows the sidebar's edge as it is dragged.
    pub(super) fn drag_sidebar_edge(&mut self, x: Pixels, window: &Window, cx: &mut Context<Self>) {
        let window = f32::from(window.viewport_size().width);
        self.stage.chrome.sidebar.dragged_width = Some(width::clamp(f32::from(x), window));
        cx.notify();
    }

    /// Keeps the width a drag on the sidebar's edge left.
    pub(super) fn end_sidebar_drag(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.drag_sidebar_edge(window.mouse_position().x, window, cx);
        if let Some(width) = self.stage.chrome.sidebar.dragged_width.take() {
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

    /// Has the list be of what it goes by now.
    fn sync_sidebar(&mut self, cx: &mut Context<Self>) {
        // The state has heard of both by the time the window draws.
        debug_assert_eq!(
            self.stage.chrome.sidebar.search.read(cx).value(),
            self.state.sidebar_query()
        );
        debug_assert_eq!(prefs_now(cx), *self.state.sidebar_prefs());
        self.stage
            .chrome
            .sidebar
            .list
            .show(self.state.sidebar(Timestamp::now()));
    }

    pub(super) fn render_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        self.sync_sidebar(cx);
        // Without a server the connect form says it.
        let has_server = !self.servers().is_empty();
        let unsaved = has_server.then(|| self.left_unsaved(cx)).flatten();
        let frame = Frame {
            width: px(self.sidebar_width(window, cx)),
            focus: self.stage.chrome.sidebar.focus.clone(),
            key_context: super::find::SIDEBAR_CONTEXT,
            instead: self.sidebar_workflows(),
            banner: self.sidebar_notices(cx),
            footer: footer::footer(self.sidebar_footer(unsaved, cx), &self.footer_asks(cx), cx)
                .into_any_element(),
        };
        let locked = self.state.lock_reason().is_some();
        let threads = list::Threads {
            list: &self.stage.chrome.sidebar.list,
            search: &self.stage.chrome.sidebar.search,
            connected: self.backend().is_some(),
            locked,
            reads: Self::list_reads(cx),
            asks: self.list_asks(cx),
        };
        let sidebar = list::sidebar(threads, frame, cx);
        if locked {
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
        if self.state.sidebar_hidden()
            && self.stage.chrome.sidebar.focus.contains_focused(window, cx)
        {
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
        let dragging = self.stage.chrome.sidebar.dragged_width.is_some();
        let reset = |this: &mut Self, cx: &mut Context<Self>| {
            this.stage.chrome.sidebar.dragged_width = None;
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

/// What the user asks for in the footer.
impl Workspace {
    fn footer_asks(&self, cx: &Context<Self>) -> Sends<footer::Ask<ServerKey>> {
        self.sending(|ask| ask, Self::answer_footer, cx)
    }

    fn answer_footer(
        &mut self,
        ask: footer::Ask<ServerKey>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use footer::Ask;
        match ask {
            Ask::Open(page) => self.open_page(page, window, cx),
            Ask::GoBack => self.go_back(window, cx),
            Ask::AddServer => tern_connections_view::connect::add_server(self, window, cx),
            Ask::RemoveServer { server, name } => self.ask_remove_server(server, name, window, cx),
            Ask::Undo => self.take(Input::Undo(Timestamp::now()), cx),
            Ask::DismissNotice => self.dismiss_notice(cx),
            Ask::DismissError => self.dismiss_error(cx),
            Ask::ChangeFolder => {
                let failure = self.state.failure();
                let project = failure.and_then(|failure| failure.without_folder.clone());
                if let Some(project) = project {
                    self.change_project_folder(project, window, cx);
                }
            }
        }
    }

    pub(super) fn open_page(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        match page {
            Page::Settings => self.open_settings(window, cx),
            Page::PullRequests => self.toggle_listing(ListingKind::Pulls, window, cx),
            Page::Issues => self.toggle_listing(ListingKind::Issues, window, cx),
            Page::Usage => self.toggle_usage(window, cx),
            Page::Archive => self.toggle_archive(window, cx),
        }
    }

    pub(super) fn go_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.is_open(Layer::Archive) {
            self.close_archive(window, cx);
        } else if self.state.is_open(Layer::Workflows) {
            self.close_workflows(window, cx);
        } else {
            self.close_listing(window, cx);
        }
    }

    pub(super) fn dismiss_notice(&mut self, cx: &mut Context<Self>) {
        self.take(Input::Notice(None), cx);
        self.take(Input::LeftUnsaved(LeftUnsavedChange::PutAway), cx);
    }

    pub(super) fn dismiss_error(&mut self, cx: &mut Context<Self>) {
        self.forget_failure(cx);
        cx.notify();
    }

    /// Asks before the server is forgotten, which goes by `name`.
    fn ask_remove_server(
        &mut self,
        server: ServerKey,
        name: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        #[expect(clippy::disallowed_methods, reason = "not moved to tern-state yet")]
        remove_server_dialog(server, name, cx.weak_entity(), window, cx);
    }
}

#[cfg(test)]
mod tests;
