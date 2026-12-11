//! Where Cmd-F finds: the surface that has focus takes it. The conversation
//! finds in the thread, as upstream's `chat.find`; the sidebar searches the
//! threads; the settings page searches the settings; a file finds in its
//! editor; the Changes tab in the file's changes; the Search tab goes to its
//! query; and the terminal, the Files tab and the browser keep the key for
//! their own find.

use super::*;

/// The key context of the sidebar.
pub(super) const SIDEBAR_CONTEXT: &str = "Sidebar";

/// A surface that Cmd-F finds in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FindSurface {
    Conversation,
    Sidebar,
    Settings,
    File,
    Changes,
    ProjectSearch,
    /// A panel that finds on its own key handling.
    Panel,
}

/// The key contexts that decide where Cmd-F finds, each with its surface.
/// The Pull Request tab has no text of its own to find in, so it finds in
/// the conversation, as upstream does from every panel but the terminal
/// and the browser.
pub(super) const FIND_CONTEXTS: [(&str, FindSurface); 11] = [
    (tern_terminal_view::CONTEXT, FindSurface::Panel),
    (tern_terminal_view::FIND_CONTEXT, FindSurface::Panel),
    (tern_explorer_view::panel::CONTEXT, FindSurface::Panel),
    (tern_preview_view::panel::CONTEXT, FindSurface::Panel),
    (crate::settings_page::CONTEXT, FindSurface::Settings),
    (SIDEBAR_CONTEXT, FindSurface::Sidebar),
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
];

/// The surface of the innermost key context that names one, from the
/// surfaces the contexts of the focused element name, outermost first.
pub(super) fn find_surface(stack: impl IntoIterator<Item = Option<FindSurface>>) -> FindSurface {
    stack
        .into_iter()
        .flatten()
        .last()
        .unwrap_or(FindSurface::Conversation)
}

impl Workspace {
    /// Finds where the user is, as Cmd-F does.
    pub(super) fn find_in_thread(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let surface = find_surface(window.context_stack().iter().map(|context| {
            FIND_CONTEXTS
                .iter()
                .find(|(name, _)| context.contains(name))
                .map(|(_, surface)| *surface)
        }));
        // The settings page takes the place of the sidebar and the
        // conversation.
        let surface = if self.settings.is_some() {
            FindSurface::Settings
        } else {
            surface
        };
        match surface {
            FindSurface::Panel => cx.propagate(),
            FindSurface::Settings => {
                if let Some((page, _)) = &self.settings {
                    page.update(cx, |page, cx| page.focus_search(window, cx));
                }
            }
            FindSurface::Sidebar => self.focus_thread_search(window, cx),
            // A surface with nothing to find in leaves the key unused rather
            // than finding in the conversation behind it.
            FindSurface::File => {
                if let Some(file) = self.active_file() {
                    file.open_find(window, cx);
                }
            }
            FindSurface::Changes => {
                if let Some((panel, _)) = &self.changes {
                    panel.update(cx, |panel, cx| panel.open_find(window, cx));
                }
            }
            FindSurface::ProjectSearch => {
                if let Some((panel, _)) = &self.project_search {
                    panel.update(cx, |panel, cx| panel.focus(window, cx));
                }
            }
            FindSurface::Conversation => self.find_in_conversation(window, cx),
        }
    }

    /// Opens find over the open thread's conversation, and with no thread
    /// open searches the threads instead.
    fn find_in_conversation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected.is_some() && self.draft.is_none() && self.archive.is_none() {
            self.thread_view
                .update(cx, |view, cx| view.open_find(window, cx));
        } else {
            self.focus_thread_search(window, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{FIND_CONTEXTS, FindSurface, find_surface};

    fn surface(contexts: &[&str]) -> FindSurface {
        find_surface(contexts.iter().map(|context| {
            FIND_CONTEXTS
                .iter()
                .find(|(name, _)| name == context)
                .map(|(_, surface)| *surface)
        }))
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
}
