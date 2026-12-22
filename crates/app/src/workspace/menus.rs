//! The sidebar's right-click menus beyond a thread's own actions: what a
//! thread row copies and reveals, the menu of several picked threads, and
//! the menu of a project's header.

use tern_conversation::file_links::{self as links, LinkItem};
use tern_core::menus;
use tern_notifications_view::mutes;
use tern_sidebar::menus::{self as thread_menus, ReadMark};
use tern_sidebar::settings::Grouping;

use super::*;

/// What a thread row's menu needs beyond the thread's own actions, read
/// when the row is drawn.
#[derive(Clone)]
pub(super) struct ThreadExtras {
    pub id: ThreadId,
    pub environment: Option<String>,
    /// The thread among every server's, which its mute is kept by.
    pub scoped: Option<ServerThread>,
    pub title: SharedString,
    pub read_mark: ReadMark,
    /// The thread's worktree or project folder, on the server's machine.
    pub folder: Option<SharedString>,
    /// The provider's own id of the conversation, known for the open thread.
    pub session: Option<SharedString>,
    /// Whether the server runs on this Mac, so its folders open here.
    pub local: bool,
}

impl Workspace {
    pub(super) fn thread_extras(&self, thread: &ThreadShell, cx: &App) -> ThreadExtras {
        let session = (self.selected.as_ref() == Some(&thread.id))
            .then(|| self.thread_view.read(cx).provider_session_id())
            .flatten();
        ThreadExtras {
            id: thread.id.clone(),
            environment: self.environment().map(str::to_owned),
            scoped: self
                .servers
                .active_key()
                .map(|key| ServerThread::new(key.clone(), thread.id.clone())),
            title: thread.title.clone().into(),
            read_mark: thread_menus::read_mark(thread),
            folder: menus::thread_folder(thread, &self.shell().projects)
                .map(|folder| folder.to_owned().into()),
            session: session.map(SharedString::from),
            local: self.on_this_mac(),
        }
    }

    /// Whether the server followed runs on this Mac, so the folders it names
    /// can be opened here.
    pub(super) fn on_this_mac(&self) -> bool {
        self.servers
            .active_key()
            .is_some_and(|key| folders::picker(key.origin()) == folders::Picker::Finder)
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
            let open = self.selected.as_ref().filter(|open| order.contains(open));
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

    /// Runs one action on the picked threads it changes, then drops the pick.
    fn act_on_picked(&mut self, action: PickedAction, cx: &mut Context<Self>) {
        let bulk = thread_menus::bulk(self.picked_rows());
        self.picked.clear();
        self.error = None;
        match action {
            PickedAction::MarkRead => {
                let commands: Vec<Command> = bulk
                    .mark_read
                    .iter()
                    .filter_map(|id| self.shell().threads.iter().find(|row| &row.id == id))
                    .map(thread_menus::mark_read)
                    .collect();
                for command in commands {
                    self.send(command, cx);
                }
            }
            PickedAction::MarkUnread => {
                for id in bulk.mark_unread {
                    self.send(sidebar_command::mark_unread(id), cx);
                }
            }
            PickedAction::Settle => self.settle_all(bulk.settle, cx),
            PickedAction::Archive => {
                for id in bulk.archive {
                    self.send(sidebar_command::archive_thread(id), cx);
                }
            }
        }
        cx.notify();
    }

    fn picked_rows(&self) -> impl Iterator<Item = &ThreadShell> {
        self.picked
            .threads()
            .iter()
            .filter_map(|id| self.shell().threads.iter().find(|row| &row.id == id))
    }

    /// Forgets the picked threads the shell no longer lists.
    pub(super) fn prune_picked(&mut self) {
        let shell = active_shell(&self.servers);
        self.picked
            .retain(|id| shell.threads.iter().any(|row| &row.id == id));
    }
}

#[derive(Debug, Clone, Copy)]
enum PickedAction {
    MarkRead,
    MarkUnread,
    Settle,
    Archive,
}

/// Whether `thread` is one of the picked threads, whose menu then acts on
/// all of them.
pub(super) fn is_picked(workspace: &WeakEntity<Workspace>, thread: &ThreadId, cx: &App) -> bool {
    workspace
        .upgrade()
        .is_some_and(|this| this.read(cx).picked.contains(thread))
}

/// The menu of the picked threads.
pub(super) fn picked_menu(
    menu: PopupMenu,
    workspace: &WeakEntity<Workspace>,
    cx: &mut App,
) -> PopupMenu {
    let Some(this) = workspace.upgrade() else {
        return menu;
    };
    let this = this.read(cx);
    let t = sidebar_text(cx);
    let bulk = thread_menus::bulk(this.picked_rows());
    let count = this.picked.len();
    let item = |label: String, action: PickedAction| {
        let workspace = workspace.clone();
        PopupMenuItem::new(label).on_click(move |_, _, cx| {
            // The workspace outlives its menus.
            let _ = workspace.update(cx, |this, cx| this.act_on_picked(action, cx));
        })
    };
    let clear = workspace.clone();
    menu.label((t.threads_selected)(count))
        .when(!bulk.mark_read.is_empty(), |menu| {
            menu.item(item(
                (t.mark_read_count)(bulk.mark_read.len()),
                PickedAction::MarkRead,
            ))
        })
        .when(!bulk.mark_unread.is_empty(), |menu| {
            menu.item(item(
                (t.mark_unread_count)(bulk.mark_unread.len()),
                PickedAction::MarkUnread,
            ))
        })
        .when(!bulk.settle.is_empty(), |menu| {
            menu.item(item(
                (t.settle_count)(bulk.settle.len()),
                PickedAction::Settle,
            ))
        })
        .item(item(
            (t.archive_count)(bulk.archive.len()),
            PickedAction::Archive,
        ))
        .separator()
        .item(
            PopupMenuItem::new(t.clear_selection).on_click(move |_, _, cx| {
                // The workspace outlives its menus.
                let _ = clear.update(cx, |this, cx| {
                    this.picked.clear();
                    cx.notify();
                });
            }),
        )
}

/// Adds a thread row's read mark, mute, Copy submenu and Finder items.
pub(super) fn thread_extra_items(
    menu: PopupMenu,
    extras: &ThreadExtras,
    workspace: &WeakEntity<Workspace>,
    window: &mut Window,
    cx: &mut App,
) -> PopupMenu {
    let t = t(cx);
    let read = {
        let (workspace, id) = (workspace.clone(), extras.id.clone());
        match extras.read_mark {
            ReadMark::MarkRead => PopupMenuItem::new(t.mark_read).on_click(move |_, _, cx| {
                let command = workspace.upgrade().and_then(|this| {
                    let this = this.read(cx);
                    let row = this.shell().threads.iter().find(|row| row.id == id)?;
                    Some(thread_menus::mark_read(row))
                });
                if let Some(command) = command {
                    dispatch(&workspace, command, cx);
                }
            }),
            ReadMark::MarkUnread => PopupMenuItem::new(t.mark_unread).on_click(move |_, _, cx| {
                dispatch(&workspace, sidebar_command::mark_unread(id.clone()), cx)
            }),
        }
    };
    let mute = extras.scoped.clone().map(|thread| {
        PopupMenuItem::new(tern_notifications_view::text::t(cx).mute_notifications)
            .checked(mutes::is_muted(&thread.key(), cx))
            .on_click(move |_, _, cx| mutes::toggle(thread.key(), cx))
    });
    let copies = {
        let extras = extras.clone();
        PopupMenu::build(window, cx, move |menu, _, cx| {
            let t = super::t(cx);
            let copy = |label: &'static str, text: SharedString| {
                PopupMenuItem::new(label).on_click(move |_, _, cx| copy_text(&text, cx))
            };
            let link = ThreadLink {
                environment: extras.environment.clone(),
                thread: extras.id.clone(),
            };
            menu.item(copy(t.copy_title, extras.title.clone()))
                .item(copy(
                    t.copy_thread_link,
                    link.markdown(&extras.title).into(),
                ))
                .item(copy(t.copy_thread_id, extras.id.0.clone().into()))
                .when_some(extras.session.clone(), |menu, session| {
                    menu.item(copy(t.copy_session_id, session))
                })
                .when_some(extras.folder.clone(), |menu, folder| {
                    menu.item(copy(t.copy_folder_path, folder))
                })
        })
    };
    let reveal = extras
        .folder
        .clone()
        .filter(|_| extras.local)
        .map(|folder| {
            PopupMenuItem::new(t.reveal_in_finder)
                .on_click(move |_, _, cx| cx.reveal_path(std::path::Path::new(folder.as_ref())))
        });
    menu.item(read)
        .when_some(mute, |menu, mute| menu.item(mute))
        .separator()
        .item(PopupMenuItem::submenu(t.copy, copies))
        .when_some(reveal, |menu, reveal| menu.item(reveal))
        .separator()
}

pub(super) fn copy_text(text: &str, cx: &mut App) {
    cx.write_to_clipboard(ClipboardItem::new_string(text.to_owned()));
}

/// What a project's menu acts on.
#[derive(Clone)]
pub(super) struct ProjectTarget {
    pub id: ProjectId,
    pub server: ServerKey,
    pub title: SharedString,
    pub folder: SharedString,
    pub local: bool,
    pub workspace: WeakEntity<Workspace>,
}

/// The menu of a project's header, on right-click and behind its ⋯ button.
pub(super) fn project_menu(
    menu: PopupMenu,
    project: &ProjectTarget,
    window: &mut Window,
    cx: &mut App,
) -> PopupMenu {
    let t = t(cx);
    let action =
        |label: &'static str,
         act: fn(ProjectId, SharedString, WeakEntity<Workspace>, &mut Window, &mut App)| {
            let project = project.clone();
            PopupMenuItem::new(label).on_click(move |_, window, cx| {
                act(
                    project.id.clone(),
                    project.title.clone(),
                    project.workspace.clone(),
                    window,
                    cx,
                )
            })
        };
    let folder = project.folder.clone();
    let defaults_target = ServerProject::new(project.server.clone(), project.id.clone());
    let workspace = project.workspace.clone();
    let reveal = project.local.then(|| {
        let folder = folder.clone();
        PopupMenuItem::new(t.reveal_in_finder)
            .on_click(move |_, _, cx| cx.reveal_path(std::path::Path::new(folder.as_ref())))
    });
    let grouping = {
        let folder = project.folder.clone();
        PopupMenu::build(window, cx, move |menu, _, cx| {
            let t = sidebar_text(cx);
            let sidebar = prefs::get(cx).sidebar;
            let set = sidebar
                .grouping_overrides
                .get(&tern_sidebar::groups::folder_key(&folder))
                .copied();
            let choice = |label: String, mode: Option<Grouping>| {
                let folder = folder.clone();
                PopupMenuItem::new(label)
                    .checked(set == mode)
                    .on_click(move |_, _, cx| {
                        prefs::update_sidebar(cx, |sidebar| sidebar.set_grouping_for(&folder, mode))
                    })
            };
            let global = (t.grouping_global)(tern_sidebar_view::settings::grouping_label(
                sidebar.grouping,
                t,
            ));
            Grouping::ALL.into_iter().fold(
                menu.item(choice(global, None)).separator(),
                |menu, mode| {
                    menu.item(choice(
                        tern_sidebar_view::settings::grouping_label(mode, t).to_owned(),
                        Some(mode),
                    ))
                },
            )
        })
    };
    menu.item(action(t.new_thread, |id, _, workspace, _, cx| {
        // The workspace outlives its menus.
        let _ = workspace.update(cx, |this, cx| this.new_thread(id, cx));
    }))
    .item(
        PopupMenuItem::new(crate::settings_page::new_thread_defaults::text(cx).project_menu)
            .on_click(move |_, window, cx| {
                let _ = workspace.update(cx, |this, cx| {
                    this.open_project_thread_defaults(defaults_target.clone(), window, cx);
                });
            }),
    )
    .item(action(t.rename, rename_project_dialog))
    .item(PopupMenuItem::submenu(sidebar_text(cx).grouping, grouping))
    .separator()
    .item(PopupMenuItem::new(t.copy_path).on_click(move |_, _, cx| copy_text(&folder, cx)))
    .when_some(reveal, |menu, reveal| menu.item(reveal))
    .separator()
    .item(action(t.remove_ellipsis, remove_project_dialog))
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
            relative: folder
                .is_some_and(|folder| menus::relative_path(&panel.path, &folder).is_some()),
            on_this_mac: self.on_this_mac() && std::path::Path::new(panel.path.as_ref()).exists(),
            open_in: self.file_open_in(panel, cx),
            browser_tab: tern_preview_view::host::SUPPORTED
                && self.on_this_mac()
                && std::path::Path::new(panel.path.as_ref()).is_file(),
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
                    .and_then(|folder| menus::relative_path(&path, &folder))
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
                    .and_then(|folder| menus::relative_path(&file.path, folder))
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
