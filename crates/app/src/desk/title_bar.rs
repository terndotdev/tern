//! What the window's top bar shows of the workspace, which
//! [`tern_panel_view::top_bar`] draws, and what its buttons do.

use std::rc::Rc;

use tern_core::panel::{PanelTab, ToolTab};
use tern_panel_view::placement::{Dock, Surface};
use tern_panel_view::top_bar::{
    self, MayClose, Panel, PanelTabs, Place, Project, Tool, Tools, TopBar,
};
use tern_sidebar::badge::Badge;
use tern_sidebar_view::card::project_badge;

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
        if self.state.is_open(Layer::Settings) {
            return top_bar::over_page(px(SETTINGS_COLUMN), menu, Self::closes(cx), cx);
        }
        let page_shows = self.page_shows() && self.state.lock_reason().is_none();
        let shown = TopBar {
            menu,
            sidebar: top_bar::Sidebar {
                width: (!self.state.sidebar_hidden()).then(|| px(self.sidebar_width(window, cx))),
                toggle: sidebar_text(cx).toggle_sidebar,
                // They are over the sidebar, and go with it.
                tabs: match self.state.sidebar_hidden() {
                    true => None,
                    false => self.render_sidebar_tabs(cx),
                },
            },
            place: self.title_bar_place(cx),
            panel: {
                let tabs = tabs_width.map(|width| PanelTabs {
                    width,
                    strip: self.tab_strip(cx),
                    // As the tools, they are not there over a page.
                    layout_buttons: (!page_shows).then(|| self.layout_buttons(Surface::Tools, cx)),
                });
                self.title_bar_panel(tabs, cx)
            },
            locked: self.state.lock_reason().is_some(),
            // They are of the thread that a page has the place of.
            tools: (!page_shows).then(|| Tools {
                thread_panel: self.render_thread_panel_button(cx),
                terminal: Tool {
                    tooltip: tern_terminal_view::text::t(cx).terminal,
                    action: Box::new(ToggleTerminal),
                    open: self.state.lock_reason().is_none() && self.drawer_is_open(),
                    disabled: self.state.draft().is_some() || self.thread_folder().is_none(),
                },
                changes: Tool {
                    tooltip: git_text(cx).changes,
                    action: Box::new(ToggleChanges),
                    open: self.state.lock_reason().is_none()
                        && (self.panel().tabs()).is_active(&PanelTab::Tool(ToolTab::Changes)),
                    disabled: false,
                },
            }),
            may_close: Self::closes(cx),
            asks: self.top_bar_asks(cx),
        };
        top_bar::top_bar(shown, window, cx)
    }

    /// What the button that closes the window asks first.
    fn closes(cx: &Context<Self>) -> MayClose {
        #[expect(
            clippy::disallowed_methods,
            reason = "the button is pressed outside the update of the window"
        )]
        let this = cx.weak_entity();
        Rc::new(move |cx| {
            let closes = this.update(cx, |this, cx| this.may_close(cx));
            closes.unwrap_or(true)
        })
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
                    controls: project.is_some().then(|| self.render_settings(cx)),
                    project,
                    mark: None,
                }
            }
            (None, Some(thread)) => Place {
                project: project(&thread.project_id, cx),
                title: Some(workflows::shown_title(thread, cx)),
                mark: self.render_pull_request_mark(cx),
                controls: Some(self.render_settings(cx)),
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

    pub(super) fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        self.hide_sidebar(!self.state.sidebar_hidden(), cx);
    }

    /// The buttons name no thread, so they do what the shortcuts of the same name do, on
    /// what is on screen by then.
    fn top_bar_asks(&self, cx: &Context<Self>) -> top_bar::Asks {
        top_bar::Asks::new(
            self.sending(
                |toggle: top_bar::ToggleSidebar| toggle,
                |this, _, _, cx| this.toggle_sidebar(cx),
                cx,
            ),
            self.sending(
                |toggle: top_bar::ToggleTerminal| toggle,
                |this, _, window, cx| this.toggle_terminal(window, cx),
                cx,
            ),
            self.sending(
                |toggle: top_bar::ToggleChanges| toggle,
                |this, _, _, cx| this.toggle_changes(cx),
                cx,
            ),
            self.sending(
                |toggle: top_bar::TogglePanel| toggle,
                |this, _, window, cx| this.toggle_right_panel(window, cx),
                cx,
            ),
        )
    }

    fn title_bar_panel(&self, tabs: Option<PanelTabs>, cx: &App) -> Panel {
        let page = self.open_workflows_page().map(|page| page.read(cx));
        let listing = self.state.listing().is_some();
        let (dock, open) = if self.state.lock_reason().is_some() {
            (prefs::get(cx).panels.tools.dock, false)
        } else if listing {
            (Dock::Right, self.listing_panel_shown())
        } else if let Some(page) = page {
            (Dock::Right, page.shows_inspector())
        } else {
            (
                prefs::get(cx).panels.tools.dock,
                self.panel().tabs().is_shown(),
            )
        };
        Panel {
            tabs,
            at_bottom: dock == Dock::Bottom,
            open,
            disabled: match page {
                Some(page) => !page.has_inspector(),
                None => listing && self.panel().tabs().is_empty(),
            },
        }
    }
}

#[cfg(test)]
mod tests;
