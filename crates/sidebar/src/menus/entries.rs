//! What the menus of a thread, of the picked threads and of a project list, in their
//! order, apart from their words and how they draw.

use tern_protocol::ids::{ProjectId, ThreadId};
use tern_protocol::thread_links::ThreadLink;

use super::{Bulk, Change, Offers, ReadMark};

/// A thread as its menu is about it.
#[derive(Debug, Clone)]
pub struct ThreadMenu {
    pub id: ThreadId,
    pub title: String,
    pub offers: Offers,
    /// Whether its title is being written anew.
    pub regenerating: bool,
    pub link: ThreadLink,
    /// The provider's own id of the conversation, known for the open thread.
    pub session: Option<String>,
    /// Whether the server runs on this computer, so its folders open here.
    pub local: bool,
    /// `Some(true)` when a No project thread can be turned into a project right now,
    /// `Some(false)` when it is offered but disabled while the thread works, and `None` when not
    /// offered (a regular project thread or an older server).
    pub turn_into_project: Option<bool>,
}

/// What a thread's menu asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ThreadAction {
    Change(Change),
    MoveUp,
    MoveDown,
    Settle,
    TurnIntoProject,
    MoveToProject(ProjectId),
    ToggleMute,
    Rename,
    RegenerateTitle,
    Delete,
}

/// An entry of a thread's menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ThreadEntry {
    Act(ThreadAction),
    /// The same for what is on or off now.
    Toggle {
        action: ThreadAction,
        on: bool,
    },
    /// The same for what cannot be asked for at the moment.
    Off(ThreadAction),
    /// The times to snooze it until ([`crate::snooze::presets`]), in a menu of their own.
    Snooze,
    /// The projects it can move to, by name, in a menu of their own.
    MoveToProject(Vec<(ProjectId, String)>),
    /// What of it can be copied, in a menu of its own.
    Copy(Vec<Copied>),
    /// Shows this folder in the system's file manager.
    Reveal(String),
    Separator,
}

/// What a menu copies of a thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Copied {
    Title(String),
    Link(String),
    Id(String),
    /// The id that its provider knows the conversation by.
    Session(String),
    Folder(String),
}

impl ThreadMenu {
    /// The entries, for a thread that is `muted` or not.
    pub fn entries(&self, muted: bool) -> Vec<ThreadEntry> {
        use ThreadAction as Action;
        let Self {
            id,
            title,
            offers,
            regenerating,
            link,
            session,
            local,
            turn_into_project,
        } = self;
        let Offers {
            pinned,
            can_move_up,
            can_move_down,
            settled,
            snoozed,
            snoozable,
            read_mark,
            destinations,
            folder,
        } = offers;
        let change = |change| ThreadEntry::Act(Action::Change(change));
        let when = |offered: &bool, action| offered.then_some(ThreadEntry::Act(action));

        let mut entries = Vec::new();
        entries
            .extend((!settled).then(|| change(if *pinned { Change::Unpin } else { Change::Pin })));
        entries.extend(when(can_move_up, Action::MoveUp));
        entries.extend(when(can_move_down, Action::MoveDown));
        entries.push(if *settled {
            change(Change::Unsettle)
        } else {
            ThreadEntry::Act(Action::Settle)
        });
        entries.extend(when(snoozed, Action::Change(Change::Wake)));
        entries.extend(snoozable.then_some(ThreadEntry::Snooze));
        if let Some(enabled) = *turn_into_project {
            entries.push(if enabled {
                ThreadEntry::Act(Action::TurnIntoProject)
            } else {
                ThreadEntry::Off(Action::TurnIntoProject)
            });
        }
        if !destinations.is_empty() {
            entries.push(ThreadEntry::MoveToProject(destinations.clone()));
        }
        entries.push(change(match read_mark {
            ReadMark::MarkRead => Change::MarkRead,
            ReadMark::MarkUnread => Change::MarkUnread,
        }));
        entries.push(ThreadEntry::Toggle {
            action: Action::ToggleMute,
            on: muted,
        });
        entries.push(ThreadEntry::Separator);
        let copied = [
            Some(Copied::Title(title.clone())),
            Some(Copied::Link(link.markdown(title))),
            Some(Copied::Id(id.0.clone())),
            session.clone().map(Copied::Session),
            folder.clone().map(Copied::Folder),
        ];
        entries.push(ThreadEntry::Copy(copied.into_iter().flatten().collect()));
        let here = folder.clone().filter(|_| *local);
        entries.extend(here.map(ThreadEntry::Reveal));
        entries.push(ThreadEntry::Separator);
        entries.push(ThreadEntry::Act(Action::Rename));
        entries.push(if *regenerating {
            ThreadEntry::Off(Action::RegenerateTitle)
        } else {
            ThreadEntry::Act(Action::RegenerateTitle)
        });
        entries.push(change(Change::Archive));
        entries.push(ThreadEntry::Separator);
        entries.push(ThreadEntry::Act(Action::Delete));
        entries
    }
}

/// What the picked threads' menu asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickedAction {
    MarkRead,
    MarkUnread,
    Settle,
    Archive,
}

/// An entry of the menu of the picked threads, under how many they are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickedEntry {
    /// Does this to as many of them as it changes.
    Act(PickedAction, usize),
    Separator,
    /// Drops the pick.
    Clear,
}

impl Bulk {
    /// The entries of the menu of the picked threads, of which each action changes those
    /// that are here.
    pub fn entries(&self) -> Vec<PickedEntry> {
        let Self {
            mark_read,
            mark_unread,
            settle,
            archive,
        } = self;
        let changes = |action, threads: &[ThreadId]| {
            (!threads.is_empty()).then_some(PickedEntry::Act(action, threads.len()))
        };
        let entries = [
            changes(PickedAction::MarkRead, mark_read),
            changes(PickedAction::MarkUnread, mark_unread),
            changes(PickedAction::Settle, settle),
            Some(PickedEntry::Act(PickedAction::Archive, archive.len())),
            Some(PickedEntry::Separator),
            Some(PickedEntry::Clear),
        ];
        entries.into_iter().flatten().collect()
    }
}

/// A project as its menu is about it. `S` names a server.
#[derive(Debug, Clone)]
pub struct ProjectMenu<S> {
    pub server: S,
    pub id: ProjectId,
    pub title: String,
    pub folder: String,
    /// Whether the server runs on this computer, so its folders open here.
    pub local: bool,
    /// Whether the folder is the user's own. That of threads without a project
    /// is the server's.
    pub movable: bool,
}

/// What a project's menu asks for.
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

/// An entry of a project's menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectEntry {
    Act(ProjectAction),
    /// How the project is grouped, in a menu of its own.
    Grouping,
    CopyPath,
    /// Shows its folder in the system's file manager.
    Reveal,
    Separator,
}

impl<S> ProjectMenu<S> {
    pub fn entries(&self) -> Vec<ProjectEntry> {
        let entries = [
            Some(ProjectEntry::Act(ProjectAction::NewThread)),
            Some(ProjectEntry::Act(ProjectAction::NewThreadDefaults)),
            Some(ProjectEntry::Act(ProjectAction::Rename)),
            self.movable
                .then_some(ProjectEntry::Act(ProjectAction::ChangeFolder)),
            Some(ProjectEntry::Grouping),
            Some(ProjectEntry::Separator),
            Some(ProjectEntry::CopyPath),
            self.local.then_some(ProjectEntry::Reveal),
            Some(ProjectEntry::Separator),
            Some(ProjectEntry::Act(ProjectAction::Remove)),
        ];
        entries.into_iter().flatten().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ThreadAction as Action;

    /// A thread that nothing was done with, in a folder of a server elsewhere.
    fn menu() -> ThreadMenu {
        let id = ThreadId("a".into());
        ThreadMenu {
            id: id.clone(),
            title: "Title".into(),
            offers: Offers {
                pinned: false,
                can_move_up: false,
                can_move_down: false,
                settled: false,
                snoozed: false,
                snoozable: true,
                read_mark: ReadMark::MarkUnread,
                destinations: Vec::new(),
                folder: Some("/project".into()),
            },
            regenerating: false,
            link: ThreadLink {
                environment: None,
                thread: id,
            },
            session: None,
            local: false,
            turn_into_project: None,
        }
    }

    fn copied(menu: &ThreadMenu) -> Vec<Copied> {
        let entries = menu.entries(false).into_iter();
        let mut copies = entries.filter_map(|entry| match entry {
            ThreadEntry::Copy(copied) => Some(copied),
            _ => None,
        });
        copies.next().expect("something can be copied")
    }

    #[test]
    fn a_title_that_is_being_written_cannot_be_asked_for_again() {
        let mut menu = menu();
        let ask = ThreadEntry::Act(Action::RegenerateTitle);
        let off = ThreadEntry::Off(Action::RegenerateTitle);
        assert!(menu.entries(false).contains(&ask));
        menu.regenerating = true;
        let entries = menu.entries(false);
        assert!(entries.contains(&off) && !entries.contains(&ask));
    }

    #[test]
    fn the_session_and_the_folder_are_copied_once_they_are_known() {
        let mut menu = menu();
        let of_all = [
            Copied::Title("Title".into()),
            Copied::Link(menu.link.markdown("Title")),
            Copied::Id("a".into()),
        ];
        let folder = Copied::Folder("/project".into());
        assert_eq!(copied(&menu), [&of_all[..], &[folder]].concat());
        menu.offers.folder = None;
        menu.session = Some("session".into());
        let session = Copied::Session("session".into());
        assert_eq!(copied(&menu), [&of_all[..], &[session]].concat());
    }

    #[test]
    fn a_folder_opens_only_on_the_computer_that_has_it() {
        let mut menu = menu();
        let reveal = ThreadEntry::Reveal("/project".into());
        assert!(!menu.entries(false).contains(&reveal));
        menu.local = true;
        assert!(menu.entries(false).contains(&reveal));

        let mut project = ProjectMenu {
            server: (),
            id: ProjectId("project".into()),
            title: "Project".into(),
            folder: "/project".into(),
            local: false,
            movable: true,
        };
        assert!(!project.entries().contains(&ProjectEntry::Reveal));
        project.local = true;
        assert!(project.entries().contains(&ProjectEntry::Reveal));
        // The folder of threads without a project is the server's to choose.
        let change = ProjectEntry::Act(ProjectAction::ChangeFolder);
        assert!(project.entries().contains(&change));
        project.movable = false;
        assert!(!project.entries().contains(&change));
    }

    #[test]
    fn the_mute_is_on_while_the_thread_is_muted() {
        let mute = |on| ThreadEntry::Toggle {
            action: Action::ToggleMute,
            on,
        };
        for muted in [true, false] {
            assert!(menu().entries(muted).contains(&mute(muted)));
        }
    }

    #[test]
    fn a_picked_action_is_listed_only_for_the_threads_it_changes() {
        let ids = |count: usize| vec![ThreadId("a".into()); count];
        let bulk = Bulk {
            mark_read: ids(0),
            mark_unread: ids(2),
            settle: ids(0),
            archive: ids(3),
        };
        let entries = [
            PickedEntry::Act(PickedAction::MarkUnread, 2),
            PickedEntry::Act(PickedAction::Archive, 3),
            PickedEntry::Separator,
            PickedEntry::Clear,
        ];
        assert_eq!(bulk.entries(), entries);
    }

    #[test]
    fn turn_into_project_shows_only_when_offered_and_is_off_while_working() {
        let mut menu = menu();
        let on = ThreadEntry::Act(Action::TurnIntoProject);
        let off = ThreadEntry::Off(Action::TurnIntoProject);
        assert!(!menu.entries(false).contains(&on) && !menu.entries(false).contains(&off));

        menu.turn_into_project = Some(true);
        assert!(menu.entries(false).contains(&on) && !menu.entries(false).contains(&off));

        menu.turn_into_project = Some(false);
        assert!(menu.entries(false).contains(&off) && !menu.entries(false).contains(&on));
    }
}
