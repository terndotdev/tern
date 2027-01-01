use std::collections::HashSet;

use jiff::Timestamp;
use tern_connections::servers::ServerKey;
use tern_core::menus::thread_folder;
use tern_core::{Kept, Memo, Shared, Shell, Unique};
use tern_git::status_reads::{GitReads, Head};
use tern_protocol::ids::ThreadId;
use tern_protocol::shell::ThreadShell;
use tern_sidebar::hover_card::{Branch, Checkout};
use tern_sidebar::order::{Arrangement, ListRow};
use tern_sidebar::spot::{Around, Place, Spot, Spots};

use super::super::SidebarPrefs;
use super::Server;
use super::rows::Touched;

/// The sidebar's list of a server. It is worked out again only where something of it may be
/// another, which costs as much as that and not as much as the list is long.
pub(super) struct Listed {
    spots: Kept<Spots>,
    /// `None` until they were first worked out.
    as_of: Option<AsOf>,
    /// When the first of its snoozed threads is no longer snoozed, if one ever is not.
    wakes: Option<Timestamp>,
    /// The latest time by which a thread was placed as snoozed or not.
    looked: Timestamp,
    rows: Memo<ListedBy, Shared<Vec<ListRow>>>,
}

type ListedBy = (Kept<Spots>, Kept<Arrangement>);

/// What the spots were worked out by besides the rows and the time.
#[derive(PartialEq)]
struct AsOf {
    prefs: Unique,
    query: Unique,
    /// As of which branch the folders of its threads are known. `None` for a server that is
    /// not asked for them.
    branches: Option<Option<Unique>>,
    /// Where its threads without a project are.
    no_project: Option<String>,
}

/// What the lists of all servers go by besides the rows of each.
#[derive(Clone, Copy)]
pub(in super::super) struct AroundLists<'a> {
    pub(in super::super) prefs: &'a Kept<SidebarPrefs>,
    pub(in super::super) query: &'a Kept<String>,
    pub(in super::super) arrangement: &'a Kept<Arrangement>,
    pub(in super::super) time: Timestamp,
    /// Whether the threads whose snooze is over by that time are back in the list now.
    pub(in super::super) wakes: bool,
}

impl Listed {
    pub(super) fn new() -> Self {
        Self {
            spots: Kept::default(),
            as_of: None,
            wakes: None,
            looked: Timestamp::MIN,
            rows: Memo::new(|(spots, arrangement)| {
                Shared::new(spots.get().rows(arrangement.get()))
            }),
        }
    }

    pub(super) fn spots(&self) -> &Kept<Spots> {
        &self.spots
    }

    /// Has the spots be those of `shell` again, of which `touched` may be another, and
    /// another value only where one differs.
    fn follow(
        &mut self,
        shell: &Shell,
        touched: Touched,
        around: &Around<'_>,
        as_of: AsOf,
        wakes: bool,
    ) {
        // The computer's clock can go back, by which a thread is snoozed again.
        let goes_back = wakes && around.now < self.looked;
        self.looked = if goes_back {
            around.now
        } else {
            self.looked.max(around.now)
        };
        let same = !goes_back && self.as_of.as_ref() == Some(&as_of);
        self.as_of = Some(as_of);
        let mut again = match touched {
            Touched::Threads(threads) if same => threads,
            Touched::Threads(_) | Touched::All => return self.work_out(shell, around),
        };
        if wakes && self.wakes.is_some_and(|wakes| wakes <= around.now) {
            again.extend(self.woken_by(around.now));
        }
        if again.is_empty() {
            return;
        }
        let mut rows = shell.threads.iter().filter(|row| again.contains(&row.id));
        if rows.all(|row| self.replace(row, around)) {
            self.note_wake();
        } else {
            self.work_out(shell, around);
        }
    }

    fn work_out(&mut self, shell: &Shell, around: &Around<'_>) {
        let spots = Spots::of(shell, around);
        if spots != *self.spots.get() {
            *self.spots.change() = spots;
        }
        self.note_wake();
    }

    /// Takes in the spot of `row`. `false` where there are more or fewer by it.
    fn replace(&mut self, row: &ThreadShell, around: &Around<'_>) -> bool {
        let mut threads = self.spots.get().threads.iter();
        let at = threads.position(|spot| spot.id == row.id);
        match (at, Spot::of(row, around)) {
            (Some(at), Some(spot)) => {
                if self.spots.get().threads[at] != spot {
                    self.spots.change().threads[at] = spot;
                }
                true
            }
            (None, None) => true,
            (Some(_), None) | (None, Some(_)) => false,
        }
    }

    /// The threads that are listed as snoozed, and are not by `now`.
    fn woken_by(&self, now: Timestamp) -> HashSet<ThreadId> {
        let snoozes = self.snoozes().filter(|(_, until)| *until <= now);
        snoozes.map(|(thread, _)| thread.clone()).collect()
    }

    /// The snoozed threads and until when they are. One that is for good has no such time.
    fn snoozes(&self) -> impl Iterator<Item = (&ThreadId, Timestamp)> {
        self.spots.get().threads.iter().filter_map(|spot| {
            let Place::Snoozed(Some(until), _) = &spot.place else {
                return None;
            };
            Some((&spot.id, until.parse().ok()?))
        })
    }

    fn note_wake(&mut self) {
        self.wakes = self.snoozes().map(|(_, until)| until).min();
    }
}

impl Server {
    /// Its rows in the sidebar, by what is `around` now. `git` has the branches of its
    /// folders while it is asked for them.
    pub(in super::super) fn list(
        &mut self,
        key: &ServerKey,
        around: AroundLists<'_>,
        git: Option<&GitReads>,
    ) -> Shared<Vec<ListRow>> {
        self.follow_spots(key, around, git);
        let listed = &mut self.listed;
        let rows = listed.rows.of((&listed.spots, around.arrangement));
        rows.clone()
    }

    /// The same of what places its rows alone.
    pub(in super::super) fn follow_spots(
        &mut self,
        key: &ServerKey,
        around: AroundLists<'_>,
        git: Option<&GitReads>,
    ) {
        let AroundLists {
            prefs,
            query,
            arrangement: _,
            time,
            wakes,
        } = around;
        let config = self.config.get().as_ref();
        let no_project = config.and_then(|config| config.scratch_workspace_root.clone());
        let as_of = AsOf {
            prefs: prefs.revision(),
            query: query.revision(),
            branches: git.map(GitReads::heads_as_of),
            no_project,
        };
        let touched = self.rows.take_unlisted();
        // Apart from the rest, so that the branches can be read while it changes.
        let mut listed = std::mem::replace(&mut self.listed, Listed::new());
        let has_branch = |thread: &ThreadShell| {
            let checkout = self.checkout(thread, git);
            Branch::of(thread, checkout).is_some()
        };
        let around = Around {
            origin: key.origin(),
            settings: &prefs.get().settings,
            query: query.get(),
            now: time,
            has_branch: &has_branch,
        };
        listed.follow(self.shell(), touched, &around, as_of, wakes);
        self.listed = listed;
    }

    /// What places its rows, as the sidebar's list last went by it.
    pub(in super::super) fn spots(&self) -> &Kept<Spots> {
        self.listed.spots()
    }

    /// What the folder of `thread` has checked out, as far as `git` knows. That has the
    /// folders of the server on screen alone, while it is connected.
    pub(in super::super) fn checkout<'a>(
        &self,
        thread: &ThreadShell,
        git: Option<&'a GitReads>,
    ) -> Checkout<'a> {
        // A thread without a project works in a plain folder, whose missing
        // branch is nothing to tell of.
        let Some(git) = git.filter(|_| !self.is_without_project(thread)) else {
            return Checkout::RecordedOnly;
        };
        let Some(folder) = thread_folder(thread, &self.shell().projects) else {
            return Checkout::RecordedOnly;
        };
        match git.head(folder) {
            None => Checkout::Reading,
            Some(Head::Branch(branch)) => Checkout::Branch(branch),
            Some(Head::Detached) => Checkout::Detached,
            Some(Head::Unavailable) => Checkout::Unavailable,
        }
    }
}
