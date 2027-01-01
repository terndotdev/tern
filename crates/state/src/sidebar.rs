//! The sidebar: what the user has it list, what they pick and where they go by it, and what
//! it says of the servers and of the threads they list.

use std::collections::BTreeSet;

use tern_connections::servers::{self, ServerKey};
use tern_core::panel::close_key::Press;
use tern_core::shell::Shelves;
use tern_git::status_reads::Head;
use tern_protocol::shell::ThreadShell;
use tern_sidebar::hover_card::Checkout;
use tern_sidebar::{Shelf, SidebarSettings};

use super::{Out, Server, State};

/// What the preferences keep of the sidebar's list.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SidebarPrefs {
    pub settings: SidebarSettings,
    /// The keys of the groups that the user folded.
    pub collapsed: BTreeSet<String>,
}

/// What changes the sidebar.
#[derive(Debug)]
pub enum SidebarChange {
    /// The preferences have this by now.
    Prefs(SidebarPrefs),
    /// The user puts the sidebar away for more room, or has it back.
    Hidden(bool),
    /// The user opens this shelf, or folds it.
    ToggleShelf(Shelf),
    /// How the press of the shortcut that renames the selected thread goes on.
    RenamePress(Press),
}

/// What lasts until the window closes, whichever server it works on.
pub(super) struct OfSidebar {
    prefs: SidebarPrefs,
    hidden: bool,
    /// Those that the user opened.
    shelves: Shelves,
    /// It waits for the key event that says whether the key repeats.
    rename_press: Press,
}

impl OfSidebar {
    pub(super) fn new(prefs: SidebarPrefs) -> Self {
        Self {
            prefs,
            hidden: false,
            shelves: Shelves::default(),
            rename_press: Press::default(),
        }
    }
}

impl State {
    pub(super) fn change_sidebar(&mut self, change: SidebarChange) -> Out {
        let out = Out::nothing();
        match change {
            SidebarChange::Prefs(prefs) => self.window.sidebar_mut().prefs = prefs,
            SidebarChange::Hidden(hidden) => self.window.sidebar_mut().hidden = hidden,
            SidebarChange::ToggleShelf(shelf) => {
                let open = shelf.of(&mut self.window.sidebar_mut().shelves);
                *open = !*open;
            }
            SidebarChange::RenamePress(press) => self.window.sidebar_mut().rename_press = press,
        }
        out
    }

    pub fn sidebar_prefs(&self) -> &SidebarPrefs {
        &self.window.sidebar().prefs
    }

    /// Whether the sidebar is put away.
    pub fn sidebar_hidden(&self) -> bool {
        self.window.sidebar().hidden
    }

    /// The shelves below the projects that the user opened.
    pub fn shelves(&self) -> Shelves {
        self.window.sidebar().shelves
    }

    /// How the press of the shortcut that renames the selected thread stands.
    pub fn rename_press(&self) -> Press {
        self.window.sidebar().rename_press
    }

    /// What the sidebar calls each server, in their order.
    pub fn server_names(&self) -> Vec<(ServerKey, String)> {
        let labels: Vec<_> = self
            .servers
            .iter()
            .map(|(key, server)| (key, server.label()))
            .collect();
        let names = servers::names(&labels);
        self.servers.keys().cloned().zip(names).collect()
    }

    /// What the sidebar calls the server at `key`, once the window follows it.
    pub fn server_name(&self, key: &ServerKey) -> Option<String> {
        let mut names = self.server_names().into_iter();
        names.find(|(named, _)| named == key).map(|(_, name)| name)
    }

    /// What the folder of `thread` has checked out, as far as it is known. Only the server
    /// on screen is asked for that, and only while it is connected.
    pub fn checkout_on(&self, server: &ServerKey, thread: &ThreadShell) -> Checkout<'_> {
        if self.servers.is_active(server) {
            self.checkout(thread)
        } else {
            Checkout::RecordedOnly
        }
    }

    /// The same of a thread of the server on screen.
    pub fn checkout(&self, thread: &ThreadShell) -> Checkout<'_> {
        let server = self.servers.active();
        let Some(server) = server.filter(|server| server.is_connected()) else {
            return Checkout::RecordedOnly;
        };
        // A thread without a project works in a plain folder, whose missing
        // branch is nothing to tell of.
        if server.is_without_project(thread) {
            return Checkout::RecordedOnly;
        }
        let projects = &server.shell().projects;
        let Some(folder) = tern_core::menus::thread_folder(thread, projects) else {
            return Checkout::RecordedOnly;
        };
        match self.git_head(folder) {
            None => Checkout::Reading,
            Some(Head::Branch(branch)) => Checkout::Branch(branch),
            Some(Head::Detached) => Checkout::Detached,
            Some(Head::Unavailable) => Checkout::Unavailable,
        }
    }
}

impl Server {
    /// The name it gives itself.
    fn label(&self) -> Option<&str> {
        let environment = self.config()?.environment.as_ref()?;
        environment.label.as_deref()
    }
}
