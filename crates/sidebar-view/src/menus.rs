//! The sidebar's menus: a thread's, the picked threads' and a project's. The
//! app says what they offer and does what they ask, through [`Host`].

use std::path::Path;
use std::rc::Rc;

use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jiff::ZonedDateTime;
use tern_core::paths::key as folder_key;
use tern_protocol::ids::{ProjectId, ThreadId};
use tern_protocol::shell::{ProjectShell, ThreadShell};
use tern_protocol::thread_links::ThreadLink;
use tern_sidebar::menus::{Bulk, Change, Offers, ReadMark};
use tern_sidebar::settings::Grouping;
use tern_sidebar::snooze;
use tern_ui::text::locale;

use crate::prefs;
use crate::settings::grouping_label;
use crate::text::t;

/// Builds a menu as it opens.
pub(crate) type Menu = Rc<dyn Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu>;

/// What a thread's menu shows, read when its row is drawn.
#[derive(Debug, Clone)]
pub struct ThreadMenu {
    pub id: ThreadId,
    pub title: SharedString,
    pub offers: Offers,
    /// Whether its title is being written anew.
    pub regenerating: bool,
    pub link: ThreadLink,
    /// The provider's own id of the conversation, known for the open thread.
    pub session: Option<SharedString>,
    /// Whether the server runs on this computer, so its folders open here.
    pub local: bool,
}

/// What a thread's menu asks the host to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ThreadAction {
    Change(Change),
    MoveUp,
    MoveDown,
    Settle,
    MoveToProject(ProjectId),
    ToggleMute,
    Rename,
    RegenerateTitle,
    Delete,
}

/// The picked threads, and which of them each action changes.
#[derive(Debug, Clone)]
pub struct Picked {
    pub count: usize,
    pub bulk: Bulk,
}

/// What the picked threads' menu asks the host to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickedAction {
    MarkRead,
    MarkUnread,
    Settle,
    Archive,
}

/// What a project's menu shows, read when its header is drawn. `S` names a
/// server.
#[derive(Debug, Clone)]
pub struct ProjectMenu<S> {
    pub server: S,
    pub id: ProjectId,
    pub title: SharedString,
    pub folder: SharedString,
    /// Whether the server runs on this computer, so its folders open here.
    pub local: bool,
    /// Whether the folder is the user's own. That of threads without a project
    /// is the server's.
    pub movable: bool,
}

/// What a project's menu asks the host to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectAction {
    NewThread,
    /// Opens what the project's new threads start with.
    NewThreadDefaults,
    Rename,
    /// Points the project at the folder it was moved to.
    ChangeFolder,
    Remove,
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
fn copy(label: &'static str, text: impl Into<String>) -> PopupMenuItem {
    let text = text.into();
    PopupMenuItem::new(label).on_click(move |_, _, cx| {
        cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
    })
}

/// An item that shows `folder` in the system's file manager.
fn reveal(folder: impl Into<String>, cx: &App) -> PopupMenuItem {
    let folder = folder.into();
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
    let offers = &thread.offers;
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
    let change = |label: &'static str, change| item(label.into(), ThreadAction::Change(change));
    let act = |label: &'static str, action| item(label.into(), action);
    menu.when(!offers.settled, |menu| {
        menu.item(if offers.pinned {
            change(t.unpin, Change::Unpin)
        } else {
            change(t.pin, Change::Pin)
        })
    })
    .when(offers.can_move_up, |menu| {
        menu.item(act(t.move_up, ThreadAction::MoveUp))
    })
    .when(offers.can_move_down, |menu| {
        menu.item(act(t.move_down, ThreadAction::MoveDown))
    })
    .item(if offers.settled {
        change(t.unsettle, Change::Unsettle)
    } else {
        act(t.settle, ThreadAction::Settle)
    })
    .when(offers.snoozed, |menu| {
        menu.item(change(t.wake, Change::Wake))
    })
    .when(offers.snoozable, |menu| {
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
    })
    .when(!offers.destinations.is_empty(), |menu| {
        let (item, destinations) = (item.clone(), offers.destinations.clone());
        let projects = PopupMenu::build(window, cx, move |menu, _, _| {
            destinations.into_iter().fold(menu, |menu, (id, title)| {
                menu.item(item(title.into(), ThreadAction::MoveToProject(id)))
            })
        });
        menu.item(PopupMenuItem::submenu(t.move_to_project, projects))
    })
    .item(match offers.read_mark {
        ReadMark::MarkRead => change(t.mark_read, Change::MarkRead),
        ReadMark::MarkUnread => change(t.mark_unread, Change::MarkUnread),
    })
    .when_some(muted, |menu, muted| {
        menu.item(act(t.mute_notifications, ThreadAction::ToggleMute).checked(muted))
    })
    .separator()
    .map(|menu| {
        let thread = thread.clone();
        let copies = PopupMenu::build(window, cx, move |menu, _, _| {
            menu.item(copy(t.copy_title, thread.title.clone()))
                .item(copy(
                    t.copy_thread_link,
                    thread.link.markdown(&thread.title),
                ))
                .item(copy(t.copy_thread_id, thread.id.0.clone()))
                .when_some(thread.session.clone(), |menu, session| {
                    menu.item(copy(t.copy_session_id, session))
                })
                .when_some(thread.offers.folder.clone(), |menu, folder| {
                    menu.item(copy(t.copy_folder_path, folder))
                })
        });
        menu.item(PopupMenuItem::submenu(t.copy, copies))
    })
    .when_some(
        offers.folder.clone().filter(|_| thread.local),
        |menu, folder| menu.item(reveal(folder, cx)),
    )
    .separator()
    .item(act(t.rename, ThreadAction::Rename))
    .item(act(t.regenerate_title, ThreadAction::RegenerateTitle).disabled(thread.regenerating))
    .item(change(t.archive, Change::Archive))
    .separator()
    .item(act(t.delete_ellipsis, ThreadAction::Delete))
}

/// The menu of the picked threads.
fn picked_menu<H: Host>(
    menu: PopupMenu,
    picked: &Picked,
    host: &WeakEntity<H>,
    cx: &App,
) -> PopupMenu {
    let t = t(cx);
    let bulk = &picked.bulk;
    let item = |label: String, action: PickedAction| {
        let host = host.clone();
        PopupMenuItem::new(label).on_click(move |_, _, cx| {
            // The host outlives its menus.
            let _ = host.update(cx, |host, cx| host.act_on_picked(action, cx));
        })
    };
    menu.label((t.threads_selected)(picked.count))
        .when(!bulk.mark_read.is_empty(), |menu| {
            let label = (t.mark_read_count)(bulk.mark_read.len());
            menu.item(item(label, PickedAction::MarkRead))
        })
        .when(!bulk.mark_unread.is_empty(), |menu| {
            let label = (t.mark_unread_count)(bulk.mark_unread.len());
            menu.item(item(label, PickedAction::MarkUnread))
        })
        .when(!bulk.settle.is_empty(), |menu| {
            let label = (t.settle_count)(bulk.settle.len());
            menu.item(item(label, PickedAction::Settle))
        })
        .item(item(
            (t.archive_count)(bulk.archive.len()),
            PickedAction::Archive,
        ))
        .separator()
        .item({
            let host = host.clone();
            PopupMenuItem::new(t.clear_selection).on_click(move |_, _, cx| {
                let _ = host.update(cx, |host, cx| host.clear_picked(cx));
            })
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
    let item = |label: &'static str, action: ProjectAction| {
        let (project, host) = (project.clone(), host.clone());
        PopupMenuItem::new(label).on_click(move |_, window, cx| {
            // The host outlives its menus.
            let _ = host.update(cx, |host, cx| {
                host.act_on_project(&project, action, window, cx)
            });
        })
    };
    let folder = project.folder.clone();
    let grouping = PopupMenu::build(window, cx, move |menu, _, cx| {
        grouping_menu(menu, &folder, cx)
    });
    menu.item(item(t.new_thread, ProjectAction::NewThread))
        .item(item(
            t.new_thread_defaults,
            ProjectAction::NewThreadDefaults,
        ))
        .item(item(t.rename, ProjectAction::Rename))
        .when(project.movable, |menu| {
            menu.item(item(t.change_folder, ProjectAction::ChangeFolder))
        })
        .item(PopupMenuItem::submenu(t.grouping, grouping))
        .separator()
        .item(copy(t.copy_path, project.folder.clone()))
        .when(project.local, |menu| {
            menu.item(reveal(project.folder.clone(), cx))
        })
        .separator()
        .item(item(t.remove_ellipsis, ProjectAction::Remove))
}

/// How the project in `folder` is grouped: as the setting says, or by a
/// choice of its own.
fn grouping_menu(menu: PopupMenu, folder: &SharedString, cx: &App) -> PopupMenu {
    let t = t(cx);
    let settings = &prefs::get(cx).sidebar;
    let set = settings
        .grouping_overrides
        .get(&folder_key(folder))
        .copied();
    let choice = |label: String, mode: Option<Grouping>| {
        let folder = folder.clone();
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
