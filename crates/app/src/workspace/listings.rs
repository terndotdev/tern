//! The workspace's Pull Requests and Issues pages, which show in place of
//! the conversation as the archive does, from the sidebar's footer, the Go
//! menu and the command palette.

use tern_listings::opening;
use tern_listings_view::host::{Host, LinkClick, ListProject, open_link_in_system};
use tern_listings_view::issues_page::IssuesPage;
use tern_listings_view::pulls_page::PullRequestsPage;
use tern_preview::links::OpenLinksWith;

use super::*;

/// The page on screen in place of the conversation.
pub(super) enum Listing {
    Pulls(Entity<PullRequestsPage>),
    Issues(Entity<IssuesPage>),
}

/// Which page to open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ListingKind {
    Pulls,
    Issues,
}

impl Listing {
    pub(super) fn kind(&self) -> ListingKind {
        match self {
            Self::Pulls(_) => ListingKind::Pulls,
            Self::Issues(_) => ListingKind::Issues,
        }
    }

    pub(super) fn focus(&self, window: &mut Window, cx: &mut App) {
        match self {
            Self::Pulls(page) => page.read(cx).focus_handle().clone().focus(window, cx),
            Self::Issues(page) => page.focus_handle(cx).focus(window, cx),
        }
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
        self.refresh_worktree_branches(None, Reread::Stale);
        if let Some(listing) = self
            .listing
            .as_ref()
            .filter(|listing| listing.kind() == kind)
        {
            listing.refresh(cx);
            return;
        }
        // The page takes the archive's or the other page's place, and going
        // back goes where that would have.
        if self.archive.take().is_some() {
            self.focus_before_listing = self.focus_before_archive.take();
        } else if self.listing.take().is_none() {
            self.focus_before_listing = window.focused(cx);
        }
        self.reset_listing_panel();
        self.error = None;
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
        self.listing = Some(page);
        cx.notify();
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
            self.draft.as_ref(),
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
        if self.listing.take().is_none() {
            return;
        }
        self.reset_listing_panel();
        match self.focus_before_listing.take() {
            Some(before) => before.focus(window, cx),
            None => self.focus_handle.focus(window, cx),
        }
        cx.notify();
    }

    /// Whether `kind`'s page shows.
    pub(super) fn listing_shows(&self, kind: ListingKind) -> bool {
        self.listing.as_ref().map(Listing::kind) == Some(kind)
    }

    pub(super) fn notify_listing_branches(&self, cx: &mut App) {
        match &self.listing {
            Some(Listing::Pulls(page)) => page.update(cx, |_, cx| cx.notify()),
            Some(Listing::Issues(page)) => page.update(cx, |_, cx| cx.notify()),
            None => {}
        }
    }

    pub(super) fn reset_listing_panel(&mut self) {
        self.listing_panel_open = false;
        self.listing_link_menu = None;
    }

    pub(super) fn listing_panel_shown(&self) -> bool {
        self.listing_panel_open && self.panel.tabs.is_shown() && !self.panel.tabs.is_empty()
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
            self.listing_panel_open = true;
            self.open_in_preview(target, window, cx);
        } else {
            cx.open_url(href);
        }
    }

    fn show_listing_link_menu(
        &mut self,
        href: String,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let in_tern = OpenLinksWith::Tern
            .tab_for(&href, tern_preview_view::host::SUPPORTED)
            .is_some();
        let workspace = cx.weak_entity();
        let menu = PopupMenu::build(window, cx, move |mut menu, _, cx| {
            let text = conversation_text(cx);
            for (choice, label) in [
                (OpenLinksWith::Tern, text.link_open_in_tern),
                (OpenLinksWith::Browser, text.link_open_in_browser),
            ] {
                if choice == OpenLinksWith::Tern && !in_tern {
                    continue;
                }
                let (workspace, href) = (workspace.clone(), href.clone());
                menu = menu.item(PopupMenuItem::new(label).on_click(move |_, window, cx| {
                    let _ = workspace.update(cx, |this, cx| {
                        this.open_listing_link(&href, choice, false, window, cx);
                    });
                }));
            }
            menu
        });
        menu.focus_handle(cx).focus(window, cx);
        let dismissed = cx.subscribe(&menu, |this, _, _: &DismissEvent, cx| {
            this.listing_link_menu = None;
            cx.notify();
        });
        self.listing_link_menu = Some((menu, position, dismissed));
        cx.notify();
    }

    pub(super) fn render_listing_link_menu(&self) -> Option<impl IntoElement + use<>> {
        let (menu, position, _) = self.listing_link_menu.as_ref()?;
        Some(deferred(
            anchored()
                .position(*position)
                .snap_to_window_with_margin(px(8.))
                .child(menu.clone()),
        ))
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
        if self.draft.as_ref() != Some(&project) {
            self.error = Some(tern_listings_view::text::t(cx).project_gone.into());
            cx.notify();
            return;
        }
        self.thread_view
            .update(cx, |view, cx| view.fill_draft(prompt, window, cx));
        cx.notify();
    }

    fn list_projects(&self) -> Vec<ListProject> {
        self.shell()
            .projects
            .iter()
            .filter(|project| project.archived_at.is_none())
            .map(|project| ListProject {
                id: project.id.clone(),
                title: project.title.clone(),
            })
            .collect()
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
            if workspace.status() != Some(&ConnectionStatus::Connected) {
                return None;
            }
            workspace.backend().cloned()
        },
        projects: |cx| workspace(cx).map_or_else(Vec::new, |w| w.read(cx).list_projects()),
        threads: |cx| {
            workspace(cx).map_or_else(Vec::new, |w| w.read(cx).threads_with_current_branches())
        },
        open_thread: |thread, window, cx| {
            if let Some(workspace) = workspace(cx) {
                workspace.update(cx, |workspace, cx| {
                    workspace.leave_page();
                    workspace.focus_handle.focus(window, cx);
                    workspace.select(Some(thread), cx);
                    cx.notify();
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
                    workspace.show_listing_link_menu(href.to_owned(), position, window, cx);
                }
            });
        },
        // Web images, read by tern as a Markdown file's preview reads them.
        // A body's relative address names no file here.
        image: |src| tern_conversation_view::images::markdown_image(src, None, false),
        fake: false,
    });
}
