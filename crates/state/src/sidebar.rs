//! The sidebar: what the user has it list, what they pick and where they go by it, and what
//! it says of the servers and of the threads they list.

use std::collections::BTreeSet;
use std::time::Duration;

use jiff::Timestamp;
use tern_connections::servers::{self, ServerKey};
use tern_conversation::find::query_for_snippet;
use tern_core::Instant;
use tern_core::panel::close_key::Press;
use tern_core::shell::Shelves;
use tern_git::status_reads::Head;
use tern_protocol::ids::{MessageId, ThreadId};
use tern_protocol::search::ThreadSearchMatch;
use tern_protocol::shell::ThreadShell;
use tern_sidebar::awaited::{Leaving, Origin};
use tern_sidebar::hover_card::Checkout;
use tern_sidebar::menus::{self, Bulk, PickedAction};
use tern_sidebar::rows::shelves_shown;
use tern_sidebar::search::{self, server_query};
use tern_sidebar::selection::Selection;
use tern_sidebar::{Listing, Shelf, ShellSidebar as _, SidebarSettings, View, command};

use super::{Out, Reply, Request, Server, ServerId, State};

/// What the preferences keep of the sidebar's list.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SidebarPrefs {
    pub settings: SidebarSettings,
    /// The keys of the groups that the user folded.
    pub collapsed: BTreeSet<String>,
}

/// What changes the sidebar, and what the user does there with the threads of the server on
/// screen.
#[derive(Debug)]
pub enum SidebarChange {
    /// The preferences have this by now.
    Prefs(SidebarPrefs),
    /// The user puts the sidebar away for more room, or has it back.
    Hidden(bool),
    /// The user opens this shelf, or folds it.
    ToggleShelf(Shelf),
    /// The user searches for this from now on.
    Search(String),
    /// The search has this while an input method composes some of it. That narrows the list
    /// already, and the messages are searched once it is all there.
    Composing(String),
    /// The server answered [`Request::SearchMessages`].
    Found {
        server: ServerId,
        query: String,
        matches: Vec<ThreadSearchMatch>,
    },
    /// The user clicks the row of `thread`.
    Clicked {
        thread: ThreadId,
        click: Click,
        /// The computer's time, by which a thread is snoozed or not. So it is below.
        time: Timestamp,
    },
    /// The user drops what they picked.
    ClearPicked,
    /// The user does this to those of the picked threads that it changes, which drops them.
    ActOnPicked(PickedAction),
    /// The user goes this many threads down the list, or up.
    Step { by: isize, time: Timestamp },
    /// The user goes to the thread that has this place in the list.
    Jump { to: usize, time: Timestamp },
    /// How the press of the shortcut that renames the selected thread goes on.
    RenamePress(Press),
}

/// What a click on a thread's row is for, which the keys held with it say.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Click {
    Open,
    /// Picks it beside the others, or no longer.
    Pick,
    /// Picks it and all from the last one picked up to it.
    PickTo,
}

/// The message by which the search found a thread: where find opens in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundMessage {
    /// What to find there.
    pub query: String,
    pub message: Option<MessageId>,
}

/// What lasts until the window closes, whichever server it works on.
pub(super) struct OfSidebar {
    prefs: SidebarPrefs,
    hidden: bool,
    /// Those that the user opened.
    shelves: Shelves,
    /// What the user searches for. Another server is searched for it too.
    query: String,
    /// It waits for the key event that says whether the key repeats.
    rename_press: Press,
}

impl OfSidebar {
    pub(super) fn new(prefs: SidebarPrefs) -> Self {
        Self {
            prefs,
            hidden: false,
            shelves: Shelves::default(),
            query: String::new(),
            rename_press: Press::default(),
        }
    }
}

/// What the sidebar has of the server on screen.
#[derive(Default)]
pub(super) struct PickedAndFound {
    picked: Selection,
    messages: MessageSearch,
}

impl PickedAndFound {
    /// When the server is asked for the messages with what the user typed.
    pub(super) fn asks_at(&self) -> Option<Instant> {
        self.messages.due.as_ref().map(|(at, _)| *at)
    }
}

/// The search of the server's messages, which goes along with that of the titles.
#[derive(Default)]
struct MessageSearch {
    /// What the server found last, and by which query.
    answered: Option<(String, Vec<ThreadSearchMatch>)>,
    /// What it is asked for next, once the user has not typed for long enough.
    due: Option<(Instant, String)>,
}

impl State {
    pub(super) fn change_sidebar(&mut self, change: SidebarChange, now: Instant) -> Out {
        let mut out = Out::nothing();
        match change {
            SidebarChange::Prefs(prefs) => self.window.sidebar_mut().prefs = prefs,
            SidebarChange::Hidden(hidden) => self.window.sidebar_mut().hidden = hidden,
            SidebarChange::ToggleShelf(shelf) => {
                let open = shelf.of(&mut self.window.sidebar_mut().shelves);
                *open = !*open;
            }
            SidebarChange::Search(query) => {
                self.window.sidebar_mut().query = query;
                self.search_messages(now);
            }
            SidebarChange::Composing(query) => self.window.sidebar_mut().query = query,
            SidebarChange::Found {
                server,
                query,
                matches,
            } => {
                // A slower answer to what was typed before is out of date.
                if self.on_screen_is(server)
                    && server_query(self.sidebar_query()).as_ref() == Some(&query)
                {
                    self.on_screen.sidebar_mut().messages.answered = Some((query, matches));
                }
            }
            SidebarChange::Clicked {
                thread,
                click,
                time,
            } => self.click(thread, click, time, now, &mut out),
            SidebarChange::ClearPicked => self.on_screen.sidebar_mut().picked.clear(),
            SidebarChange::ActOnPicked(action) => return self.act_on_picked(action, now),
            SidebarChange::Step { by, time } => {
                let thread = self.sidebar_listing(time).step(self.selected(), by);
                if thread.is_some() {
                    self.select(thread, now, &mut out);
                }
            }
            SidebarChange::Jump { to, time } => {
                let thread = self.sidebar_listing(time).threads().nth(to).cloned();
                if thread.is_some() {
                    self.select(thread, now, &mut out);
                }
            }
            SidebarChange::RenamePress(press) => self.window.sidebar_mut().rename_press = press,
        }
        out
    }

    fn click(
        &mut self,
        thread: ThreadId,
        click: Click,
        time: Timestamp,
        now: Instant,
        out: &mut Out,
    ) {
        // The open thread counts as picked only while the sidebar lists it.
        let listed = || {
            let order: Vec<ThreadId> = self.sidebar_listing(time).threads().cloned().collect();
            let open = self.selected().filter(|open| order.contains(open)).cloned();
            (order, open)
        };
        match click {
            Click::Open => {
                self.on_screen.sidebar_mut().picked.clear();
                let found = self.message_found_in(&thread);
                self.select(Some(thread), now, out);
                out.reply = found.map(Reply::FindAt);
            }
            Click::Pick => {
                let (_, open) = listed();
                let picked = &mut self.on_screen.sidebar_mut().picked;
                picked.toggle(&thread, open.as_ref());
            }
            Click::PickTo => {
                let (order, open) = listed();
                let picked = &mut self.on_screen.sidebar_mut().picked;
                picked.extend_to(&thread, &order, open.as_ref());
            }
        }
    }

    fn act_on_picked(&mut self, action: PickedAction, now: Instant) -> Out {
        let Bulk {
            mark_read,
            mark_unread,
            settle,
            archive,
        } = self.picked_bulk();
        let read: Vec<_> = mark_read
            .iter()
            .filter_map(|thread| self.row(thread))
            .map(menus::mark_read)
            .collect();
        self.on_screen.sidebar_mut().picked.clear();
        self.on_screen.fail(None);
        let commands: Vec<_> = match action {
            PickedAction::MarkRead => read,
            PickedAction::MarkUnread => mark_unread.into_iter().map(command::mark_unread).collect(),
            PickedAction::Settle => return self.settle(settle, Origin::Sidebar, now),
            PickedAction::Archive => archive.into_iter().map(command::archive_thread).collect(),
        };
        let mut out = Out::nothing();
        for command in commands {
            self.send(command, Origin::Sidebar, now, &mut out);
        }
        out
    }

    /// Drops the picked threads that the server on screen no longer lists.
    pub(super) fn prune_picked(&mut self) {
        if let Some(server) = self.servers.active() {
            let threads = &server.shell().threads;
            let listed = |id: &ThreadId| threads.iter().any(|row| &row.id == id);
            self.on_screen.sidebar_mut().picked.retain(listed);
        }
    }

    /// Has the messages of the server on screen searched for what the sidebar searches for,
    /// once the user has paused, unless it just answered that.
    pub(super) fn search_messages(&mut self, now: Instant) {
        let query = server_query(self.sidebar_query());
        let messages = &mut self.on_screen.sidebar_mut().messages;
        messages.due = None;
        let Some(query) = query else {
            messages.answered = None;
            return;
        };
        let answered = messages.answered.as_ref();
        if answered.is_none_or(|(answered, _)| *answered != query) {
            let pause = Duration::from_millis(search::DEBOUNCE_MS);
            messages.due = Some((now + pause, query));
        }
    }

    /// Asks for what the user typed, once it is time.
    pub(super) fn ask_messages(&mut self, now: Instant, out: &mut Out) {
        let messages = &mut self.on_screen.sidebar_mut().messages;
        let due = messages.due.take_if(|(at, _)| *at <= now);
        if let (Some((_, query)), Some(server)) = (due, self.servers.active()) {
            let server = server.id();
            out.requests.push(Request::SearchMessages { server, query });
        }
    }

    /// The threads to list for their messages, which the search of the titles misses.
    pub fn found_in_messages(&self) -> Vec<&ThreadShell> {
        let Some(server) = self.servers.active() else {
            return Vec::new();
        };
        let answered = self.on_screen.sidebar().messages.answered.as_ref();
        search::found(server.shell(), self.sidebar_query(), answered)
    }

    /// The message for which the sidebar lists `thread`, if it is for one.
    fn message_found_in(&self, thread: &ThreadId) -> Option<FoundMessage> {
        let mut listed = self.found_in_messages().into_iter();
        listed.find(|listed| &listed.id == thread)?;
        let (_, matches) = self.on_screen.sidebar().messages.answered.as_ref()?;
        let found = matches.iter().find(|found| &found.thread_id == thread)?;
        Some(FoundMessage {
            query: query_for_snippet(&found.snippet, self.sidebar_query()),
            message: found.message_id.clone(),
        })
    }

    /// Goes to the thread after the one on screen, which the server settled, or to a new one
    /// in its project when no other is open.
    pub(super) fn open_after(
        &mut self,
        settled: &Leaving,
        time: Timestamp,
        now: Instant,
        out: &mut Out,
    ) {
        let Some(server) = self.servers.active() else {
            return;
        };
        match settled.next(server.shell(), &self.sidebar_view(time)) {
            Some(next) => self.select(Some(next), now, out),
            None => self.open_draft(settled.project().clone(), false, now, out),
        }
    }

    /// What the list of the server on screen goes by besides its rows.
    fn sidebar_view(&self, time: Timestamp) -> View<'_> {
        let OfSidebar {
            prefs: SidebarPrefs {
                settings,
                collapsed,
            },
            hidden: _,
            shelves,
            query,
            rename_press: _,
        } = self.window.sidebar();
        View {
            origin: self.servers.active_key().map_or("", ServerKey::origin),
            settings,
            query,
            shelves: shelves_shown(*shelves, query),
            collapsed,
            now: time,
        }
    }

    /// The list of the server on screen at `time`, by which the shortcuts go through it.
    pub fn sidebar_listing(&self, time: Timestamp) -> Listing {
        let server = self.servers.active();
        let listing = server.map(|server| server.shell().sidebar(&self.sidebar_view(time)));
        listing.unwrap_or_default()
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

    /// What the user searches the sidebar for.
    pub fn sidebar_query(&self) -> &str {
        &self.window.sidebar().query
    }

    /// How the press of the shortcut that renames the selected thread stands.
    pub fn rename_press(&self) -> Press {
        self.window.sidebar().rename_press
    }

    /// The threads of the server on screen that the user picked, for one action on all.
    pub fn picked(&self) -> &Selection {
        &self.on_screen.sidebar().picked
    }

    /// Which of the picked threads each action changes.
    pub fn picked_bulk(&self) -> Bulk {
        let picked = self.picked().threads().iter();
        menus::bulk(picked.filter_map(|thread| self.row(thread)))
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
