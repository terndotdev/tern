//! The sidebar: what the user has it list, what they pick and where they go by it, and what
//! it says of the servers and of the threads they list.

use std::collections::BTreeSet;
use std::time::Duration;

use jiff::Timestamp;
use tern_connections::servers::{self, ServerKey};
use tern_conversation::find::query_for_snippet;
use tern_core::panel::close_key::Press;
use tern_core::shell::Shelves;
use tern_core::{Instant, Kept, Memo, Shared, Unique};
use tern_protocol::ids::{MessageId, ThreadId};
use tern_protocol::search::ThreadSearchMatch;
use tern_protocol::shell::ThreadShell;
use tern_sidebar::awaited::{Leaving, Origin};
use tern_sidebar::hover_card::Checkout;
use tern_sidebar::menus::{self, Bulk, PickedAction};
use tern_sidebar::order::Arrangement;
use tern_sidebar::rows::{FoundRow, List, ServerList};
use tern_sidebar::search::{self, server_query};
use tern_sidebar::selection::Selection;
use tern_sidebar::spot::{Around, Spots};
use tern_sidebar::{Listing, Shelf, ShellSidebar as _, SidebarSettings, View, command};

use super::on_link::OnLink;
use super::server::AroundLists;
use super::{Out, Reply, Request, Server, ServerId, ServerStatus, State};

mod shown;

pub(super) use shown::is_on_this_computer;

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
    prefs: Kept<SidebarPrefs>,
    hidden: bool,
    /// Those that the user opened.
    shelves: Shelves,
    /// What the user searches for. Another server is searched for it too.
    query: Kept<String>,
    /// It waits for the key event that says whether the key repeats.
    rename_press: Press,
    /// How the list is arranged by those. It is another value only as it differs.
    arrangement: Kept<Arrangement>,
    /// Another one each time a server says something by which the list may be another.
    news: Unique,
    /// As of what the snoozes were last looked at that end by themselves.
    looked: Option<Looked>,
}

/// A thread that is snoozed comes back to the list as the minute passes after its time, or
/// earlier as the list may be another anyway.
#[derive(PartialEq)]
struct Looked {
    minute: i64,
    news: Unique,
    active: Option<ServerKey>,
    prefs: Unique,
    query: Unique,
    arrangement: Unique,
    found: Unique,
}

impl OfSidebar {
    pub(super) fn new(prefs: SidebarPrefs) -> Self {
        let mut sidebar = Self {
            prefs: Kept::new(prefs),
            hidden: false,
            shelves: Shelves::default(),
            query: Kept::default(),
            rename_press: Press::default(),
            arrangement: Kept::default(),
            news: Unique::fresh(),
            looked: None,
        };
        sidebar.arrange();
        sidebar
    }

    /// Notes that a server said something by which the list may be another.
    pub(super) fn note_news(&mut self) {
        self.news = Unique::fresh();
    }

    fn search(&mut self, query: String) {
        if *self.query.get() != query {
            *self.query.change() = query;
            self.arrange();
        }
    }

    /// Takes in how the list is arranged, after something of it changed.
    fn arrange(&mut self) {
        let SidebarPrefs {
            settings,
            collapsed,
        } = self.prefs.get();
        let arrangement = Arrangement {
            orders: settings.orders().cloned(),
            collapsed: collapsed.clone(),
            shelves: self.shelves,
            searching: !self.query.get().trim().is_empty(),
            layout: settings.row_layout.clone(),
        };
        if arrangement != *self.arrangement.get() {
            *self.arrangement.change() = arrangement;
        }
    }

    fn around(&self, time: Timestamp, wakes: bool) -> AroundLists<'_> {
        AroundLists {
            prefs: &self.prefs,
            query: &self.query,
            arrangement: &self.arrangement,
            time,
            wakes,
        }
    }
}

/// What the sidebar has of the server on screen.
pub(super) struct PickedAndFound {
    picked: Selection,
    messages: MessageSearch,
    /// The rows of the threads that were found by their messages.
    found: Memo<FoundBy, Shared<Vec<FoundRow>>>,
    /// Stands in for those of a server while there is none.
    no_spots: Kept<Spots>,
}

/// What a server answered last, with what it was asked for.
type Answered = Option<(String, Vec<ThreadSearchMatch>)>;
type FoundBy = (
    (Kept<Spots>, Kept<Answered>),
    (Kept<String>, Kept<Arrangement>),
);

impl PickedAndFound {
    pub(super) fn none() -> Self {
        Self {
            picked: Selection::default(),
            messages: MessageSearch::default(),
            found: Memo::new(|((spots, answered), (query, arrangement))| {
                let found = search::found(spots.get(), query.get(), answered.get().as_ref());
                let layout = &arrangement.get().layout;
                let rows = found.into_iter().map(|spot| FoundRow {
                    id: spot.id.clone(),
                    lines: spot.shows.line_count(layout, false),
                });
                Shared::new(rows.collect())
            }),
            no_spots: Kept::default(),
        }
    }

    /// What the server answered last of its messages.
    #[cfg(test)]
    pub(super) fn answered(&self) -> Option<&(String, Vec<ThreadSearchMatch>)> {
        self.messages.answered.get().as_ref()
    }

    /// When the server is asked for the messages with what the user typed.
    pub(super) fn asks_at(&self) -> Option<Instant> {
        self.messages.due.as_ref().map(|(at, _)| *at)
    }
}

/// The search of the server's messages, which goes along with that of the titles.
#[derive(Default)]
struct MessageSearch {
    /// What the server found last, and by which query.
    answered: Kept<Answered>,
    /// What it is asked for next, once the user has not typed for long enough.
    due: Option<(Instant, String)>,
}

impl State {
    pub(super) fn change_sidebar(&mut self, change: SidebarChange, now: Instant) -> Out {
        let mut out = Out::nothing();
        match change {
            SidebarChange::Prefs(prefs) => {
                let sidebar = self.window.sidebar_mut();
                *sidebar.prefs.change() = prefs;
                sidebar.arrange();
            }
            SidebarChange::Hidden(hidden) => self.window.sidebar_mut().hidden = hidden,
            SidebarChange::ToggleShelf(shelf) => {
                let sidebar = self.window.sidebar_mut();
                let open = shelf.of(&mut sidebar.shelves);
                *open = !*open;
                sidebar.arrange();
            }
            SidebarChange::Search(query) => {
                self.window.sidebar_mut().search(query);
                self.search_messages(now);
            }
            SidebarChange::Composing(query) => self.window.sidebar_mut().search(query),
            SidebarChange::Found {
                server,
                query,
                matches,
            } => {
                // A slower answer to what was typed before is out of date.
                if self.on_screen_is(server)
                    && server_query(self.sidebar_query()).as_ref() == Some(&query)
                {
                    let messages = &mut self.on_screen.sidebar_mut().messages;
                    *messages.answered.change() = Some((query, matches));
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
            if messages.answered.get().is_some() {
                *messages.answered.change() = None;
            }
            return;
        };
        let answered = messages.answered.get().as_ref();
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

    /// The message for which the sidebar lists `thread`, if it is for one.
    fn message_found_in(&self, thread: &ThreadId) -> Option<FoundMessage> {
        let answered = self.on_screen.sidebar().messages.answered.get().as_ref()?;
        let (key, server) = self.servers.active_key().zip(self.servers.active())?;
        // As the rows are by now, which the list may not have been drawn by yet.
        let around = Around {
            origin: key.origin(),
            settings: &self.sidebar_prefs().settings,
            query: self.sidebar_query(),
            now: Timestamp::UNIX_EPOCH,
            has_branch: &|_| false,
        };
        let spots = Spots::of(server.shell(), &around);
        let mut listed = search::found(&spots, self.sidebar_query(), Some(answered)).into_iter();
        listed.find(|spot| &spot.id == thread)?;
        let (_, matches) = answered;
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
        let SidebarPrefs {
            settings,
            collapsed,
        } = self.sidebar_prefs();
        View {
            origin: self.servers.active_key().map_or("", ServerKey::origin),
            settings,
            query: self.sidebar_query(),
            shelves: self.shelves(),
            collapsed,
            now: time,
        }
    }

    /// What the sidebar lists at `time`. Only what may be another since the last time is
    /// worked out again, and each part is the same value as then where nothing of it moved.
    pub fn sidebar(&mut self, time: Timestamp) -> List<ServerKey> {
        let wakes = self.looks_at_snoozes(time);
        let around = self.window.sidebar().around(time, wakes);
        let git = self.on_screen.on_link().map(OnLink::git);
        let active = self.servers.active_key().cloned();
        let keys: Vec<ServerKey> = self.servers.keys().cloned().collect();
        let several = keys.len() > 1;
        let mut servers = Vec::with_capacity(keys.len());
        for key in &keys {
            if let Some(server) = self.servers.get_mut(key) {
                let git = git.filter(|_| active.as_ref() == Some(key));
                let rows = server.list(key, around, git);
                let is_whole = server.status() == ServerStatus::Connected;
                servers.push(ServerList::new(key, several, is_whole, rows));
            }
        }
        let PickedAndFound {
            picked: _,
            messages,
            found,
            no_spots,
        } = self.on_screen.sidebar_mut();
        let spots = self.servers.active().map_or(&*no_spots, Server::spots);
        let (query, arrangement) = (around.query, around.arrangement);
        let found = found.of(((spots, &messages.answered), (query, arrangement)));
        List {
            active,
            servers,
            found: found.clone(),
        }
    }

    /// What places the rows of the server on screen at `time`.
    pub fn spots(&mut self, time: Timestamp) -> &Spots {
        let around = self.window.sidebar().around(time, false);
        let git = self.on_screen.on_link().map(OnLink::git);
        if let Some(key) = self.servers.active_key().cloned()
            && let Some(server) = self.servers.get_mut(&key)
        {
            server.follow_spots(&key, around, git);
        }
        let no_spots = &self.on_screen.sidebar().no_spots;
        self.servers.active().map_or(no_spots, Server::spots).get()
    }

    /// Whether the snoozes that are over by `time` end in the list now, which notes that
    /// they were looked at.
    fn looks_at_snoozes(&mut self, time: Timestamp) -> bool {
        let sidebar = self.window.sidebar();
        let looked = Looked {
            minute: time.as_second() / 60,
            news: sidebar.news,
            active: self.servers.active_key().cloned(),
            prefs: sidebar.prefs.revision(),
            query: sidebar.query.revision(),
            arrangement: sidebar.arrangement.revision(),
            found: self.on_screen.sidebar().messages.answered.revision(),
        };
        let looked = Some(looked);
        let looks = looked != sidebar.looked;
        self.window.sidebar_mut().looked = looked;
        looks
    }

    /// The list of the server on screen at `time`, by which the shortcuts go through it.
    pub fn sidebar_listing(&self, time: Timestamp) -> Listing {
        let server = self.servers.active();
        let listing = server.map(|server| server.shell().sidebar(&self.sidebar_view(time)));
        listing.unwrap_or_default()
    }

    pub fn sidebar_prefs(&self) -> &SidebarPrefs {
        self.window.sidebar().prefs.get()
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
        self.window.sidebar().query.get()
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
        let git = self.on_screen.on_link().map(OnLink::git);
        let git = git.filter(|_| self.servers.is_active(server));
        let server = self.servers.get(server);
        server.map_or(Checkout::RecordedOnly, |server| {
            server.checkout(thread, git)
        })
    }

    /// The same of a thread of the server on screen.
    pub fn checkout(&self, thread: &ThreadShell) -> Checkout<'_> {
        let git = self.on_screen.on_link().map(OnLink::git);
        let server = self.servers.active();
        server.map_or(Checkout::RecordedOnly, |server| {
            server.checkout(thread, git)
        })
    }
}

impl Server {
    /// The name it gives itself.
    fn label(&self) -> Option<&str> {
        let environment = self.config()?.environment.as_ref()?;
        environment.label.as_deref()
    }
}
