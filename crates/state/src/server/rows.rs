use std::collections::{HashMap, HashSet};

use tern_core::{Shell, Unique};
use tern_l10n::Locale;
use tern_protocol::ids::ThreadId;
use tern_protocol::shell::{ShellStreamItem, ThreadLocation, ThreadShell};
use tern_sidebar::no_project;

/// The projects and threads of a server, with which of them may be another since someone
/// looked. All that changes them is in here, so none can change unnoticed.
pub(super) struct Rows {
    shell: Shell,
    /// Another one each time the server changes a row.
    revision: Unique,
    /// Where each thread is in the shell.
    places: HashMap<ThreadId, usize>,
    /// Since the sidebar's list was worked out.
    unlisted: Touched,
    /// Since the folders were read whose branches the list shows.
    unread: Touched,
}

/// Which rows may be another than they were.
#[derive(Debug, PartialEq, Eq)]
pub(in super::super) enum Touched {
    /// These threads, which were there before.
    Threads(HashSet<ThreadId>),
    /// Any, and there can be more or fewer.
    All,
}

impl Touched {
    fn none() -> Self {
        Self::Threads(HashSet::new())
    }

    pub(in super::super) fn is_none(&self) -> bool {
        match self {
            Self::Threads(threads) => threads.is_empty(),
            Self::All => false,
        }
    }

    fn add(&mut self, thread: Option<&ThreadId>) {
        match (self, thread) {
            (Self::Threads(threads), Some(thread)) => {
                threads.insert(thread.clone());
            }
            (Self::All, Some(_)) => {}
            (touched, None) => *touched = Self::All,
        }
    }

    fn take(&mut self) -> Self {
        std::mem::replace(self, Self::none())
    }
}

impl Rows {
    pub(super) fn new() -> Self {
        Self {
            shell: Shell::default(),
            revision: Unique::fresh(),
            places: HashMap::new(),
            unlisted: Touched::All,
            unread: Touched::All,
        }
    }

    pub(super) fn shell(&self) -> &Shell {
        &self.shell
    }

    pub(super) fn revision(&self) -> Unique {
        self.revision
    }

    pub(super) fn thread(&self, thread: &ThreadId) -> Option<&ThreadShell> {
        self.shell.threads.get(*self.places.get(thread)?)
    }

    /// Takes in what the server sent, and tells whether a row changed.
    pub(super) fn apply(&mut self, item: ShellStreamItem) -> bool {
        let thread = self.updated_by(&item);
        let changed = self.shell.apply(item);
        if changed {
            self.revision = Unique::fresh();
            if thread.is_none() {
                let threads = self.shell.threads.iter().enumerate();
                self.places = threads.map(|(at, row)| (row.id.clone(), at)).collect();
            }
            self.touch(thread.as_ref());
        }
        changed
    }

    /// The thread that is there already and alone changes by `item`, if it is about one.
    fn updated_by(&self, item: &ShellStreamItem) -> Option<ThreadId> {
        let ShellStreamItem::ThreadUpdated {
            location: ThreadLocation::Active,
            thread,
            ..
        } = item
        else {
            return None;
        };
        self.thread(&thread.id).map(|row| row.id.clone())
    }

    fn touch(&mut self, thread: Option<&ThreadId>) {
        self.unlisted.add(thread);
        self.unread.add(thread);
    }

    /// Calls the No project, which has its threads in `folder`, what `locale` does.
    pub(super) fn name_no_project(&mut self, folder: Option<&str>, locale: Locale) {
        if no_project::name_in(&mut self.shell.projects, folder, locale) {
            self.touch(None);
        }
    }

    /// What the sidebar's list has to take in, once.
    pub(super) fn take_unlisted(&mut self) -> Touched {
        self.unlisted.take()
    }

    pub(super) fn unread(&self) -> &Touched {
        &self.unread
    }

    pub(super) fn take_unread(&mut self) -> Touched {
        self.unread.take()
    }
}
