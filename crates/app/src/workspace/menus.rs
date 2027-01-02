//! What the right-click menus are about and do: those of the sidebar's threads and projects,
//! which `tern_sidebar_view::menus` draws, of the file the panel shows, and of links.
#![expect(clippy::disallowed_methods, reason = "not moved to tern-state yet")]

use tern_conversation::file_links::{self as links, LinkItem};
use tern_conversation_view::LinkItems;
use tern_core::{menus, paths};
use tern_notifications_view::mutes;
use tern_sidebar::menus::{PickedAction, ProjectAction, ThreadAction};
use tern_sidebar_view::menus::{self as sidebar_menus, OfThread};

use super::*;
use crate::state::{Click, FoundMessage};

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
        let click = if crate::keymap::primary_modifier(modifiers) {
            Click::Pick
        } else if modifiers.shift {
            Click::PickTo
        } else {
            Click::Open
        };
        let clicked = Input::Sidebar(SidebarChange::Clicked {
            thread,
            click,
            time: Timestamp::now(),
        });
        // A thread that the search found by a message opens there.
        if let Some(Reply::FindAt(found)) = self.take_for_reply(clicked, cx) {
            let FoundMessage { query, message } = found;
            let view = self.stage.conversations.main.clone();
            view.update(cx, |view, cx| view.open_find_at(query, message, window, cx));
        }
    }
}

/// The menus of the sidebar's rows.
impl Workspace {
    /// What the menu of a thread's row is about.
    pub(super) fn thread_menu(
        &self,
        server: &ServerKey,
        thread: &ThreadId,
        cx: &App,
    ) -> Option<OfThread<ServerKey>> {
        let picked = self.state.picked();
        if self.servers().is_active(server) && picked.contains(thread) {
            return Some(OfThread::Picked {
                count: picked.len(),
                bulk: self.state.picked_bulk(),
            });
        }
        let mut menu = self.state.thread_menu(server, thread, Timestamp::now())?;
        if self.servers().is_active(server) && self.state.selected() == Some(thread) {
            let view = self.stage.conversations.main.read(cx);
            menu.session = view.provider_session_id(cx);
        }
        let muted = ServerThread::new(server.clone(), thread.clone());
        Some(OfThread::Thread {
            server: server.clone(),
            menu,
            muted: mutes::is_muted(&muted.key(), cx),
        })
    }

    pub(super) fn answer_menu(
        &mut self,
        ask: sidebar_menus::Ask<ServerKey>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use sidebar_menus::Ask;
        match ask {
            Ask::Thread {
                server,
                thread,
                title,
                action,
            } => {
                let thread = ServerThread::new(server, thread);
                self.act_on_thread(thread, title, action, window, cx);
            }
            Ask::Picked(action) => self.act_on_picked(action, cx),
            Ask::ClearPicked => self.change_sidebar(SidebarChange::ClearPicked, cx),
            Ask::Project {
                server,
                project,
                title,
                action,
            } => {
                let project = ServerProject::new(server, project);
                self.act_on_project(project, title, action, window, cx);
            }
        }
    }

    /// Does what the menu of `thread` was asked for. Its server can be off screen by now, or
    /// gone.
    fn act_on_thread(
        &mut self,
        thread: ServerThread,
        title: String,
        action: ThreadAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ServerThread { server, id } = thread.clone();
        let Some(followed) = self.servers().get(&server) else {
            return self.say_server_gone(cx);
        };
        let on_screen = self.servers().is_active(&server);
        match action {
            ThreadAction::Change(change) => {
                if let Some(command) = change.command(id, followed.shell()) {
                    self.send_to(server, command, cx);
                }
            }
            ThreadAction::MoveUp => self.move_pin(&thread, true, cx),
            ThreadAction::MoveDown => self.move_pin(&thread, false, cx),
            ThreadAction::Settle if on_screen => {
                let (threads, origin) = (vec![id], Origin::Sidebar);
                self.take(Input::Settle { threads, origin }, cx)
            }
            ThreadAction::Settle => {
                self.send_to(server, sidebar_command::settle_thread(id), cx);
            }
            ThreadAction::TurnIntoProject => self.turn_thread_into_project(server, id, cx),
            // It goes on in a new thread, which opens.
            ThreadAction::MoveToProject(project) => self.switch_server(
                server,
                move |this, cx| this.move_thread(id, project, cx),
                cx,
            ),
            ThreadAction::ToggleMute => mutes::toggle(thread.key(), cx),
            ThreadAction::Rename => {
                rename_thread_dialog(thread, title.into(), cx.weak_entity(), window, cx)
            }
            ThreadAction::RegenerateTitle if on_screen => {
                let (thread, origin) = (id, Origin::Sidebar);
                self.take(Input::RegenerateTitle { thread, origin }, cx)
            }
            ThreadAction::RegenerateTitle => {
                // The title shows in its row, and a refusal is said with the server's name.
                let (_, command) = tern_sidebar::title::regenerate(id);
                self.send_to(server, command, cx);
            }
            ThreadAction::Delete => {
                delete_dialog(thread, title.into(), cx.weak_entity(), window, cx)
            }
        }
    }

    /// Turns a No project thread's folder into a project in place (`projects.createFromThread`).
    pub(super) fn turn_thread_into_project(
        &mut self,
        server: ServerKey,
        thread_id: ThreadId,
        cx: &mut Context<Self>,
    ) {
        let Some(backend) = self.run(&server).map(|run| run.backend.clone()) else {
            return self.say_server_gone(cx);
        };
        self.forget_failure(cx);
        let answer = backend.call::<_, tern_protocol::project::CreateFromThreadResult>(
            tern_protocol::project::CREATE_FROM_THREAD,
            tern_protocol::project::CreateFromThreadInput { thread_id },
        );
        cx.spawn(async move |this, cx| {
            let result = answer
                .await
                .unwrap_or(Err(tern_core::RpcError::Interrupted));
            if let Err(error) = result {
                let reason = no_project::said(&error);
                let _ = this.update(cx, |this, cx| {
                    this.fail((t(cx).could_not_turn_into_project)(&reason), cx);
                });
            }
        })
        .detach();
    }

    /// Does `action` to those of the picked threads that it changes, and drops the pick.
    pub(super) fn act_on_picked(&mut self, action: PickedAction, cx: &mut Context<Self>) {
        self.change_sidebar(SidebarChange::ActOnPicked(action), cx);
    }

    fn act_on_project(
        &mut self,
        project: ServerProject,
        title: String,
        action: ProjectAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.servers().contains(&project.server) {
            return self.say_server_gone(cx);
        }
        let title = title.into();
        match action {
            ProjectAction::NewThread => self.new_thread_on(project, cx),
            ProjectAction::NewThreadDefaults => {
                let open = self.sending(
                    |project| project,
                    |this, project, window, cx| {
                        this.open_project_thread_defaults(project, window, cx)
                    },
                    cx,
                );
                let server = project.server.clone();
                self.switch_server(server, move |_, cx| open.send(project, cx), cx);
            }
            ProjectAction::Rename => {
                rename_project_dialog(project, title, cx.weak_entity(), window, cx)
            }
            ProjectAction::ChangeFolder => self.change_project_folder(project, window, cx),
            ProjectAction::Remove => {
                remove_project_dialog(project, title, cx.weak_entity(), window, cx)
            }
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
            open_viewer: Some(
                self.stage
                    .conversations
                    .main
                    .read(cx)
                    .images(cx)
                    .asks
                    .clone(),
            ),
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

    /// What the menu of a link in a conversation offers as it opens.
    pub(super) fn link_items(cx: &Context<Self>) -> LinkItems {
        #[expect(
            clippy::disallowed_methods,
            reason = "a menu opens outside the update of the window"
        )]
        let this = cx.weak_entity();
        Box::new(move |href, cx| match this.upgrade() {
            Some(this) => this.read(cx).link_menu(href),
            None => Vec::new(),
        })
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
