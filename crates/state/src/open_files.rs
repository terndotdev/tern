//! The files that the tabs of a panel show, in tabs of their own and in Files tabs beside
//! the tree of the folder. What they show, the window holds by [`FileId`] and by the number
//! of the tree.
//!
//! A file leaves its tab as that closes, as another takes its place and as the thread works
//! in another folder. Its edits are written then, or wait for the user with auto save off
//! ([`State::leave_file`]).

use std::time::Instant;

use tern_conversation::file_save::SaveTarget;
use tern_core::panel::{PanelTab, ToolLayout};
use tern_core::{Unique, paths};

use super::panels::{Panel, Slot};
use super::{Effect, Out, Reply, State};

/// A file in one tab, from when it was read for that. Read again for the same tab it is
/// another one. It keeps its number as it goes to a tab of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FileId(Unique);

/// A file that a tab shows.
#[derive(Debug)]
pub struct OpenFile {
    id: FileId,
    /// Where the server read it.
    path: String,
    /// Where its edits go, if the user may edit it.
    target: Option<SaveTarget>,
}

impl OpenFile {
    pub fn id(&self) -> FileId {
        self.id
    }
}

/// A Files tab, which shows the tree of a folder.
pub struct FilesTab {
    /// What its [`PanelTab::Files`] names.
    id: Unique,
    folder: Option<String>,
    awaits: Option<Awaited>,
    /// Whether the user went to a folder by the crumbs over the tree.
    is_browsed: bool,
}

impl FilesTab {
    pub fn id(&self) -> Unique {
        self.id
    }
}

/// A file that the user opened in a tree, until it is read.
struct Awaited {
    path: String,
    /// The same from the folder of the tree.
    relative: String,
}

/// Where the file of [`OpenFileChange::Read`] shows.
#[derive(Debug, PartialEq, Eq)]
pub struct Placed {
    pub file: FileId,
    /// The tree that it was picked in and shows beside, and its path there.
    pub in_tree: Option<(Unique, String)>,
}

/// The files of one panel.
pub(super) struct OpenFiles {
    /// Each by its tab, a Files tab or one of its own.
    shown: Vec<(PanelTab, OpenFile)>,
    /// The Files tabs, in the order they opened.
    trees: Vec<FilesTab>,
}

impl OpenFiles {
    pub(super) fn none() -> Self {
        Self {
            shown: Vec::new(),
            trees: Vec::new(),
        }
    }

    pub(super) fn ids(&self) -> impl Iterator<Item = FileId> {
        self.shown.iter().map(|(_, file)| file.id)
    }

    pub(super) fn trees(&self) -> &[FilesTab] {
        &self.trees
    }

    pub(super) fn in_tab(&self, tab: &PanelTab) -> Option<&OpenFile> {
        let mut shown = self.shown.iter();
        shown.find(|(open, _)| open == tab).map(|(_, file)| file)
    }

    fn take(&mut self, tab: &PanelTab) -> Option<OpenFile> {
        let at = self.shown.iter().position(|(open, _)| open == tab)?;
        Some(self.shown.remove(at).1)
    }

    /// Shows `file` in `tab`, and gives the one it takes the place of.
    fn put(&mut self, tab: PanelTab, file: OpenFile) -> Option<OpenFile> {
        let old = self.take(&tab);
        self.shown.push((tab, file));
        old
    }

    fn tree_mut(&mut self, id: Unique) -> Option<&mut FilesTab> {
        self.trees.iter_mut().find(|tree| tree.id == id)
    }

    /// The first Files tab that shows no file.
    fn bare(&self) -> Option<Unique> {
        let mut trees = self.trees.iter().map(|tree| tree.id);
        trees.find(|id| self.in_tab(&PanelTab::Files(*id)).is_none())
    }

    /// The tab that the file at `path` goes to: the one that shows it already, so no file is
    /// open twice, else the Files tab that asked for it, else one of its own.
    pub(super) fn tab_for(&self, path: &str) -> PanelTab {
        let own = PanelTab::File(path.to_owned());
        let shows = |tab: &PanelTab| {
            let file = self.in_tab(tab);
            file.is_some_and(|file| file.path == path)
        };
        if shows(&own) {
            return own;
        }
        let mut trees = self.trees.iter().map(|tree| PanelTab::Files(tree.id));
        let shown = trees.find(shows);
        let asked = || {
            let mut trees = self.trees.iter();
            let tree = trees.find(|tree| tree.awaits(path))?;
            Some(PanelTab::Files(tree.id))
        };
        shown.or_else(asked).unwrap_or(own)
    }
}

impl FilesTab {
    fn awaits(&self, path: &str) -> bool {
        let awaited = self.awaits.as_ref();
        awaited.is_some_and(|awaited| awaited.path == path)
    }
}

/// What becomes of the files of one panel, besides a tab of theirs that closes.
pub enum OpenFileChange {
    /// A Files tab with nothing but its tree comes to the front, a new one if each shows a
    /// file. [`Reply::Tree`] says which, unless the user hid the tool.
    Tree,
    /// The user opened a file in this tree, which it shows beside itself once it is read.
    Await {
        tree: Unique,
        path: String,
        /// The same from the folder of the tree.
        relative: String,
    },
    /// The user went to a folder by the crumbs over this tree, which lets go of its file.
    Browsed(Unique),
    /// This file was read for the panel, and comes to the front in the tab that is for it.
    /// [`Reply::Shows`] says where.
    Read {
        path: String,
        /// Where its edits go, if the user may edit it.
        target: Option<SaveTarget>,
    },
}

impl Panel {
    /// Does `change`, and gives the files that no longer show with what the window is told.
    fn change_files(
        &mut self,
        change: OpenFileChange,
        hidden: &ToolLayout,
    ) -> (Vec<OpenFile>, Option<Reply>) {
        let (tabs, files) = self.tabs_and_files();
        match change {
            OpenFileChange::Tree => {
                let id = files.bare().unwrap_or_else(|| {
                    let id = Unique::fresh();
                    files.trees.push(FilesTab {
                        id,
                        folder: None,
                        awaits: None,
                        is_browsed: false,
                    });
                    id
                });
                let tab = PanelTab::Files(id);
                tabs.open(tab.clone(), hidden);
                if tabs.contains(&tab) {
                    return (Vec::new(), Some(Reply::Tree(id)));
                }
                // The user hid the tool.
                files.trees.retain(|tree| tree.id != id);
                (Vec::new(), None)
            }
            OpenFileChange::Await {
                tree,
                path,
                relative,
            } => {
                if let Some(tree) = files.tree_mut(tree) {
                    tree.awaits = Some(Awaited { path, relative });
                }
                (Vec::new(), None)
            }
            OpenFileChange::Browsed(tree) => {
                if let Some(tree) = files.tree_mut(tree) {
                    tree.is_browsed = true;
                }
                let left = files.take(&PanelTab::Files(tree));
                (left.into_iter().collect(), None)
            }
            OpenFileChange::Read { path, target } => {
                let into = files.tab_for(&path);
                let mut trees = files.trees.iter_mut();
                let asked = trees.find(|tree| tree.awaits(&path));
                let asked = asked.and_then(|tree| {
                    let relative = tree.awaits.take()?.relative;
                    Some((tree.id, tree.is_browsed, relative))
                });
                let mut in_tree = None;
                let mut spare = None;
                if let Some((id, is_browsed, relative)) = asked {
                    let tab = PanelTab::Files(id);
                    if tab == into {
                        in_tree = Some((id, relative));
                    } else if files.in_tab(&tab).is_none() && !is_browsed {
                        // It opened only to pick this file, as upstream's file explorer,
                        // which goes as a file opens from it.
                        spare = Some(id);
                    }
                }
                if let Some((id, _)) = &in_tree
                    && let Some(tree) = files.tree_mut(*id)
                {
                    tree.is_browsed = false;
                }
                let id = FileId(Unique::fresh());
                let old = files.put(into.clone(), OpenFile { id, path, target });
                tabs.open(into, hidden);
                if let Some(spare) = spare {
                    files.trees.retain(|tree| tree.id != spare);
                    tabs.close(&PanelTab::Files(spare));
                }
                let placed = Placed { file: id, in_tree };
                (old.into_iter().collect(), Some(Reply::Shows(placed)))
            }
        }
    }

    /// Has the Files tabs show the tree of `folder`. The files beside those of another
    /// folder go, and are given.
    fn follow_folder(&mut self, folder: Option<&str>) -> Vec<OpenFile> {
        let (tabs, files) = self.tabs_and_files();
        let mut left = Vec::new();
        let mut trees = std::mem::take(&mut files.trees);
        for tree in &mut trees {
            if tree.folder.as_deref() != folder {
                tree.folder = folder.map(str::to_owned);
                tree.is_browsed = false;
                left.extend(files.take(&PanelTab::Files(tree.id)));
            }
        }
        files.trees = trees;
        if left.is_empty() {
            return left;
        }
        // Those that show only a tree show the same one now, so the first stays, or the one
        // in front.
        let ids = files.trees.iter().map(|tree| tree.id);
        let bare = ids.filter(|id| files.in_tab(&PanelTab::Files(*id)).is_none());
        let bare: Vec<Unique> = bare.collect();
        let in_front = bare
            .iter()
            .find(|id| tabs.is_active(&PanelTab::Files(**id)));
        let keep = in_front.or(bare.first()).copied();
        for id in bare.into_iter().filter(|id| Some(*id) != keep) {
            files.trees.retain(|tree| tree.id != id);
            tabs.close(&PanelTab::Files(id));
        }
        left
    }

    /// Closes the files in `folder`, which are not there any more, but for those that
    /// `is_edited` holds for. One of these in a Files tab goes to a tab of its own, as a
    /// tree lets go of its file once it is of another folder.
    fn close_files_in(&mut self, folder: &str, is_edited: impl Fn(&str) -> bool) {
        let (tabs, files) = self.tabs_and_files();
        let own = tabs.tabs().iter().filter(|tab| {
            let file = files
                .in_tab(tab)
                .filter(|_| matches!(tab, PanelTab::File(_)));
            file.is_some_and(|file| paths::is_inside(&file.path, folder) && !is_edited(&file.path))
        });
        for tab in own.cloned().collect::<Vec<_>>() {
            files.take(&tab);
            tabs.close(&tab);
        }
        for id in files.trees.iter().map(FilesTab::id).collect::<Vec<_>>() {
            let tab = PanelTab::Files(id);
            let file = files.in_tab(&tab);
            if !file
                .is_some_and(|file| paths::is_inside(&file.path, folder) && is_edited(&file.path))
            {
                continue;
            }
            files.trees.retain(|tree| tree.id != id);
            let Some(file) = files.take(&tab) else {
                continue;
            };
            let own = PanelTab::File(file.path.clone());
            tabs.replace(&tab, own.clone());
            // One text whichever tab it is typed in, so the one already there will do.
            if files.in_tab(&own).is_none() {
                files.shown.push((own, file));
            }
        }
    }

    /// Has no file or tree for `tab` any more, which closed, and gives the file.
    pub(super) fn close_file(&mut self, tab: &PanelTab) -> Option<OpenFile> {
        let (_, files) = self.tabs_and_files();
        if let PanelTab::Files(id) = tab {
            files.trees.retain(|tree| tree.id != *id);
        }
        files.take(tab)
    }
}

impl State {
    /// Changes the files of the panel at `slot`, while there is that.
    pub(super) fn change_open_files(
        &mut self,
        slot: Slot,
        change: OpenFileChange,
        now: Instant,
    ) -> Out {
        let mut out = Out::nothing();
        let hidden = self.window.panel_prefs().hidden;
        let Some(panel) = self.panel_mut(slot) else {
            return out;
        };
        let (left, reply) = panel.change_files(change, &hidden);
        out.reply = reply;
        self.leave_files(left, now, &mut out);
        out
    }

    /// Has the Files tabs on screen follow the folder that the thread works in, or the
    /// project a new thread starts in.
    pub(super) fn follow_files(&mut self, now: Instant, out: &mut Out) {
        let trees = self.panel().files_tabs();
        if trees.is_empty() {
            return;
        }
        let folder = self.files_folder();
        if trees.iter().all(|tree| tree.folder.as_deref() == folder) {
            return;
        }
        let folder = folder.map(str::to_owned);
        let panel = self.on_screen.panels_mut().shown_mut();
        let left = panel.follow_folder(folder.as_deref());
        out.effects.push(Effect::TreesMoved);
        self.leave_files(left, now, out);
    }

    fn files_folder(&self) -> Option<&str> {
        self.selected_folder().or_else(|| self.draft_root())
    }

    /// Closes the files open from `folder` in every panel, since a project is in another one
    /// now. Those with edits that are not written stay, so none is lost.
    pub(super) fn close_files_in(&mut self, folder: &str) {
        let saves = self.window.file_saves();
        let open = self.on_screen.panels().iter();
        let open = open.flat_map(|(_, panel)| &panel.files().shown);
        let edited = open.filter(|(_, file)| {
            let target = file.target.as_ref();
            target.is_some_and(|target| saves.pending(target))
        });
        let edited: Vec<String> = edited.map(|(_, file)| file.path.clone()).collect();
        for (_, panel) in self.on_screen.panels_mut().iter_mut() {
            panel.close_files_in(folder, |path| edited.iter().any(|edited| edited == path));
        }
    }

    /// A refresh found that the user may edit these files at `target` from now on, or no
    /// longer.
    pub(super) fn set_editable(&mut self, files: &[FileId], target: Option<&SaveTarget>) {
        let mut before = Vec::new();
        for (_, panel) in self.on_screen.panels_mut().iter_mut() {
            for (_, file) in &mut panel.files_mut().shown {
                if files.contains(&file.id) {
                    before.extend(std::mem::replace(&mut file.target, target.cloned()));
                }
            }
        }
        for before in before {
            self.forget_unshown(&before);
        }
    }

    pub(super) fn leave_files(
        &mut self,
        left: impl IntoIterator<Item = OpenFile>,
        now: Instant,
        out: &mut Out,
    ) {
        for target in left.into_iter().filter_map(|file| file.target) {
            self.leave_file(target, now, out);
        }
    }

    /// Forgets how the file at `target` was on disk, once no tab shows it and it has no edits
    /// on their way.
    pub(super) fn forget_unshown(&mut self, target: &SaveTarget) {
        if self.tabs_of(target) == 0 {
            self.window.file_saves_mut().forget(target);
        }
    }

    /// How many tabs of all panels show the file at `target`.
    fn tabs_of(&self, target: &SaveTarget) -> usize {
        let open = self.on_screen.panels().iter();
        let open = open.flat_map(|(_, panel)| &panel.files().shown);
        open.filter(|(_, file)| file.target.as_ref() == Some(target))
            .count()
    }

    /// Whether the file in `tab` of the panel on screen has edits that are not written yet.
    pub fn is_file_edited(&self, tab: &PanelTab) -> bool {
        let target = self.panel().file(tab).and_then(|file| file.target.as_ref());
        target.is_some_and(|target| self.file_saves().pending(target))
    }

    /// Every file with edits that are not saved, with auto save off: what quitting would
    /// lose.
    pub fn unsaved(&self) -> Vec<SaveTarget> {
        match self.auto_save() {
            true => Vec::new(),
            false => self.file_saves().unsaved(),
        }
    }

    /// Those that a panel shows: what leaving the server would close.
    pub fn unsaved_shown(&self) -> Vec<SaveTarget> {
        let mut unsaved = self.unsaved();
        unsaved.retain(|target| self.tabs_of(target) > 0);
        unsaved
    }

    /// The file in `tab` of the panel on screen, if it has edits that are not saved with
    /// auto save off and no other tab of any panel shows it.
    pub fn unsaved_in_tab(&self, tab: &PanelTab) -> Option<SaveTarget> {
        if self.auto_save() || !self.is_file_edited(tab) {
            return None;
        }
        let target = self.panel().file(tab)?.target.clone()?;
        (self.tabs_of(&target) == 1).then_some(target)
    }

    /// What the trees of the Files tabs on screen are given.
    pub fn trees(&self) -> Option<Trees> {
        let tabs = self.panel().files_tabs();
        if tabs.is_empty() {
            return None;
        }
        let folder = self.files_folder();
        Some(Trees {
            tabs: tabs.iter().map(FilesTab::id).collect(),
            folder: folder.map(str::to_owned),
            name: self.files_root_name(folder),
            is_here: self.is_on_this_computer(),
        })
    }

    /// What the first crumb says: the name of the project the folder is for, or the folder's
    /// own.
    fn files_root_name(&self, folder: Option<&str>) -> String {
        let thread = self.selected_thread().map(|thread| &thread.project_id);
        let project = thread.or_else(|| self.draft());
        let shell = self.servers.active().map(super::Server::shell);
        let mut projects = shell.into_iter().flat_map(|shell| &shell.projects);
        let shown = projects.find(|shown| Some(&shown.id) == project);
        shown
            .map(|shown| shown.title.clone())
            .or_else(|| paths::name(folder?).map(str::to_owned))
            .unwrap_or_default()
    }
}

/// What the trees of the Files tabs on screen show.
#[derive(Debug, PartialEq, Eq)]
pub struct Trees {
    pub tabs: Vec<Unique>,
    pub folder: Option<String>,
    /// What the first crumb says.
    pub name: String,
    /// Whether the folder is on this computer.
    pub is_here: bool,
}
