//! The workspace's Pull Requests and Issues pages, which show in place of
//! the conversation as the archive does, from the sidebar's footer, the Go
//! menu and the command palette.

use std::collections::HashSet;

use tern_core::Unique;
use tern_listings::opening;
use tern_listings_view::content::{Ask, Content, LinkClick, ListProject, OfServer};
use tern_listings_view::issues_page::IssuesPage;
use tern_listings_view::link_menu::{self, LinkMenu, OpenIn, OpenLink};
use tern_listings_view::pulls_page::PullRequestsPage;
use tern_preview::links::OpenLinksWith;
use tern_scheduled::workflows::sidebar::current_threads;

use super::*;

/// The page on screen in place of the conversation.
pub(super) enum Listing {
    Pulls(Entity<PullRequestsPage>),
    Issues(Entity<IssuesPage>),
}

impl Listing {
    pub(super) fn focus_handle(&self, cx: &App) -> FocusHandle {
        match self {
            Self::Pulls(page) => page.read(cx).focus_handle().clone(),
            Self::Issues(page) => page.focus_handle(cx),
        }
    }

    pub(super) fn focus(&self, window: &mut Window, cx: &mut App) {
        self.focus_handle(cx).focus(window, cx);
    }

    pub(super) fn focus_search(&self, window: &mut Window, cx: &mut App) {
        match self {
            Self::Pulls(page) => page.update(cx, |page, cx| page.focus_search(window, cx)),
            Self::Issues(page) => page.update(cx, |page, cx| page.focus_search(window, cx)),
        }
    }

    pub(super) fn refresh(&self, cx: &mut App) {
        match self {
            Self::Pulls(page) => page.update(cx, |page, cx| page.refresh(cx)),
            Self::Issues(page) => page.update(cx, |page, cx| page.refresh(cx)),
        }
    }
}

impl Workspace {
    /// Shows a page in place of the conversation and its panel, or reads it
    /// again when it already shows.
    pub(super) fn open_listing(
        &mut self,
        kind: ListingKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.refresh_worktree_branches(Reread::Stale, cx);
        let Some(id) = self.open_layer(Layer::Listing(kind), window, cx) else {
            self.surround_listing(cx);
            if let Some(listing) = self.stage.pages.listing() {
                listing.refresh(cx);
            }
            return;
        };
        let project = self.opening_project(cx);
        self.show_listed(cx);
        let content = self.stage.pages.listing_content.clone();
        let page = match kind {
            ListingKind::Pulls => {
                Listing::Pulls(cx.new(|cx| PullRequestsPage::new(content, project, window, cx)))
            }
            ListingKind::Issues => {
                Listing::Issues(cx.new(|cx| IssuesPage::new(content, project, window, cx)))
            }
        };
        page.focus(window, cx);
        self.stage.pages.insert(id, PageView::Listing(page));
    }

    /// The project a page opens on, as the setting picks it: the open
    /// thread's, else the one a new thread would start in, else the first,
    /// or every project.
    fn opening_project(&self, cx: &App) -> Option<ProjectId> {
        let listed: Vec<ProjectId> = self
            .list_projects()
            .into_iter()
            .map(|project| project.id)
            .collect();
        opening::project(
            prefs::get(cx).listings_open_on,
            self.selected_thread().map(|thread| &thread.project_id),
            self.state.draft(),
            &listed,
        )
    }

    /// Opens a page, or goes back from it to the view it replaced. One that the usage covers
    /// comes to show instead.
    pub(super) fn toggle_listing(
        &mut self,
        kind: ListingKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let layer = Layer::Listing(kind);
        if self.state.is_open(layer) && !self.state.usage_makes_way(layer) {
            self.close_listing(window, cx);
        } else {
            self.open_listing(kind, window, cx);
        }
    }

    /// Goes back from a page to the view it replaced.
    pub(super) fn close_listing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(kind) = self.state.listing() {
            self.close_layer(Layer::Listing(kind), window, cx);
        }
    }

    pub(super) fn notify_listing_branches(&self, cx: &mut App) {
        match self.stage.pages.listing() {
            Some(Listing::Pulls(page)) => page.update(cx, |_, cx| cx.notify()),
            Some(Listing::Issues(page)) => page.update(cx, |_, cx| cx.notify()),
            None => {}
        }
    }

    pub(super) fn listing_panel_shown(&self) -> bool {
        self.state.listing_panel_open()
            && self.panel().tabs().is_shown()
            && !self.panel().tabs().is_empty()
    }

    fn open_listing_link(
        &mut self,
        href: &str,
        choice: OpenLinksWith,
        other_way: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(target) =
            choice.tab_for_click(href, other_way, tern_preview_view::host::SUPPORTED)
        {
            self.change_pages(PageChange::ListingPanel(true), cx);
            self.open_in_preview(target, window, cx);
        } else {
            cx.open_url(href);
        }
    }

    pub(super) fn render_listing(listing: &Listing) -> AnyElement {
        match listing {
            Listing::Pulls(page) => page.clone().into_any_element(),
            Listing::Issues(page) => page.clone().into_any_element(),
        }
    }

    /// Leaves a page for a new thread in `project`, its composer holding
    /// `prompt`. A project that left the shell opens no thread, and the page
    /// stays with a line under the sidebar that says so.
    fn start_listed_thread(
        &mut self,
        project: ProjectId,
        prompt: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The new thread takes the page's place.
        self.new_thread(project.clone(), cx);
        if self.state.draft() != Some(&project) {
            self.fail(tern_listings_view::text::t(cx).project_gone, cx);
            cx.notify();
            return;
        }
        self.composer(Pane::Main, cx)
            .update(cx, |composer, cx| composer.fill(&prompt, window, cx));
        cx.notify();
    }

    fn list_projects(&self) -> Vec<ListProject> {
        self.shell()
            .projects
            .iter()
            .filter(|project| project.archived_at.is_none())
            // It has no repository to list anything of.
            .filter(|project| !self.is_no_project_here(project))
            .map(|project| ListProject {
                id: project.id.clone(),
                title: project.title.clone(),
            })
            .collect()
    }
}

impl Workspace {
    /// Shows the menu of the link to `href` on the listing, at `position`.
    pub(super) fn open_link_menu(
        &mut self,
        href: &str,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(kind) = self.state.listing() else {
            return;
        };
        let layer = Layer::Listing(kind);
        let Some(id) = self.state.layer_id(layer) else {
            return;
        };
        let in_tern = OpenLinksWith::Tern
            .tab_for(href, tern_preview_view::host::SUPPORTED)
            .is_some();
        let number = Unique::fresh();
        let asks = link_menu::Asks::new(
            self.of_layer(
                layer,
                id,
                |this, OpenLink { href, place }, window, cx| {
                    let choice = match place {
                        OpenIn::Tern => OpenLinksWith::Tern,
                        OpenIn::Browser => OpenLinksWith::Browser,
                    };
                    this.open_listing_link(&href, choice, false, window, cx);
                },
                cx,
            ),
            self.sending(
                move |link_menu::Closed| number,
                |this, number, _, cx| {
                    // Another can have opened in its place.
                    let menu = &mut this.stage.pages.link_menu;
                    menu.take_if(|(open, _)| *open == number);
                    cx.notify();
                },
                cx,
            ),
        );
        let menu = LinkMenu::new(href.to_owned(), in_tern, position, asks, window, cx);
        self.stage.pages.link_menu = Some((number, menu));
        cx.notify();
    }

    pub(super) fn render_link_menu(&self) -> Option<impl IntoElement + use<>> {
        let (_, menu) = self.stage.pages.link_menu.as_ref()?;
        Some(menu.render())
    }
}

/// What the user asks on the pages, and how these draw an image.
pub(super) fn content(door: &Door, cx: &Context<Workspace>) -> Content {
    let asks = door.sending(|ask| ask, Workspace::on_listing, cx);
    // Web images, read by tern as a Markdown file's preview reads them.
    // A body's relative address names no file here.
    Content::new(asks, |src| {
        tern_conversation_view::images::markdown_image(src, None, false)
    })
}

impl Workspace {
    /// Gives the open page what it goes by of the window, before that is drawn or the page
    /// reads its list.
    pub(super) fn surround_listing(&self, cx: &mut Context<Self>) {
        if self.stage.pages.listing().is_some() {
            self.show_listed(cx);
        }
    }

    fn show_listed(&self, cx: &mut Context<Self>) {
        let backend = self.backend().filter(|_| self.is_connected());
        let server = OfServer {
            backend: backend.cloned(),
            projects: self.list_projects(),
            threads: self.listed_threads(cx),
            steps: self.listed_steps(),
        };
        let content = &self.stage.pages.listing_content;
        content.update(cx, |content, _| content.show_server(server));
    }

    /// The threads of the active server, by the titles that they show.
    pub(super) fn listed_threads(&self, cx: &App) -> Vec<ThreadShell> {
        let mut threads = self.threads_with_current_branches();
        for thread in &mut threads {
            thread.title = workflows::shown_title(thread, cx).into();
        }
        threads
    }

    /// Those of the workflow runs that go on.
    pub(super) fn listed_steps(&self) -> HashSet<ThreadId> {
        let workflows = self.state.workflows();
        workflows.map_or_else(HashSet::new, |workflows| {
            current_threads(workflows, &self.shell().threads)
        })
    }

    fn on_listing(&mut self, ask: Ask, window: &mut Window, cx: &mut Context<Self>) {
        match ask {
            Ask::OpenThread(thread) => {
                self.stage.chrome.focus_handle.focus(window, cx);
                self.select(Some(thread), cx);
            }
            Ask::StartThread(project, prompt) => {
                self.start_listed_thread(project, prompt, window, cx);
            }
            Ask::Back => self.close_listing(window, cx),
            Ask::OpenLink(href, LinkClick::Open { other_way }) => {
                let choice = prefs::get(cx).open_links_with;
                self.open_listing_link(&href, choice, other_way, window, cx);
            }
            Ask::OpenLink(href, LinkClick::Menu(position)) => {
                self.open_link_menu(&href, position, window, cx);
            }
        }
    }
}
