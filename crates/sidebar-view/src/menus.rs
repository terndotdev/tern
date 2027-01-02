//! How the sidebar's menus draw: a thread's, the picked threads' and a project's.
//! `tern_sidebar::menus` says what each lists, and the app what that goes by as it opens. The
//! app hears what the user [asks](Ask) for there.

use std::path::Path;
use std::rc::Rc;

use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::*;
use jiff::ZonedDateTime;
use tern_core::paths::key as folder_key;
use tern_protocol::ids::{ProjectId, ThreadId};
use tern_sidebar::menus::{
    Bulk, Change, Copied, PickedAction, PickedEntry, ProjectAction, ProjectEntry, ProjectMenu,
    ThreadAction, ThreadEntry, ThreadMenu,
};
use tern_sidebar::settings::Grouping;
use tern_sidebar::snooze;
use tern_ui::Sends;
use tern_ui::text::locale;

use crate::prefs;
use crate::settings::grouping_label;
use crate::text::{Text, t};

/// What the menu of a thread's row is about. `S` names a server.
pub enum OfThread<S> {
    /// The thread, which is on this server and muted or not.
    Thread {
        server: S,
        menu: ThreadMenu,
        muted: bool,
    },
    /// The picked threads, when it is one of them, and which of them each action changes.
    Picked { count: usize, bulk: Bulk },
}

/// What a menu asks for.
#[derive(Debug, Clone)]
pub enum Ask<S> {
    Thread {
        server: S,
        thread: ThreadId,
        title: String,
        action: ThreadAction,
    },
    /// To do this to those of the picked threads that it changes, which drops them.
    Picked(PickedAction),
    ClearPicked,
    Project {
        server: S,
        project: ProjectId,
        title: String,
        action: ProjectAction,
    },
}

/// Gives what a menu is about as it opens. There is nothing once what it is of has gone.
pub(crate) type Reads<T> = Rc<dyn Fn(&App) -> Option<T>>;

/// Builds a menu as it opens.
pub(crate) type Menu = Rc<dyn Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu>;

/// The menu of a thread's row: the picked threads' when it is one of them.
pub(crate) fn of_thread<S: Clone + 'static>(read: Reads<OfThread<S>>, asks: Sends<Ask<S>>) -> Menu {
    Rc::new(move |popup, window, cx| match read(cx) {
        Some(OfThread::Thread {
            server,
            menu,
            muted,
        }) => thread_menu(popup, &server, &menu, muted, &asks, window, cx),
        Some(OfThread::Picked { count, bulk }) => picked_menu(popup, count, &bulk, &asks, cx),
        None => popup,
    })
}

/// The menu of a project's header, on right-click and behind its ⋯ button.
pub(crate) fn of_project<S: Clone + 'static>(
    read: Reads<ProjectMenu<S>>,
    asks: Sends<Ask<S>>,
) -> Menu {
    Rc::new(move |popup, window, cx| match read(cx) {
        Some(project) => project_menu(popup, &project, &asks, window, cx),
        None => popup,
    })
}

/// An item that asks for `ask`.
fn asking<S: Clone + 'static>(
    label: impl Into<SharedString>,
    ask: Ask<S>,
    asks: &Sends<Ask<S>>,
) -> PopupMenuItem {
    let asks = asks.clone();
    PopupMenuItem::new(label).on_click(move |_, _, cx| asks.send(ask.clone(), cx))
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
fn thread_menu<S: Clone + 'static>(
    menu: PopupMenu,
    server: &S,
    thread: &ThreadMenu,
    muted: bool,
    asks: &Sends<Ask<S>>,
    window: &mut Window,
    cx: &mut App,
) -> PopupMenu {
    let t = t(cx);
    let item = {
        let (server, asks) = (server.clone(), asks.clone());
        let (thread, title) = (thread.id.clone(), thread.title.clone());
        move |label: SharedString, action: ThreadAction| {
            let ask = Ask::Thread {
                server: server.clone(),
                thread: thread.clone(),
                title: title.clone(),
                action,
            };
            asking(label, ask, &asks)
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
        ThreadAction::TurnIntoProject => t.turn_into_project,
        ThreadAction::MoveToProject(_) => t.move_to_project,
        ThreadAction::ToggleMute => t.mute_notifications,
        ThreadAction::Rename => t.rename,
        ThreadAction::RegenerateTitle => t.regenerate_title,
        ThreadAction::Delete => t.delete_ellipsis,
    }
}

/// The menu of the picked threads.
fn picked_menu<S: Clone + 'static>(
    menu: PopupMenu,
    count: usize,
    bulk: &Bulk,
    asks: &Sends<Ask<S>>,
    cx: &App,
) -> PopupMenu {
    let t = t(cx);
    let label = |action, count| match action {
        PickedAction::MarkRead => (t.mark_read_count)(count),
        PickedAction::MarkUnread => (t.mark_unread_count)(count),
        PickedAction::Settle => (t.settle_count)(count),
        PickedAction::Archive => (t.archive_count)(count),
    };
    let menu = menu.label((t.threads_selected)(count));
    let entries = bulk.entries().into_iter();
    entries.fold(menu, |menu, entry| match entry {
        PickedEntry::Act(action, count) => {
            menu.item(asking(label(action, count), Ask::Picked(action), asks))
        }
        PickedEntry::Separator => menu.separator(),
        PickedEntry::Clear => menu.item(asking(t.clear_selection, Ask::ClearPicked, asks)),
    })
}

fn project_menu<S: Clone + 'static>(
    menu: PopupMenu,
    project: &ProjectMenu<S>,
    asks: &Sends<Ask<S>>,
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
            let ask = Ask::Project {
                server: project.server.clone(),
                project: project.id.clone(),
                title: project.title.clone(),
                action,
            };
            menu.item(asking(label(action), ask, asks))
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
