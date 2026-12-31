//! What the window's top bar shows of the workspace, which
//! [`tern_panel_view::top_bar`] draws, and what its buttons do.

use tern_panel_view::placement::Dock;
use tern_panel_view::top_bar::{self, Panel, Place, Project, Terminal, Tools, TopBar};
use tern_sidebar_view::card::{Badge, project_badge};

use super::*;

/// How wide the settings page's own column is, below the bar's left part.
const SETTINGS_COLUMN: f32 = 280.;

impl Workspace {
    /// The window's top bar, with the panel's tabs in its part over the
    /// panel, `tabs_width` wide, when they show there.
    pub(super) fn render_title_bar(
        &self,
        tabs_width: Option<Pixels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // GPUI stores the menus on Linux and Windows but only macOS draws them.
        let menu =
            cfg!(any(target_os = "linux", windows)).then(|| self.render_app_menu(window, cx));
        if self.settings.is_some() {
            return top_bar::over_page::<Self>(px(SETTINGS_COLUMN), menu, cx);
        }
        let page_shows =
            self.archive.is_some() || self.listing.is_some() || self.workflows.is_some();
        let shown = TopBar {
            menu,
            sidebar: top_bar::Sidebar {
                width: (!self.sidebar_hidden).then(|| px(self.sidebar_width(window, cx))),
                toggle: sidebar_text(cx).toggle_sidebar,
                // They are over the sidebar, and go with it.
                tabs: match self.sidebar_hidden {
                    true => None,
                    false => self.render_sidebar_tabs(cx),
                },
            },
            place: self.title_bar_place(cx),
            panel: self.title_bar_panel(tabs_width, cx),
            locked: self.node_lock.is_some(),
            // They are of the thread that a page has the place of.
            tools: (!page_shows).then(|| Tools {
                thread_panel: self.render_thread_panel_button(cx),
                terminal: Terminal {
                    tooltip: tern_terminal_view::text::t(cx).terminal,
                    open: self.node_lock.is_none() && self.drawer_is_open(),
                    disabled: self.state.draft().is_some() || self.thread_folder().is_none(),
                },
                changes: git_text(cx).changes,
            }),
        };
        top_bar::top_bar(self, shown, window, cx)
    }

    /// The new thread or thread on screen, or the subagent opened without its
    /// thread in the list. A page has its place, and says itself what it shows.
    fn title_bar_place(&self, cx: &mut Context<Self>) -> Place {
        if self.page_shows() {
            return Place::default();
        }
        let project = |id: &ProjectId, cx: &App| {
            let projects = &self.shell().projects;
            let project = projects.iter().find(|project| &project.id == id)?;
            Some(Project {
                name: project.title.clone().into(),
                badge: project_badge(Badge::of(project, self.is_no_project_here(project)), cx),
            })
        };
        match (self.state.draft(), self.selected_thread()) {
            (Some(draft), _) => {
                let project = project(draft, cx);
                Place {
                    title: Some(t(cx).new_thread.into()),
                    controls: project.is_some().then(|| {
                        self.render_settings(Target::Draft(draft.clone()), cx)
                            .into_any_element()
                    }),
                    project,
                    mark: None,
                }
            }
            (None, Some(thread)) => Place {
                project: project(&thread.project_id, cx),
                title: Some(workflows::shown_title(thread, cx)),
                mark: self.render_pull_request_mark(cx),
                controls: Some(
                    self.render_settings(Target::Thread(thread.id.clone()), cx)
                        .into_any_element(),
                ),
            },
            (None, None) => Place {
                title: self
                    .state
                    .unlisted_title()
                    .map(|title| title.to_owned().into()),
                mark: self.render_pull_request_mark(cx),
                ..Place::default()
            },
        }
    }

    fn title_bar_panel(&self, tabs_width: Option<Pixels>, cx: &App) -> Panel {
        let page = self.workflows.as_ref().map(|page| page.read(cx));
        let listing = self.listing.is_some();
        let (dock, open) = if self.node_lock.is_some() {
            (prefs::get(cx).panels.tools.dock, false)
        } else if listing {
            (Dock::Right, self.listing_panel_shown())
        } else if let Some(page) = page {
            (Dock::Right, page.shows_inspector())
        } else {
            (prefs::get(cx).panels.tools.dock, self.panel.tabs.is_shown())
        };
        Panel {
            tabs_width,
            at_bottom: dock == Dock::Bottom,
            open,
            disabled: match page {
                Some(page) => !page.has_inspector(),
                None => listing && self.panel.tabs.is_empty(),
            },
        }
    }
}

impl top_bar::Host for Workspace {
    fn terminal_action() -> Box<dyn Action> {
        Box::new(ToggleTerminal)
    }

    fn changes_action() -> Box<dyn Action> {
        Box::new(ToggleChanges)
    }

    fn may_close(cx: &mut App) -> bool {
        close_when_saved(cx)
    }

    fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        self.sidebar_hidden = !self.sidebar_hidden;
        cx.notify();
    }

    fn toggle_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        Workspace::toggle_terminal(self, window, cx);
    }

    fn toggle_changes(&mut self, cx: &mut Context<Self>) {
        Workspace::toggle_changes(self, cx);
    }

    fn toggle_right_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        Workspace::toggle_right_panel(self, window, cx);
    }
}

#[cfg(test)]
mod tests;
