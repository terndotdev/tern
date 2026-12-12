//! The tree of a thread's folder, as upstream's Files surface keeps it
//! (`FileBrowserPanel`, `useDirectoryEntries` and `fileTreeExpansion` in
//! `upstream/apps/web/src/components/files`): the server lists a folder
//! when the user opens it, a folder whose only child is a folder shows as
//! one row with it, as Pierre's `flattenEmptyDirectories` draws it, and the
//! search box filters the tree to the paths that hold what it says, with
//! the server's matches from folders not listed yet.
//!
//! The tree says which folders to list and the view sends them; each answer
//! comes back with the ticket its request went with, so an answer a later
//! request overtook is dropped.

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};

use tern_protocol::project::{
    EntryKind, ListEntriesInput, ListEntriesResult, ProjectEntry, SEARCH_ENTRIES_QUERY_MAX_LENGTH,
    SearchEntriesInput, SearchEntriesResult,
};

use crate::order;

/// How many folders whose only child is a folder opening one opens below
/// it, as upstream's `MAX_FOLDERS_OPENED_WITH_PARENT`. A link to its own
/// parent lists itself as an only child without end.
pub const MAX_FOLDERS_OPENED_WITH_PARENT: u32 = 16;

/// How many matches the server's path search returns, as upstream asks.
pub const SEARCH_LIMIT: u32 = 200;

/// How long the search waits for the user to stop typing, as upstream's
/// `PROJECT_PATH_SEARCH_DEBOUNCE_MS`.
pub const SEARCH_DEBOUNCE_MS: u64 = 120;

/// A request's number, which its answer comes back with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Ticket(pub u64);

impl Ticket {
    fn next() -> Self {
        // A callback from a replaced tree can still arrive after the user
        // returns to the same root. Its ticket must remain distinct.
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(NEXT.fetch_add(1, AtomicOrdering::Relaxed))
    }
}

/// A folder to list: what to send, and the ticket its answer takes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listing {
    pub ticket: Ticket,
    pub input: ListEntriesInput,
}

impl Listing {
    /// The folder listed, relative to the tree's root.
    pub fn folder(&self) -> &str {
        &self.input.directory_path
    }
}

/// A file or folder the tree knows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// From the tree's root, with `/` between parts.
    pub path: String,
    pub folder: bool,
    /// Whether Git ignores it.
    pub ignored: bool,
}

impl Entry {
    fn from_server(entry: ProjectEntry) -> Self {
        Self {
            path: entry.path,
            folder: entry.kind == EntryKind::Directory,
            ignored: entry.ignored,
        }
    }

    pub fn name(&self) -> &str {
        name(&self.path)
    }
}

/// The last part of `path`.
pub fn name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// The folder that holds `path`, `""` for the root's children.
pub fn parent(path: &str) -> &str {
    path.rfind('/').map_or("", |at| &path[..at])
}

/// Every folder above `path`, nearest the root first, without the root.
fn ancestors(path: &str) -> impl Iterator<Item = &str> {
    path.match_indices('/').map(move |(at, _)| &path[..at])
}

fn compare(a: &Entry, b: &Entry) -> Ordering {
    order::compare(a.name(), a.folder, b.name(), b.folder)
}

/// One row the tree shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// What the row acts on: for folders shown as one row, the last of them.
    pub path: String,
    /// The name, or the names of folders shown as one row, joined by `/`.
    pub label: String,
    /// How many folders up to the root, which indents it.
    pub depth: usize,
    pub kind: RowKind,
    pub ignored: bool,
    /// Whether the search found it, which Pierre marks.
    pub matched: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowKind {
    File,
    Folder {
        open: bool,
        /// Its first listing is under way.
        loading: bool,
    },
}

impl Row {
    pub fn is_folder(&self) -> bool {
        matches!(self.kind, RowKind::Folder { .. })
    }

    pub fn is_open(&self) -> bool {
        matches!(self.kind, RowKind::Folder { open: true, .. })
    }
}

/// What the search box holds, and what the server found for it.
#[derive(Debug, Default)]
struct Search {
    /// As typed.
    text: String,
    /// The request for the text that is still out, or waits to go.
    pending: Option<Ticket>,
    answered: bool,
    /// The server's matches for `text`.
    found: Vec<Entry>,
    truncated: bool,
    error: Option<String>,
    /// Folders the user closed while searching, which the search opens.
    closed: HashSet<String>,
}

impl Search {
    /// What the server searches for, as upstream trims and cuts it.
    fn query(&self) -> String {
        self.text
            .trim()
            .chars()
            .take(SEARCH_ENTRIES_QUERY_MAX_LENGTH)
            .collect()
    }

    fn active(&self) -> bool {
        !self.text.trim().is_empty()
    }
}

/// What a key does in the tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    /// Return or Space: opens a file, or opens or closes a folder.
    Enter,
}

/// What the view does after a change to the tree.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Step {
    /// The folders to list.
    pub listings: Vec<Listing>,
    /// The file to open, by its path from the root.
    pub open: Option<String>,
}

impl From<Vec<Listing>> for Step {
    fn from(listings: Vec<Listing>) -> Self {
        Self {
            listings,
            open: None,
        }
    }
}

/// The tree of one folder.
#[derive(Debug)]
pub struct FileTree {
    root: String,
    /// Each listed folder's children, in order, by its path.
    listings: HashMap<String, Vec<Entry>>,
    /// The requests out, by folder.
    out: HashMap<String, Ticket>,
    /// Folders whose first listing is out, which show a spinner.
    loading: HashSet<String>,
    /// Listed folders a refresh has not read again, read once they show.
    stale: HashSet<String>,
    /// Why a folder could not be listed, by folder.
    errors: BTreeMap<String, String>,
    open: HashSet<String>,
    /// Folders just opened, with how many only-child folders may open below
    /// each once it is listed.
    opening: HashMap<String, u32>,
    /// Folders open the last time the tree showed, opened as they are
    /// listed.
    restoring: HashSet<String>,
    /// Whether "Expand all folders" is on, which opens each folder listed.
    open_all: bool,
    selected: Option<String>,
    /// A row to scroll to once it shows.
    scroll_to: Option<String>,
    search: Search,
}

impl FileTree {
    /// A tree of `root`, which opens the folders in `restoring` as they are
    /// listed. Its first step lists the root.
    pub fn new(root: String, restoring: Vec<String>) -> (Self, Step) {
        let mut tree = Self {
            root,
            listings: HashMap::new(),
            out: HashMap::new(),
            loading: HashSet::new(),
            stale: HashSet::new(),
            errors: BTreeMap::new(),
            open: HashSet::new(),
            opening: HashMap::new(),
            restoring: restoring.into_iter().collect(),
            open_all: false,
            selected: None,
            scroll_to: None,
            search: Search::default(),
        };
        let first = tree.list("");
        (tree, vec![first].into())
    }

    pub fn root(&self) -> &str {
        &self.root
    }

    /// Whether the root is listed.
    pub fn ready(&self) -> bool {
        self.listings.contains_key("")
    }

    /// Whether the root's first read is pending. An empty root is ready,
    /// and retries after a failure keep the error and refresh control.
    pub fn shows_skeleton(&self) -> bool {
        self.loading.contains("") && !self.errors.contains_key("")
    }

    /// Whether any request is out.
    pub fn pending(&self) -> bool {
        !self.out.is_empty()
    }

    /// Why a folder on screen could not be listed, if one could not.
    pub fn error(&self) -> Option<&str> {
        self.errors
            .iter()
            .find(|(folder, _)| folder.is_empty() || self.known_folder(folder))
            .map(|(_, error)| error.as_str())
    }

    pub fn selected(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    /// Selects nothing, as when the crumbs go up to the root.
    pub fn clear_selection(&mut self) {
        self.selected = None;
    }

    /// The row to scroll to, once, when it shows.
    pub fn take_scroll_to(&mut self, rows: &[Row]) -> Option<usize> {
        let at = rows
            .iter()
            .position(|row| Some(&row.path) == self.scroll_to.as_ref())?;
        self.scroll_to = None;
        Some(at)
    }

    /// The children of `folder`, in order, once it is listed.
    pub fn children(&self, folder: &str) -> Option<&[Entry]> {
        self.listings.get(folder).map(Vec::as_slice)
    }

    /// Lists `folder` unless it is listed and fresh, for a menu of its
    /// children.
    pub fn list_folder(&mut self, folder: &str) -> Step {
        let mut listings = Vec::new();
        self.load(folder, &mut listings);
        listings.into()
    }

    /// The folders open now, and those still to open as they are listed,
    /// to keep for the next time the tree shows.
    pub fn remembered(&self) -> Vec<String> {
        let mut paths: Vec<String> = self.open.union(&self.restoring).cloned().collect();
        paths.sort();
        paths
    }

    fn known_folder(&self, path: &str) -> bool {
        self.listings
            .get(parent(path))
            .is_some_and(|children| children.iter().any(|entry| entry.path == path))
    }

    fn list(&mut self, folder: &str) -> Listing {
        let ticket = Ticket::next();
        self.out.insert(folder.to_owned(), ticket);
        self.stale.remove(folder);
        if !self.listings.contains_key(folder) {
            self.loading.insert(folder.to_owned());
        }
        Listing {
            ticket,
            input: ListEntriesInput {
                cwd: self.root.clone(),
                directory_path: folder.to_owned(),
            },
        }
    }

    /// Lists `folder` unless it is listed and fresh or a listing is out.
    fn load(&mut self, folder: &str, listings: &mut Vec<Listing>) {
        let fresh = self.listings.contains_key(folder) && !self.stale.contains(folder);
        if !fresh && !self.out.contains_key(folder) {
            listings.push(self.list(folder));
        }
    }

    /// Takes the server's listing of `folder`, sent with `ticket`.
    pub fn receive(
        &mut self,
        folder: &str,
        ticket: Ticket,
        result: Result<ListEntriesResult, String>,
    ) -> Step {
        if self.out.get(folder) != Some(&ticket) {
            return Step::default();
        }
        self.out.remove(folder);
        self.loading.remove(folder);
        let entries = match result {
            Ok(result) => result.entries,
            Err(error) => {
                self.errors.insert(folder.to_owned(), error);
                return Step::default();
            }
        };
        self.errors.remove(folder);
        let mut children: Vec<Entry> = entries
            .into_iter()
            .map(Entry::from_server)
            .filter(|entry| parent(&entry.path) == folder && !entry.path.is_empty())
            .collect();
        children.sort_by(compare);
        self.forget_gone(folder, &children);
        self.listings.insert(folder.to_owned(), children);
        let mut listings = Vec::new();
        self.follow_listing(folder, &mut listings);
        self.revalidate(&mut listings);
        listings.into()
    }

    /// Lets go of what the tree held under the folders `folder` no longer
    /// holds.
    fn forget_gone(&mut self, folder: &str, children: &[Entry]) {
        let kept: HashSet<&str> = children
            .iter()
            .filter(|entry| entry.folder)
            .map(|entry| entry.path.as_str())
            .collect();
        let prefix = if folder.is_empty() {
            String::new()
        } else {
            format!("{folder}/")
        };
        let gone = |path: &str| {
            path != folder
                && path.starts_with(&prefix)
                && !kept.contains(match path[prefix.len()..].find('/') {
                    Some(at) => &path[..prefix.len() + at],
                    None => path,
                })
        };
        self.listings.retain(|path, _| !gone(path));
        self.out.retain(|path, _| !gone(path));
        self.loading.retain(|path| !gone(path));
        self.stale.retain(|path| !gone(path));
        self.errors.retain(|path, _| !gone(path));
        self.open.retain(|path| !gone(path));
        self.opening.retain(|path, _| !gone(path));
    }

    /// Opens what the listing of `folder` lets open: folders open last
    /// time, every folder while "Expand all folders" is on, and a folder
    /// just opened whose only child is a folder.
    fn follow_listing(&mut self, folder: &str, listings: &mut Vec<Listing>) {
        let children = self.listings.get(folder).cloned().unwrap_or_default();
        for child in children.iter().filter(|entry| entry.folder) {
            if self.restoring.remove(&child.path) || (self.open_all && !child.ignored) {
                self.open.insert(child.path.clone());
            }
            if self.open.contains(&child.path) {
                self.load(&child.path.clone(), listings);
            }
        }
        self.open_only_child(folder, listings);
    }

    /// Opens the only child of `folder`, just opened, when it is a folder,
    /// and goes on below it once that is listed. Like "Expand all folders",
    /// it leaves an ignored folder such as `node_modules` to open by hand,
    /// unless `folder` is ignored too.
    fn open_only_child(&mut self, folder: &str, listings: &mut Vec<Listing>) {
        let Some(&remaining) = self.opening.get(folder) else {
            return;
        };
        let Some(children) = self.listings.get(folder) else {
            return;
        };
        self.opening.remove(folder);
        let child = match children.as_slice() {
            [child] if child.folder => child.clone(),
            _ => return,
        };
        let folder_ignored = self
            .listings
            .get(parent(folder))
            .and_then(|siblings| siblings.iter().find(|entry| entry.path == folder))
            .is_some_and(|entry| entry.ignored);
        if remaining == 0 || (child.ignored && !folder_ignored) || !self.open.contains(folder) {
            return;
        }
        if self.open.insert(child.path.clone()) {
            self.opening.insert(child.path.clone(), remaining - 1);
            self.load(&child.path, listings);
            self.open_only_child(&child.path, listings);
        }
    }

    /// Lists again the stale folders that show.
    fn revalidate(&mut self, listings: &mut Vec<Listing>) {
        if self.stale.is_empty() {
            return;
        }
        for folder in self.showing_folders() {
            if self.stale.contains(&folder) {
                self.load(&folder, listings);
            }
        }
    }

    /// The root and the open folders whose rows show.
    fn showing_folders(&self) -> Vec<String> {
        let mut showing = vec![String::new()];
        let mut at = 0;
        while at < showing.len() {
            let folder = showing[at].clone();
            at += 1;
            for child in self.listings.get(&folder).into_iter().flatten() {
                if child.folder && self.open.contains(&child.path) {
                    showing.push(child.path.clone());
                }
            }
        }
        showing
    }

    /// Reads the tree again: the root and the folders that show now, and
    /// the other listed folders once they show, so a refresh costs what is
    /// on screen. Folders that failed are tried again.
    pub fn refresh(&mut self) -> Step {
        let showing: HashSet<String> = self.showing_folders().into_iter().collect();
        let mut folders = vec![String::new()];
        let listed: Vec<String> = self.listings.keys().cloned().collect();
        for folder in listed {
            if showing.contains(&folder) {
                folders.push(folder);
            } else {
                self.stale.insert(folder);
            }
        }
        folders.extend(self.errors.keys().cloned());
        folders.sort();
        folders.dedup();
        folders
            .iter()
            .map(|folder| self.list(folder))
            .collect::<Vec<_>>()
            .into()
    }

    /// Opens a closed folder, or closes an open one. In a search it opens
    /// or closes it for the search alone.
    pub fn toggle(&mut self, path: &str) -> Step {
        let mut listings = Vec::new();
        if self.search.active() {
            if !self.search.closed.remove(path) {
                self.search.closed.insert(path.to_owned());
            }
            return Step::default();
        }
        // Folders shown as one row open and close together.
        let chain = self.chain_to(path);
        if self.open.contains(path) {
            for folder in &chain {
                self.open.remove(folder);
                self.opening.remove(folder);
            }
            self.open_all = false;
        } else {
            for folder in &chain {
                self.open.insert(folder.clone());
                self.load(folder, &mut listings);
            }
            self.opening
                .insert(path.to_owned(), MAX_FOLDERS_OPENED_WITH_PARENT);
            self.open_only_child(path, &mut listings);
            self.revalidate(&mut listings);
        }
        listings.into()
    }

    /// The folders shown as one row whose last folder is `path`, from the
    /// first.
    fn chain_to(&self, path: &str) -> Vec<String> {
        let mut chain = vec![path.to_owned()];
        let mut at = path;
        while !parent(at).is_empty()
            && self
                .listings
                .get(parent(at))
                .is_some_and(|children| children.len() == 1 && children[0].folder)
        {
            at = parent(at);
            chain.insert(0, at.to_owned());
        }
        chain
    }

    /// Whether every folder "Expand all folders" opens is open. An ignored
    /// folder such as `node_modules` can hold tens of thousands, so it
    /// opens only by hand.
    pub fn all_open(&self) -> bool {
        let mut expandable = self
            .listings
            .values()
            .flatten()
            .filter(|entry| entry.folder && !entry.ignored)
            .peekable();
        expandable.peek().is_some() && expandable.all(|entry| self.open.contains(&entry.path))
    }

    /// Whether the tree knows a folder, so "Expand all folders" has one to
    /// open.
    pub fn has_folders(&self) -> bool {
        self.listings.values().flatten().any(|entry| entry.folder)
    }

    /// Whether "Expand all folders" is on or every folder is open, which
    /// turns the button into "Collapse all folders".
    pub fn showing_all(&self) -> bool {
        self.open_all || self.all_open()
    }

    /// Opens every folder that is not ignored, and those listed after, or
    /// closes every folder.
    pub fn toggle_all(&mut self) -> Step {
        let open = !self.showing_all();
        self.open_all = open;
        let mut listings = Vec::new();
        let folders: Vec<Entry> = self
            .listings
            .values()
            .flatten()
            .filter(|entry| entry.folder)
            .cloned()
            .collect();
        if open {
            for folder in folders.iter().filter(|entry| !entry.ignored) {
                self.open.insert(folder.path.clone());
                self.load(&folder.path, &mut listings);
            }
        } else {
            self.open.clear();
            self.opening.clear();
        }
        listings.into()
    }

    /// Opens the folders above `path`, and `path` itself when it is a
    /// folder, and selects it, scrolling to it once it shows, as upstream
    /// reveals the file or folder the tab shows. It clears the search.
    pub fn reveal(&mut self, path: &str) -> Step {
        // A folder revealed opens too, as upstream expands it.
        let folder = self.listings.get(parent(path)).is_some_and(|children| {
            children
                .iter()
                .any(|entry| entry.path == path && entry.folder)
        });
        self.reveal_as(path, folder)
    }

    /// Opens the folder at `path` and the folders above it, and selects
    /// it, as the crumbs go to a folder: it opens before the folder above
    /// it is listed.
    pub fn reveal_folder(&mut self, path: &str) -> Step {
        self.reveal_as(path, true)
    }

    fn reveal_as(&mut self, path: &str, folder: bool) -> Step {
        self.search = Search::default();
        let mut listings = Vec::new();
        for folder in ancestors(path) {
            self.open.insert(folder.to_owned());
            self.load(folder, &mut listings);
        }
        if folder && self.open.insert(path.to_owned()) {
            self.load(path, &mut listings);
        }
        self.selected = Some(path.to_owned());
        self.scroll_to = Some(path.to_owned());
        self.revalidate(&mut listings);
        listings.into()
    }

    /// Selects the row of `path`, as a click does: a file opens, a folder
    /// opens or closes.
    pub fn click(&mut self, row: &Row) -> Step {
        self.selected = Some(row.path.clone());
        self.activate(row)
    }

    fn activate(&mut self, row: &Row) -> Step {
        match row.kind {
            RowKind::File => Step {
                listings: Vec::new(),
                open: Some(row.path.clone()),
            },
            RowKind::Folder { .. } => self.toggle(&row.path),
        }
    }

    /// What `key` does with `rows` showing, as Pierre's tree takes keys:
    /// Up and Down move, Left closes a folder or goes to its parent, Right
    /// opens one or goes into it, Home and End go to the ends, and Return
    /// acts on the row.
    pub fn key(&mut self, key: Key, rows: &[Row]) -> Step {
        if rows.is_empty() {
            return Step::default();
        }
        let at = self
            .selected
            .as_ref()
            .and_then(|selected| rows.iter().position(|row| &row.path == selected));
        let last = rows.len() - 1;
        let go = |this: &mut Self, to: usize| {
            this.selected = Some(rows[to].path.clone());
            this.scroll_to = Some(rows[to].path.clone());
            Step::default()
        };
        let Some(at) = at else {
            return match key {
                Key::End | Key::Up => go(self, last),
                _ => go(self, 0),
            };
        };
        let row = &rows[at];
        match key {
            Key::Up => go(self, at.saturating_sub(1)),
            Key::Down => go(self, (at + 1).min(last)),
            Key::Home => go(self, 0),
            Key::End => go(self, last),
            Key::Enter => self.activate(row),
            Key::Left if row.is_open() => self.toggle(&row.path),
            Key::Left => match rows[..at].iter().rposition(|above| above.depth < row.depth) {
                Some(up) => go(self, up),
                None => Step::default(),
            },
            Key::Right if row.is_folder() && !row.is_open() => self.toggle(&row.path),
            Key::Right if row.is_open() => match rows.get(at + 1) {
                Some(below) if below.depth > row.depth => go(self, at + 1),
                _ => Step::default(),
            },
            Key::Right => Step::default(),
        }
    }

    /// The rows that show, in order.
    pub fn rows(&self) -> Vec<Row> {
        let mut rows = Vec::new();
        if !self.search.active() {
            let open = |path: &str| self.open.contains(path);
            self.push_rows(
                &self.listings,
                "",
                0,
                &open,
                &|_| true,
                &|_| false,
                &mut rows,
            );
            return rows;
        }
        let children = self.search_children();
        let query = self.search.text.trim().to_lowercase();
        let matches = |entry: &Entry| {
            let path = entry.path.to_lowercase();
            path.contains(&query) || (entry.folder && format!("{path}/").contains(&query))
        };
        let mut matched = HashSet::new();
        let mut visible = HashSet::new();
        let mut open = HashSet::new();
        for entry in children.values().flatten().filter(|entry| matches(entry)) {
            matched.insert(entry.path.clone());
            visible.insert(entry.path.clone());
            if entry.folder {
                open.insert(entry.path.clone());
            }
            for folder in ancestors(&entry.path) {
                visible.insert(folder.to_owned());
                open.insert(folder.to_owned());
            }
        }
        if matched.is_empty() {
            return rows;
        }
        for folder in &self.search.closed {
            open.remove(folder);
        }
        self.push_rows(
            &children,
            "",
            0,
            &|path| open.contains(path),
            &|path| visible.contains(path),
            &|path| matched.contains(path),
            &mut rows,
        );
        rows
    }

    #[allow(clippy::too_many_arguments)]
    fn push_rows(
        &self,
        children: &HashMap<String, Vec<Entry>>,
        folder: &str,
        depth: usize,
        open: &dyn Fn(&str) -> bool,
        visible: &dyn Fn(&str) -> bool,
        matched: &dyn Fn(&str) -> bool,
        rows: &mut Vec<Row>,
    ) {
        for child in children.get(folder).into_iter().flatten() {
            if !visible(&child.path) {
                continue;
            }
            if !child.folder {
                rows.push(Row {
                    path: child.path.clone(),
                    label: child.name().to_owned(),
                    depth,
                    kind: RowKind::File,
                    ignored: child.ignored,
                    matched: matched(&child.path),
                });
                continue;
            }
            // A folder whose only child is a folder shows as one row with it.
            let mut last = child;
            let mut label = child.name().to_owned();
            while let Some([only]) = children.get(&last.path).map(Vec::as_slice)
                && only.folder
            {
                last = only;
                label.push('/');
                label.push_str(only.name());
            }
            let is_open = open(&last.path);
            rows.push(Row {
                path: last.path.clone(),
                label,
                depth,
                kind: RowKind::Folder {
                    open: is_open,
                    loading: is_open && self.loading.contains(&last.path),
                },
                ignored: last.ignored,
                matched: matched(&last.path),
            });
            if is_open {
                self.push_rows(
                    children,
                    &last.path,
                    depth + 1,
                    open,
                    visible,
                    matched,
                    rows,
                );
            }
        }
    }

    /// The listed children with the server's matches and their folders
    /// added, as upstream's `buildTreeEntries` merges them once the search
    /// has answered.
    fn search_children(&self) -> HashMap<String, Vec<Entry>> {
        let mut children = self.listings.clone();
        if self.search.pending.is_some() {
            return children;
        }
        let mut known: HashSet<String> = children
            .values()
            .flatten()
            .map(|entry| entry.path.clone())
            .collect();
        let mut add = |entry: Entry, children: &mut HashMap<String, Vec<Entry>>| {
            if known.insert(entry.path.clone()) {
                children
                    .entry(parent(&entry.path).to_owned())
                    .or_default()
                    .push(entry);
            }
        };
        for found in &self.search.found {
            for folder in ancestors(&found.path) {
                add(
                    Entry {
                        path: folder.to_owned(),
                        folder: true,
                        ignored: false,
                    },
                    &mut children,
                );
            }
            add(found.clone(), &mut children);
        }
        for list in children.values_mut() {
            list.sort_by(compare);
        }
        children
    }

    /// What the search box holds.
    pub fn search_text(&self) -> &str {
        &self.search.text
    }

    /// Whether a search shows.
    pub fn searching(&self) -> bool {
        self.search.active()
    }

    /// Whether the server has not answered the search yet.
    pub fn search_pending(&self) -> bool {
        self.search.active() && self.search.pending.is_some()
    }

    pub fn search_answered(&self) -> bool {
        self.search.active() && self.search.answered
    }

    /// Whether the server found more than it sent.
    pub fn search_truncated(&self) -> bool {
        self.search.active() && self.search.truncated
    }

    pub fn search_error(&self) -> Option<&str> {
        self.search
            .error
            .as_deref()
            .filter(|_| self.search.active())
    }

    /// Takes what the search box holds now. A search waits for its ticket
    /// to come due, so typing on sends only the last.
    pub fn set_search(&mut self, text: String) -> Option<Ticket> {
        let before = self.search.query();
        self.search.text = text;
        if self.search.query() == before {
            return None;
        }
        self.search.closed.clear();
        self.search.found.clear();
        self.search.answered = false;
        self.search.truncated = false;
        self.search.error = None;
        self.search.pending = None;
        if !self.search.active() {
            return None;
        }
        self.refresh_search()
    }

    /// The search to send for `ticket`, if it is still the one waiting.
    pub fn search_due(&self, ticket: Ticket) -> Option<SearchEntriesInput> {
        (self.search.pending == Some(ticket)).then(|| SearchEntriesInput {
            cwd: self.root.clone(),
            query: self.search.query(),
            limit: SEARCH_LIMIT,
            kind: None,
        })
    }

    /// Searches again for what the box holds, as a refresh does.
    pub fn refresh_search(&mut self) -> Option<Ticket> {
        if !self.search.active() {
            return None;
        }
        let ticket = Ticket::next();
        self.search.pending = Some(ticket);
        Some(ticket)
    }

    /// Takes the server's answer to the search sent with `ticket`.
    pub fn receive_search(&mut self, ticket: Ticket, result: Result<SearchEntriesResult, String>) {
        if self.search.pending != Some(ticket) {
            return;
        }
        self.search.pending = None;
        match result {
            Ok(result) => {
                self.search.found = result.entries.into_iter().map(Entry::from_server).collect();
                self.search.answered = true;
                self.search.truncated = result.truncated;
                self.search.error = None;
            }
            Err(error) => {
                self.search.error = Some(error);
            }
        }
    }
}

#[cfg(test)]
mod tests;
