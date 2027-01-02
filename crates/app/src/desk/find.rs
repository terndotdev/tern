//! Where Find goes: the focused surface takes it within the visible
//! workspace. Replacing pages supply their own fallback, and modal
//! overlays keep it away from everything underneath.

use super::*;

/// The key context of the sidebar.
pub(crate) const SIDEBAR_CONTEXT: &str = "Sidebar";

/// A surface that Cmd-F finds in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FindSurface {
    Conversation,
    Sidebar,
    Settings,
    Listing(ListingKind),
    Workflows,
    File,
    Changes,
    ProjectSearch,
    /// A panel that finds on its own key handling.
    Panel,
    /// An overlay or another surface that leaves the workspace Find unused.
    Blocked,
}

/// Find follows the innermost recognized context when the conversation
/// shows. A Pull Request tab can use that conversation, while the Pull
/// requests and Issues pages replace it and route from the visible page.
/// Menus and pickers keep their focus and handle their own input. GPUI
/// gives the trigger and the open popover content separate contexts.
const FIND_CONTEXTS: &[(&str, FindSurface)] = &[
    (tern_terminal_view::CONTEXT, FindSurface::Panel),
    (tern_terminal_view::FIND_CONTEXT, FindSurface::Panel),
    (tern_explorer_view::panel::CONTEXT, FindSurface::Panel),
    (tern_preview_view::panel::CONTEXT, FindSurface::Panel),
    (crate::settings_page::CONTEXT, FindSurface::Settings),
    (SIDEBAR_CONTEXT, FindSurface::Sidebar),
    // Its list has it too while that is in the sidebar.
    (
        tern_scheduled_view::workflows::CONTEXT,
        FindSurface::Workflows,
    ),
    (
        tern_conversation_view::file_panel::CONTEXT,
        FindSurface::File,
    ),
    (tern_git_view::changes_panel::CONTEXT, FindSurface::Changes),
    (
        tern_git_view::pull_request_panel::CONTEXT,
        FindSurface::Conversation,
    ),
    (
        tern_search_view::search_panel::CONTEXT,
        FindSurface::ProjectSearch,
    ),
    (CONTEXT, FindSurface::Conversation),
    ("PopupMenu", FindSurface::Blocked),
    ("PopoverContent", FindSurface::Blocked),
    ("Dialog", FindSurface::Blocked),
    ("Sheet", FindSurface::Blocked),
    (launcher::CONTEXT, FindSurface::Blocked),
    (
        tern_providers_view::model_picker::CONTEXT,
        FindSurface::Blocked,
    ),
    (
        tern_search_view::palette::FILE_PICKER_CONTEXT,
        FindSurface::Blocked,
    ),
];

enum FindCover {
    Modal,
    Settings,
    /// The archive, which has nothing to find in.
    Archive,
    Workflows,
    Listing(ListingKind),
    MaximizedDock,
}

/// Resolves Find from the visible cover and the focused contexts, outermost
/// first. The pages leave the sidebar on screen.
fn find_surface(
    stack: impl IntoIterator<Item = Option<FindSurface>>,
    cover: Option<FindCover>,
) -> FindSurface {
    let focused = stack
        .into_iter()
        .flatten()
        .last()
        .unwrap_or(FindSurface::Conversation);
    match cover {
        Some(FindCover::Modal) => FindSurface::Blocked,
        _ if focused == FindSurface::Blocked => FindSurface::Blocked,
        Some(FindCover::Settings) => FindSurface::Settings,
        Some(FindCover::Archive | FindCover::Workflows | FindCover::Listing(_))
            if focused == FindSurface::Sidebar =>
        {
            FindSurface::Sidebar
        }
        Some(FindCover::Archive) => FindSurface::Blocked,
        Some(FindCover::Workflows) => FindSurface::Workflows,
        Some(FindCover::Listing(kind)) => FindSurface::Listing(kind),
        Some(FindCover::MaximizedDock) if focused == FindSurface::Conversation => {
            FindSurface::Blocked
        }
        _ => focused,
    }
}

impl Workspace {
    fn find_cover(&self, window: &mut Window, cx: &mut App) -> Option<FindCover> {
        if self.state.is_open(Layer::Usage)
            || window.has_active_dialog(cx)
            || window.has_active_sheet(cx)
            || window.has_active_prompt()
        {
            Some(FindCover::Modal)
        } else if self.state.is_open(Layer::Settings) {
            Some(FindCover::Settings)
        } else if self.state.is_open(Layer::Archive) {
            Some(FindCover::Archive)
        } else if self.state.is_open(Layer::Workflows) {
            Some(FindCover::Workflows)
        } else if let Some(kind) = self.state.listing() {
            Some(FindCover::Listing(kind))
        } else if self.dock_hides_conversation(cx) {
            Some(FindCover::MaximizedDock)
        } else {
            None
        }
    }

    /// Supplies a fallback for pages with search when the focus path no
    /// longer reaches the workspace. A panel can also move focus to a
    /// control that has yet to draw while it handles its own Find key.
    pub(crate) fn find_on_open_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let searches = |(layer, _)| !matches!(layer, Layer::Archive | Layer::Usage);
        if self.state.layers().any(searches) {
            self.find_in_thread(window, cx);
        }
    }

    /// Finds where the user is, as Cmd-F does.
    pub(super) fn find_in_thread(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let cover = self.find_cover(window, cx);
        let contexts = window.context_stack().into_iter().map(|context| {
            FIND_CONTEXTS
                .iter()
                .find(|(name, _)| context.contains(name))
                .map(|(_, surface)| *surface)
        });
        match find_surface(contexts, cover) {
            FindSurface::Blocked => {}
            FindSurface::Panel => cx.propagate(),
            FindSurface::Settings => {
                if let Some(page) = self.stage.pages.settings() {
                    page.update(cx, |page, cx| page.focus_search(window, cx));
                }
            }
            FindSurface::Listing(_) => {
                if let Some(listing) = self.stage.pages.listing() {
                    listing.focus_search(window, cx);
                }
            }
            // The sidebar searches what it lists.
            FindSurface::Sidebar if self.state.lists_workflows() => {
                self.focus_workflow_search(window, cx);
            }
            FindSurface::Sidebar => self.focus_thread_search(window, cx),
            FindSurface::Workflows => self.focus_workflow_search(window, cx),
            // A surface with nothing to find in leaves the key unused rather
            // than finding in the conversation behind it.
            FindSurface::File => {
                if let Some(file) = self.active_file() {
                    file.open_find(window, cx);
                }
            }
            FindSurface::Changes => {
                if let Some(panel) = self.changes_panel() {
                    panel.update(cx, |panel, cx| panel.open_find(window, cx));
                }
            }
            FindSurface::ProjectSearch => {
                if let Some(panel) = self.search_panel() {
                    panel.update(cx, |panel, cx| panel.focus(window, cx));
                }
            }
            FindSurface::Conversation => self.find_in_conversation(window, cx),
        }
    }

    /// Opens find over the open thread's conversation, and with no thread
    /// open searches the threads instead.
    fn find_in_conversation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.selected().is_some() {
            self.stage
                .conversations
                .main
                .update(cx, |view, cx| view.open_find(window, cx));
        } else {
            self.focus_thread_search(window, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{FIND_CONTEXTS, FindCover, FindSurface, ListingKind, find_surface};

    fn surface(contexts: &[&str]) -> FindSurface {
        route(contexts, None)
    }

    fn route(contexts: &[&str], cover: Option<FindCover>) -> FindSurface {
        let contexts = contexts.iter().map(|context| {
            FIND_CONTEXTS
                .iter()
                .find(|(name, _)| name == context)
                .map(|(_, surface)| *surface)
        });
        find_surface(contexts, cover)
    }

    #[test]
    fn the_innermost_surface_takes_cmd_f() {
        assert_eq!(surface(&["Workspace"]), FindSurface::Conversation);
        assert_eq!(surface(&["Workspace", "Sidebar"]), FindSurface::Sidebar);
        // The sidebar's search field is in the sidebar.
        assert_eq!(
            surface(&["Workspace", "Sidebar", "Input"]),
            FindSurface::Sidebar
        );
        assert_eq!(surface(&["Workspace", "FilePanel"]), FindSurface::File);
        assert_eq!(
            surface(&["Workspace", "ChangesPanel"]),
            FindSurface::Changes
        );
        assert_eq!(
            surface(&["Workspace", "PullRequestPanel"]),
            FindSurface::Conversation
        );
        assert_eq!(
            surface(&["Workspace", "ProjectSearch"]),
            FindSurface::ProjectSearch
        );
        assert_eq!(surface(&["Workspace", "Settings"]), FindSurface::Settings);
    }

    #[test]
    fn panels_with_their_own_find_keep_cmd_f() {
        for context in [
            tern_terminal_view::CONTEXT,
            tern_terminal_view::FIND_CONTEXT,
            tern_explorer_view::panel::CONTEXT,
            tern_preview_view::panel::CONTEXT,
        ] {
            assert_eq!(
                surface(&["Workspace", context]),
                FindSurface::Panel,
                "{context}"
            );
        }
    }

    #[test]
    fn nothing_focused_finds_in_the_conversation() {
        assert_eq!(surface(&[]), FindSurface::Conversation);
    }

    #[test]
    fn open_list_pages_send_find_to_their_own_search() {
        for kind in [ListingKind::Pulls, ListingKind::Issues] {
            for contexts in [
                [].as_slice(),
                &["Workspace"],
                &["Workspace", tern_listings_view::CONTEXT],
                &["Workspace", tern_listings_view::CONTEXT, "Input"],
                &["Workspace", tern_listings_view::CONTEXT, "Popover"],
                &["Workspace", "PullRequestPanel"],
            ] {
                assert_eq!(
                    route(contexts, Some(FindCover::Listing(kind))),
                    FindSurface::Listing(kind)
                );
            }
        }
    }

    #[test]
    fn the_sidebar_still_searches_threads_beside_a_page() {
        for cover in [
            FindCover::Archive,
            FindCover::Workflows,
            FindCover::Listing(ListingKind::Pulls),
            FindCover::Listing(ListingKind::Issues),
        ] {
            assert_eq!(
                route(&["Workspace", "Sidebar", "Input"], Some(cover)),
                FindSurface::Sidebar
            );
        }
    }

    #[test]
    fn settings_supplies_search_with_or_without_a_focused_section() {
        for contexts in [
            [].as_slice(),
            &["Workspace"],
            &["Workspace", "Settings", "Input"],
        ] {
            assert_eq!(
                route(contexts, Some(FindCover::Settings)),
                FindSurface::Settings
            );
        }
    }

    #[test]
    fn a_page_without_a_search_consumes_find_with_or_without_focus() {
        for contexts in [
            [].as_slice(),
            &["Workspace", tern_sidebar_view::archive::CONTEXT],
        ] {
            assert_eq!(
                route(contexts, Some(FindCover::Archive)),
                FindSurface::Blocked
            );
        }
    }

    #[test]
    fn the_workflows_are_searched_from_their_page_and_their_list() {
        const LIST: &[&str] = &["Workspace", "Sidebar", "WorkflowsPage", "Input"];
        let page: &[&str] = &["Workspace", "WorkflowsPage"];
        for contexts in [&[] as &[&str], &["Workspace"], page, LIST] {
            let found = route(contexts, Some(FindCover::Workflows));
            assert_eq!(found, FindSurface::Workflows);
        }
        // The list stays beside the thread of a step.
        assert_eq!(surface(LIST), FindSurface::Workflows);
    }

    #[test]
    fn usage_and_modal_overlays_block_find_in_the_workspace() {
        for contexts in [
            [].as_slice(),
            &["Workspace", tern_usage_view::CONTEXT],
            &["Workspace", "Sidebar"],
            &["Workspace", "Settings"],
            &["Workspace", "Dialog", "Input"],
            &["Workspace", "Sheet", "Input"],
        ] {
            assert_eq!(
                route(contexts, Some(FindCover::Modal)),
                FindSurface::Blocked
            );
        }
    }

    #[test]
    fn focused_overlays_keep_their_input() {
        for context in [
            "PopupMenu",
            "PopoverContent",
            super::launcher::CONTEXT,
            tern_providers_view::model_picker::CONTEXT,
            tern_search_view::palette::FILE_PICKER_CONTEXT,
        ] {
            assert_eq!(
                route(
                    &["Workspace", tern_listings_view::CONTEXT, context, "Input"],
                    Some(FindCover::Listing(ListingKind::Issues)),
                ),
                FindSurface::Blocked,
                "{context}"
            );
        }
    }

    #[test]
    fn a_maximized_dock_preserves_panel_find_and_hides_conversation_find() {
        assert_eq!(
            route(&["Workspace"], Some(FindCover::MaximizedDock)),
            FindSurface::Blocked
        );
        assert_eq!(
            route(
                &["Workspace", "ProjectSearch"],
                Some(FindCover::MaximizedDock)
            ),
            FindSurface::ProjectSearch
        );
        assert_eq!(
            route(
                &["Workspace", tern_terminal_view::CONTEXT],
                Some(FindCover::MaximizedDock)
            ),
            FindSurface::Panel
        );
    }
}
