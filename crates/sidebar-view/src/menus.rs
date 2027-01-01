//! How the sidebar's menus draw: a thread's, the picked threads' and a project's.
//! `tern_sidebar::menus` says what each lists, and the app what that goes by. The app
//! does what they ask, through [`Host`].

use std::path::Path;
use std::rc::Rc;

use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::*;
use jiff::ZonedDateTime;
use tern_core::paths::key as folder_key;
use tern_protocol::ids::ThreadId;
use tern_protocol::shell::{ProjectShell, ThreadShell};
use tern_sidebar::menus::{
    Bulk, Change, Copied, PickedAction, PickedEntry, ProjectAction, ProjectEntry, ProjectMenu,
    ThreadAction, ThreadEntry, ThreadMenu,
};
use tern_sidebar::settings::Grouping;
use tern_sidebar::snooze;
use tern_ui::text::locale;

use crate::prefs;
use crate::settings::grouping_label;
use crate::text::{Text, t};

/// Builds a menu as it opens.
pub(crate) type Menu = Rc<dyn Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu>;

/// The picked threads, and which of them each action changes.
#[derive(Debug, Clone)]
pub struct Picked {
    pub count: usize,
    pub bulk: Bulk,
}

/// The workspace the menus act on.
pub trait Host: Sized + 'static {
    /// Names a server among those the sidebar lists.
    type Server: Clone + PartialEq + 'static;

    /// What the menu of a thread of the active server shows.
    fn thread_menu(&self, thread: &ThreadShell, cx: &App) -> ThreadMenu;
    /// The picked threads, when `thread` is one of them, so its menu acts on
    /// all of them.
    fn picked_with(&self, thread: &ThreadId) -> Option<Picked>;
    /// Whether a thread of the active server is muted, or `None` without a
    /// server.
    fn is_muted(&self, thread: &ThreadId, cx: &App) -> Option<bool>;
    /// What the menu of a project of the active server shows.
    fn project_menu(
        &self,
        server: &Self::Server,
        project: &ProjectShell,
    ) -> ProjectMenu<Self::Server>;

    fn act_on_thread(
        &mut self,
        thread: &ThreadMenu,
        action: ThreadAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    );
    /// Runs `action` on the picked threads it changes and drops the pick.
    fn act_on_picked(&mut self, action: PickedAction, cx: &mut Context<Self>);
    /// Drops the pick.
    fn clear_picked(&mut self, cx: &mut Context<Self>);
    fn act_on_project(
        &mut self,
        project: &ProjectMenu<Self::Server>,
        action: ProjectAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    );
}

/// The menu of a thread's row: the picked threads' when it is one of them.
pub(crate) fn of_thread<H: Host>(thread: ThreadMenu, host: WeakEntity<H>) -> Menu {
    let thread = Rc::new(thread);
    Rc::new(move |menu, window, cx| {
        let picked = host
            .upgrade()
            .and_then(|host| host.read(cx).picked_with(&thread.id));
        match picked {
            Some(picked) => picked_menu(menu, &picked, &host, cx),
            None => thread_menu(menu, &thread, &host, window, cx),
        }
    })
}

/// The menu of a project's header, on right-click and behind its ⋯ button.
pub(crate) fn of_project<H: Host>(project: ProjectMenu<H::Server>, host: WeakEntity<H>) -> Menu {
    let project = Rc::new(project);
    Rc::new(move |menu, window, cx| project_menu(menu, &project, &host, window, cx))
}

/// An item that copies `text`.
fn copy(label: &'static str, text: String) -> PopupMenuItem {
    PopupMenuItem::new(label).on_click(move |_, _, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
    })
}

/// An item that shows `folder` in the system's file manager.
fn reveal(folder: String, cx: &App) -> PopupMenuItem {
    PopupMenuItem::new(t(cx).reveal_in_finder)
        .on_click(move |_, _, cx| cx.reveal_path(Path::new(&folder)))
}

/// The menu of one thread's row.
fn thread_menu<H: Host>(
    menu: PopupMenu,
    thread: &Rc<ThreadMenu>,
    host: &WeakEntity<H>,
    window: &mut Window,
    cx: &mut App,
) -> PopupMenu {
    let t = t(cx);
    let muted = host
        .upgrade()
        .and_then(|host| host.read(cx).is_muted(&thread.id, cx));
    let item = {
        let (thread, host) = (thread.clone(), host.clone());
        move |label: SharedString, action: ThreadAction| {
            let (thread, host) = (thread.clone(), host.clone());
            PopupMenuItem::new(label).on_click(move |_, window, cx| {
                // The host outlives its menus.
                let _ = host.update(cx, |host, cx| {
                    host.act_on_thread(&thread, action.clone(), window, cx)
                });
            })
        }
    };
    let act = |action: ThreadAction| item(thread_label(&action, t).into(), action);
    let entries = thread.entries(muted).into_iter();
    entries.fold(menu, |menu, entry| match entry {
        ThreadEntry::Act(action) => menu.item(act(action)),
        ThreadEntry::Toggle { action, on } => menu.item(act(action).checked(on)),
        ThreadEntry::Off(action) => menu.item(act(action).disabled(true)),
        ThreadEntry::Snooze => {
            let item = item.clone();
            let presets = PopupMenu::build(window, cx, move |menu, _, cx| {
                snooze::presets(&ZonedDateTime::now(), locale(cx))
                    .into_iter()
                    .fold(menu, |menu, preset| {
                        let label = if preset.when.is_empty() {
                            preset.label
                        } else {
                            format!("{}  {}", preset.label, preset.when)
                        };
                        let snooze = ThreadAction::Change(Change::Snooze(preset.until));
                        menu.item(item(label.into(), snooze))
                    })
            });
            menu.item(PopupMenuItem::submenu(t.snooze, presets))
        }
        ThreadEntry::MoveToProject(destinations) => {
            let item = item.clone();
            let projects = PopupMenu::build(window, cx, move |menu, _, _| {
                destinations.into_iter().fold(menu, |menu, (id, title)| {
                    menu.item(item(title.into(), ThreadAction::MoveToProject(id)))
                })
            });
            menu.item(PopupMenuItem::submenu(t.move_to_project, projects))
        }
        ThreadEntry::Copy(copied) => {
            let copies = PopupMenu::build(window, cx, move |menu, _, _| {
                copied.into_iter().fold(menu, |menu, copied| {
                    menu.item(match copied {
                        Copied::Title(title) => copy(t.copy_title, title),
                        Copied::Link(link) => copy(t.copy_thread_link, link),
                        Copied::Id(id) => copy(t.copy_thread_id, id),
                        Copied::Session(session) => copy(t.copy_session_id, session),
                        Copied::Folder(folder) => copy(t.copy_folder_path, folder),
                    })
                })
            });
            menu.item(PopupMenuItem::submenu(t.copy, copies))
        }
        ThreadEntry::Reveal(folder) => menu.item(reveal(folder, cx)),
        ThreadEntry::Separator => menu.separator(),
    })
}

/// What a thread's menu calls `action`. Where to move the thread and until when to snooze
/// it have menus of their own, whose entries name the project and the time.
fn thread_label(action: &ThreadAction, t: &'static Text) -> &'static str {
    match action {
        ThreadAction::Change(Change::Pin) => t.pin,
        ThreadAction::Change(Change::Unpin) => t.unpin,
        ThreadAction::Change(Change::Unsettle) => t.unsettle,
        ThreadAction::Change(Change::Snooze(_)) => t.snooze,
        ThreadAction::Change(Change::Wake) => t.wake,
        ThreadAction::Change(Change::MarkRead) => t.mark_read,
        ThreadAction::Change(Change::MarkUnread) => t.mark_unread,
        ThreadAction::Change(Change::Archive) => t.archive,
        ThreadAction::MoveUp => t.move_up,
        ThreadAction::MoveDown => t.move_down,
        ThreadAction::Settle => t.settle,
        ThreadAction::MoveToProject(_) => t.move_to_project,
        ThreadAction::ToggleMute => t.mute_notifications,
        ThreadAction::Rename => t.rename,
        ThreadAction::RegenerateTitle => t.regenerate_title,
        ThreadAction::Delete => t.delete_ellipsis,
    }
}

/// The menu of the picked threads.
fn picked_menu<H: Host>(
    menu: PopupMenu,
    picked: &Picked,
    host: &WeakEntity<H>,
    cx: &App,
) -> PopupMenu {
    let t = t(cx);
    let label = |action, count| match action {
        PickedAction::MarkRead => (t.mark_read_count)(count),
        PickedAction::MarkUnread => (t.mark_unread_count)(count),
        PickedAction::Settle => (t.settle_count)(count),
        PickedAction::Archive => (t.archive_count)(count),
    };
    let menu = menu.label((t.threads_selected)(picked.count));
    let entries = picked.bulk.entries().into_iter();
    entries.fold(menu, |menu, entry| match entry {
        PickedEntry::Act(action, count) => {
            let host = host.clone();
            let item = PopupMenuItem::new(label(action, count));
            menu.item(item.on_click(move |_, _, cx| {
                // The host outlives its menus.
                let _ = host.update(cx, |host, cx| host.act_on_picked(action, cx));
            }))
        }
        PickedEntry::Separator => menu.separator(),
        PickedEntry::Clear => {
            let host = host.clone();
            let item = PopupMenuItem::new(t.clear_selection);
            menu.item(item.on_click(move |_, _, cx| {
                let _ = host.update(cx, |host, cx| host.clear_picked(cx));
            }))
        }
    })
}

fn project_menu<H: Host>(
    menu: PopupMenu,
    project: &Rc<ProjectMenu<H::Server>>,
    host: &WeakEntity<H>,
    window: &mut Window,
    cx: &mut App,
) -> PopupMenu {
    let t = t(cx);
    let label = |action| match action {
        ProjectAction::NewThread => t.new_thread,
        ProjectAction::NewThreadDefaults => t.new_thread_defaults,
        ProjectAction::Rename => t.rename,
        ProjectAction::ChangeFolder => t.change_folder,
        ProjectAction::Remove => t.remove_ellipsis,
    };
    let entries = project.entries().into_iter();
    entries.fold(menu, |menu, entry| match entry {
        ProjectEntry::Act(action) => {
            let (project, host) = (project.clone(), host.clone());
            let item = PopupMenuItem::new(label(action));
            menu.item(item.on_click(move |_, window, cx| {
                // The host outlives its menus.
                let _ = host.update(cx, |host, cx| {
                    host.act_on_project(&project, action, window, cx)
                });
            }))
        }
        ProjectEntry::Grouping => {
            let folder = project.folder.clone();
            let grouping = PopupMenu::build(window, cx, move |menu, _, cx| {
                grouping_menu(menu, &folder, cx)
            });
            menu.item(PopupMenuItem::submenu(t.grouping, grouping))
        }
        ProjectEntry::CopyPath => menu.item(copy(t.copy_path, project.folder.clone())),
        ProjectEntry::Reveal => menu.item(reveal(project.folder.clone(), cx)),
        ProjectEntry::Separator => menu.separator(),
    })
}

/// How the project in `folder` is grouped: as the setting says, or by a
/// choice of its own.
fn grouping_menu(menu: PopupMenu, folder: &str, cx: &App) -> PopupMenu {
    let t = t(cx);
    let settings = &prefs::get(cx).sidebar;
    let set = settings
        .grouping_overrides
        .get(&folder_key(folder))
        .copied();
    let choice = |label: String, mode: Option<Grouping>| {
        let folder = folder.to_owned();
        PopupMenuItem::new(label)
            .checked(set == mode)
            .on_click(move |_, _, cx| {
                prefs::update_sidebar(cx, |sidebar| sidebar.set_grouping_for(&folder, mode))
            })
    };
    let global = (t.grouping_global)(grouping_label(settings.grouping, t));
    Grouping::ALL
        .into_iter()
        .fold(menu.item(choice(global, None)).separator(), |menu, mode| {
            menu.item(choice(grouping_label(mode, t).to_owned(), Some(mode)))
        })
}
