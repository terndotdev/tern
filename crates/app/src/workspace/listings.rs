//! The workspace's Pull Requests and Issues pages, which show in place of
//! the conversation as the archive does, from the sidebar's footer, the Go
//! menu and the command palette.

use std::collections::HashSet;

use tern_core::Unique;
use tern_listings::opening;
use tern_listings_view::host::{Host, LinkClick, ListProject, open_link_in_system};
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
            if let Some(listing) = self.stage.pages.listing() {
                listing.refresh(cx);
            }
            return;
        };
        let project = self.opening_project(cx);
        let page = match kind {
            ListingKind::Pulls => {
                Listing::Pulls(cx.new(|cx| PullRequestsPage::new(project, window, cx)))
            }
            ListingKind::Issues => {
                Listing::Issues(cx.new(|cx| IssuesPage::new(project, window, cx)))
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

    /// Opens a page, or goes back from it to the view it replaced.
    pub(super) fn toggle_listing(
        &mut self,
        kind: ListingKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.listing_shows(kind) {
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

    /// Whether `kind`'s page shows.
    pub(super) fn listing_shows(&self, kind: ListingKind) -> bool {
        self.state.listing() == Some(kind)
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
        self.stage
            .conversations
            .main
            .update(cx, |view, cx| view.fill_draft(prompt, window, cx));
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

fn workspace(cx: &App) -> Option<Entity<Workspace>> {
    cx.try_global::<Links>()
        .and_then(|Links(workspace)| workspace.upgrade())
}

/// Lets the pages reach the active server, its projects and threads.
pub fn install_listings(cx: &mut App) {
    cx.set_global(Host {
        backend: |cx| {
            let workspace = workspace(cx)?;
            let workspace = workspace.read(cx);
            if !workspace.is_connected() {
                return None;
            }
            workspace.backend().cloned()
        },
        projects: |cx| workspace(cx).map_or_else(Vec::new, |w| w.read(cx).list_projects()),
        threads: |cx| {
            let threads = workspace(cx).map(|w| w.read(cx).threads_with_current_branches());
            let mut threads = threads.unwrap_or_default();
            for thread in &mut threads {
                thread.title = workflows::shown_title(thread, cx).into();
            }
            threads
        },
        step_threads: |cx| {
            let workspace = workspace(cx);
            let workspace = workspace.as_ref().map(|workspace| workspace.read(cx));
            let of =
                workspace.and_then(|workspace| Some((workspace, workspace.state.workflows()?)));
            of.map_or_else(HashSet::new, |(workspace, workflows)| {
                current_threads(workflows, &workspace.shell().threads)
            })
        },
        open_thread: |thread, window, cx| {
            if let Some(workspace) = workspace(cx) {
                workspace.update(cx, |workspace, cx| {
                    workspace.stage.chrome.focus_handle.focus(window, cx);
                    workspace.select(Some(thread), cx);
                });
            }
        },
        start_thread: |project, prompt, window, cx| {
            if let Some(workspace) = workspace(cx) {
                workspace.update(cx, |workspace, cx| {
                    workspace.start_listed_thread(project, prompt, window, cx)
                });
            }
        },
        back: |window, cx| {
            if let Some(workspace) = workspace(cx) {
                workspace.update(cx, |workspace, cx| workspace.close_listing(window, cx));
            }
        },
        open_link: |href, click, window, cx| {
            let Some(workspace) = workspace(cx) else {
                open_link_in_system(href, click, window, cx);
                return;
            };
            workspace.update(cx, |workspace, cx| match click {
                LinkClick::Open { other_way } => {
                    let choice = prefs::get(cx).open_links_with;
                    workspace.open_listing_link(href, choice, other_way, window, cx);
                }
                LinkClick::Menu(position) => {
                    workspace.open_link_menu(href, position, window, cx);
                }
            });
        },
        // Web images, read by tern as a Markdown file's preview reads them.
        // A body's relative address names no file here.
        image: |src| tern_conversation_view::images::markdown_image(src, None, false),
        fake: false,
    });
}
