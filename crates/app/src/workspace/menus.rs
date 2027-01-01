//! What the right-click menus act on: the sidebar's threads and projects, the
//! file the panel shows, and links. `tern_sidebar_view::menus` draws the
//! sidebar's menus and asks for these through its `Host`.
#![expect(clippy::disallowed_methods, reason = "not moved to tern-state yet")]

use tern_conversation::file_links::{self as links, LinkItem};
use tern_conversation_view::images;
use tern_core::{menus, paths};
use tern_notifications_view::mutes;
use tern_protocol::shell::ProjectShell;
use tern_sidebar::menus::{
    self as thread_menus, PickedAction, ProjectAction, ProjectMenu, ThreadAction, ThreadMenu,
};
use tern_sidebar_view::menus::{self as sidebar_menus, Picked};

use super::*;

impl Workspace {
    /// Whether the server followed runs on this Mac, so the folders it names
    /// can be opened here.
    pub(super) fn on_this_mac(&self) -> bool {
        self.state.is_on_this_computer()
    }

    /// The primary modifier toggles a row's selection. Shift picks the rows
    /// up to it, and a plain click opens it and drops the pick.
    pub(super) fn click_thread(
        &mut self,
        thread: ThreadId,
        modifiers: Modifiers,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let toggle = crate::keymap::primary_modifier(modifiers);
        if toggle || modifiers.shift {
            let order: Vec<ThreadId> = self.listing(cx).threads().cloned().collect();
            // The open thread counts only while the sidebar lists it.
            let open = self.state.selected().filter(|open| order.contains(open));
            if toggle {
                self.picked.toggle(&thread, open);
            } else {
                self.picked.extend_to(&thread, &order, open);
            }
            cx.notify();
            return;
        }
        if !self.picked.is_empty() {
            self.picked.clear();
            cx.notify();
        }
        self.select(Some(thread.clone()), cx);
        self.find_message_match(&thread, window, cx);
    }

    /// `thread` of the active server among every server's, which its mute is
    /// kept by.
    fn scoped(&self, thread: &ThreadId) -> Option<ServerThread> {
        let key = self.servers().active_key()?;
        Some(ServerThread::new(key.clone(), thread.clone()))
    }

    fn picked_rows(&self) -> impl Iterator<Item = &ThreadShell> {
        self.picked
            .threads()
            .iter()
            .filter_map(|id| self.shell().threads.iter().find(|row| &row.id == id))
    }

    /// Forgets the picked threads the shell no longer lists.
    pub(super) fn prune_picked(&mut self) {
        let shell = active_shell(&self.state);
        self.picked
            .retain(|id| shell.threads.iter().any(|row| &row.id == id));
    }
}

impl sidebar_menus::Host for Workspace {
    type Server = ServerKey;

    fn thread_menu(&self, thread: &ThreadShell, cx: &App) -> ThreadMenu {
        let session = (self.state.selected() == Some(&thread.id))
            .then(|| self.stage.conversations.main.read(cx).provider_session_id())
            .flatten();
        ThreadMenu {
            id: thread.id.clone(),
            title: thread.title.clone(),
            offers: thread_menus::offers(self.shell(), thread, Timestamp::now()),
            regenerating: thread.title_regeneration.is_some() || self.state.asks_title(&thread.id),
            link: ThreadLink {
                environment: self.environment().map(str::to_owned),
                thread: thread.id.clone(),
            },
            session,
            local: self.on_this_mac(),
        }
    }

    fn picked_with(&self, thread: &ThreadId) -> Option<Picked> {
        self.picked.contains(thread).then(|| Picked {
            count: self.picked.len(),
            bulk: thread_menus::bulk(self.picked_rows()),
        })
    }

    fn is_muted(&self, thread: &ThreadId, cx: &App) -> Option<bool> {
        self.scoped(thread)
            .map(|thread| mutes::is_muted(&thread.key(), cx))
    }

    fn project_menu(&self, server: &ServerKey, project: &ProjectShell) -> ProjectMenu<ServerKey> {
        ProjectMenu {
            server: server.clone(),
            id: project.id.clone(),
            title: project.title.clone(),
            folder: project.workspace_root.clone(),
            local: self.on_this_mac(),
            movable: !self
                .servers()
                .get(server)
                .is_some_and(|server| server.is_no_project(project)),
        }
    }

    fn act_on_thread(
        &mut self,
        thread: &ThreadMenu,
        action: ThreadAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = thread.id.clone();
        match action {
            ThreadAction::Change(change) => {
                if let Some(command) = change.command(id, self.shell()) {
                    self.dispatch(command, cx);
                }
            }
            ThreadAction::MoveUp => self.move_pin(&id, true, cx),
            ThreadAction::MoveDown => self.move_pin(&id, false, cx),
            ThreadAction::Settle => {
                let (threads, origin) = (vec![id], Origin::Sidebar);
                self.take(Input::Settle { threads, origin }, cx)
            }
            ThreadAction::MoveToProject(project) => self.move_thread(id, project, cx),
            ThreadAction::ToggleMute => {
                if let Some(thread) = self.scoped(&id) {
                    mutes::toggle(thread.key(), cx);
                }
            }
            ThreadAction::Rename => rename_thread_dialog(
                id,
                thread.title.clone().into(),
                cx.weak_entity(),
                window,
                cx,
            ),
            ThreadAction::RegenerateTitle => {
                let (thread, origin) = (id, Origin::Sidebar);
                self.take(Input::RegenerateTitle { thread, origin }, cx)
            }
            ThreadAction::Delete => delete_dialog(
                id,
                thread.title.clone().into(),
                cx.weak_entity(),
                window,
                cx,
            ),
        }
    }

    fn act_on_picked(&mut self, action: PickedAction, cx: &mut Context<Self>) {
        let bulk = thread_menus::bulk(self.picked_rows());
        self.clear_picked(cx);
        self.forget_failure(cx);
        match action {
            PickedAction::MarkRead => {
                let commands: Vec<Command> = bulk
                    .mark_read
                    .iter()
                    .filter_map(|id| self.shell().threads.iter().find(|row| &row.id == id))
                    .map(thread_menus::mark_read)
                    .collect();
                for command in commands {
                    self.send(command, Origin::Sidebar, cx);
                }
            }
            PickedAction::MarkUnread => {
                for id in bulk.mark_unread {
                    self.send(sidebar_command::mark_unread(id), Origin::Sidebar, cx);
                }
            }
            PickedAction::Settle => {
                let (threads, origin) = (bulk.settle, Origin::Sidebar);
                self.take(Input::Settle { threads, origin }, cx)
            }
            PickedAction::Archive => {
                for id in bulk.archive {
                    self.send(sidebar_command::archive_thread(id), Origin::Sidebar, cx);
                }
            }
        }
    }

    fn clear_picked(&mut self, cx: &mut Context<Self>) {
        self.picked.clear();
        cx.notify();
    }

    fn act_on_project(
        &mut self,
        project: &ProjectMenu<ServerKey>,
        action: ProjectAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (id, title) = (project.id.clone(), project.title.clone().into());
        match action {
            ProjectAction::NewThread => self.new_thread(id, cx),
            ProjectAction::NewThreadDefaults => {
                let project = ServerProject::new(project.server.clone(), id);
                self.open_project_thread_defaults(project, window, cx);
            }
            ProjectAction::Rename => rename_project_dialog(id, title, cx.weak_entity(), window, cx),
            ProjectAction::ChangeFolder => {
                let project = ServerProject::new(project.server.clone(), id);
                self.change_project_folder(project, window, cx);
            }
            ProjectAction::Remove => remove_project_dialog(id, title, cx.weak_entity(), window, cx),
        }
    }
}

pub(super) fn copy_text(text: &str, cx: &mut App) {
    cx.write_to_clipboard(ClipboardItem::new_string(text.to_owned()));
}

/// What an item of the file panel's menu does.
#[derive(Debug, Clone, Copy)]
pub(super) enum FileAction {
    CopyPath,
    CopyRelativePath,
    CopyPathWithLine,
    Reveal,
    OpenWithDefaultApp,
}

impl Workspace {
    /// What the file panel's menu offers for the file open in it.
    pub(super) fn file_menu(&self, cx: &mut Context<Self>) -> file_panel::FileMenu {
        let Some(panel) = self.active_file() else {
            return file_panel::FileMenu::default();
        };
        let folder = self.thread_folder();
        file_panel::FileMenu {
            relative: folder.is_some_and(|folder| paths::relative(&panel.path, &folder).is_some()),
            on_this_mac: self.on_this_mac() && std::path::Path::new(panel.path.as_ref()).exists(),
            open_in: self.file_open_in(panel, cx),
            browser_tab: tern_preview_view::host::SUPPORTED
                && self.on_this_mac()
                && std::path::Path::new(panel.path.as_ref()).is_file(),
            minimap: prefs::minimap(cx),
            open_viewer: Some(images::opener(self.stage.conversations.main.downgrade())),
        }
    }

    /// Opens the HTML file the panel shows in a browser tab.
    pub(super) fn open_shown_file_in_browser_tab(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(path) = self.active_file().map(|panel| panel.path.to_string()) else {
            return;
        };
        let folder = self.thread_folder();
        self.open_file_in_browser_tab(&path, folder.as_deref(), window, cx);
    }

    pub(super) fn file_action(&mut self, action: FileAction, cx: &mut Context<Self>) {
        let Some(panel) = self.active_file() else {
            return;
        };
        let path = panel.path.to_string();
        match action {
            FileAction::CopyPath => copy_text(&path, cx),
            FileAction::CopyRelativePath => {
                if let Some(relative) = self
                    .thread_folder()
                    .and_then(|folder| paths::relative(&path, &folder))
                {
                    copy_text(&relative, cx);
                }
            }
            FileAction::CopyPathWithLine => {
                let line = panel.cursor_line(cx).or(panel.line).unwrap_or(1);
                copy_text(&menus::path_at_line(&path, line), cx);
            }
            FileAction::Reveal => cx.reveal_path(std::path::Path::new(&path)),
            FileAction::OpenWithDefaultApp => cx.open_with_system(std::path::Path::new(&path)),
        }
    }

    /// What a link's menu offers: the file it names, opened here or on the
    /// server, or the web page.
    pub fn link_menu(&self, href: &str) -> Vec<LinkItem> {
        if thread_links::scheme_len(href.trim_start().as_bytes()).is_some() {
            return match thread_links::parse(href) {
                Some(_) => vec![LinkItem::OpenThread, LinkItem::CopyLink],
                None => vec![LinkItem::CopyLink],
            };
        }
        let folder = self.thread_folder();
        let file = file_links::parse(href, folder.as_deref());
        let here = file
            .as_ref()
            .is_some_and(|file| self.on_this_mac() && std::path::Path::new(&file.path).exists());
        links::link_items(file.as_ref(), folder.as_deref(), here)
    }

    pub fn act_on_link(
        &mut self,
        href: &str,
        item: LinkItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if thread_links::scheme_len(href.trim_start().as_bytes()).is_some() {
            match item {
                LinkItem::OpenThread => self.open_link(href, false, window, cx),
                LinkItem::CopyLink => copy_text(href, cx),
                _ => {}
            }
            return;
        }
        let folder = self.thread_folder();
        let file = file_links::parse(href, folder.as_deref());
        match (item, file) {
            (LinkItem::OpenInTern, Some(file)) => self.open_in_tern(file, folder, window, cx),
            (LinkItem::OpenInFinder, Some(file)) => {
                cx.reveal_path(std::path::Path::new(&file.path))
            }
            (LinkItem::OpenInBrowser, Some(file)) => {
                file_panel::open_in_browser(std::path::Path::new(&file.path), window, cx)
            }
            (LinkItem::OpenInBrowser, None) => cx.open_url(href),
            (LinkItem::CopyPath, Some(file)) => copy_text(&file.path, cx),
            (LinkItem::CopyRelativePath, Some(file)) => {
                if let Some(relative) = folder
                    .as_deref()
                    .and_then(|folder| paths::relative(&file.path, folder))
                {
                    copy_text(&relative, cx);
                }
            }
            (LinkItem::CopyLink, _) => copy_text(href, cx),
            // An item for a file, offered only for a link that names one.
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests;
