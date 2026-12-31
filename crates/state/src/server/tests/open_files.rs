//! Which tab a file goes to, and what becomes of it and of its edits as its tab closes, its
//! thread works elsewhere or its project moves.

use tern_conversation::file_save::SaveTarget;
use tern_core::Unique;
use tern_core::panel::PanelTab;
use tern_protocol::ids::ThreadId;

use super::super::super::{
    OpenFileChange, PanelChange, Placed, Reply, SaveChange, Slot, TabChange,
};
use super::*;

const PROJECT: &str = "/project";

fn path(name: &str) -> String {
    format!("{PROJECT}/{name}")
}

fn target(name: &str) -> SaveTarget {
    SaveTarget {
        server: HOME.into(),
        cwd: PROJECT.into(),
        relative_path: name.into(),
    }
}

fn own(name: &str) -> PanelTab {
    PanelTab::File(path(name))
}

/// The rows of a project in `folder` with the threads `a` and `b`, of which `a` works in
/// `worktree` if there is one.
fn listing(folder: &str, worktree: Option<&str>) -> Value {
    let mut rows = rows("idle");
    rows["snapshot"]["projects"][0]["workspaceRoot"] = json!(folder);
    let mut a = rows["snapshot"]["threads"][0].clone();
    let mut b = a.clone();
    b["id"] = json!("b");
    a["worktreePath"] = json!(worktree);
    rows["snapshot"]["threads"] = json!([a, b]);
    rows
}

/// A window on the thread `a`, with auto save on.
fn window() -> (Window, ServerId) {
    let mut window = Window::new();
    let home = window.follow(HOME, "token");
    window.take(Input::ServerShown(key(HOME)));
    window.link(home, Link::Connected);
    window.shell(home, listing(PROJECT, None));
    window.show("a");
    (window, home)
}

impl Window {
    fn show(&mut self, thread: &str) {
        self.take(Input::Select(Some(ThreadId(thread.into()))));
    }

    fn slot_here(&self) -> Slot {
        self.state.panel().slot()
    }

    fn tabs_here(&self) -> &[PanelTab] {
        self.state.panel().tabs().tabs()
    }

    fn change_here(&mut self, change: TabChange) -> Out {
        self.take(Input::Panel(PanelChange::In(self.slot_here(), change)))
    }

    /// Brings a Files tab with nothing but its tree to the front.
    fn tree(&mut self) -> Unique {
        let reply = self
            .change_here(TabChange::Files(OpenFileChange::Tree))
            .reply;
        let Some(Reply::Tree(id)) = reply else {
            panic!("{reply:?} is no tree");
        };
        assert!(self.state.panel().tabs().is_active(&PanelTab::Files(id)));
        id
    }

    /// The user opens the file `name` in `tree`.
    fn pick(&mut self, tree: Unique, name: &str) {
        self.change_here(TabChange::Files(OpenFileChange::Await {
            tree,
            path: path(name),
            relative: name.into(),
        }));
    }

    /// The server read the file `name`, which the user may edit.
    fn read_here(&mut self, name: &str) -> Placed {
        let read = OpenFileChange::Read {
            path: path(name),
            target: Some(target(name)),
        };
        let reply = self.change_here(TabChange::Files(read)).reply;
        let Some(Reply::Shows(placed)) = reply else {
            panic!("{reply:?} shows no file");
        };
        placed
    }

    fn type_in(&mut self, name: &str) {
        let typed = SaveChange::Edited(target(name), "typed".into());
        self.take(Input::Saves(typed));
    }

    /// Whether the file `name` shows in `tab`.
    fn shows_file(&self, tab: &PanelTab) -> bool {
        let file = self.state.panel().file(tab);
        let is_kept = |file| {
            let panels = self.state.open().panels;
            panels.iter().any(|panel| panel.files.contains(&file))
        };
        file.is_some_and(|file| is_kept(file.id()))
    }
}

/// The files that `out` writes, by their paths there.
fn written(out: &Out) -> Vec<&str> {
    let requests = out.requests.iter();
    let writes = requests.filter_map(|request| {
        let Request::WriteFile(write) = request else {
            return None;
        };
        Some(write.target.relative_path.as_str())
    });
    writes.collect()
}

#[test]
fn a_file_goes_to_the_tab_that_shows_or_asked_for_it() {
    let (mut window, _) = window();
    let one = window.tree();
    window.pick(one, "a.rs");
    let placed = window.read_here("a.rs");
    assert_eq!(placed.in_tree, Some((one, "a.rs".into())));
    assert_eq!(window.tabs_here(), [PanelTab::Files(one)]);
    // The next one opens a tab of its own, as no tree asked for it.
    assert_eq!(window.read_here("b.rs").in_tree, None);
    assert_eq!(window.tabs_here(), [PanelTab::Files(one), own("b.rs")]);

    // A tree that opened only to pick a file that another tab has goes again.
    let two = window.tree();
    assert_ne!(one, two);
    window.pick(two, "b.rs");
    let again = window.read_here("b.rs");
    assert_eq!(again.in_tree, None);
    assert_eq!(window.tabs_here(), [PanelTab::Files(one), own("b.rs")]);
    // Read again, it is another file in the same tab.
    assert_ne!(window.read_here("b.rs").file, again.file);
    assert!(window.shows_file(&own("b.rs")));

    // One in which the user looked around stays.
    let three = window.tree();
    window.change_here(TabChange::Files(OpenFileChange::Browsed(three)));
    window.pick(three, "a.rs");
    window.read_here("a.rs");
    assert!(window.state.panel().tabs().is_active(&PanelTab::Files(one)));
    assert!(window.tabs_here().contains(&PanelTab::Files(three)));
}

#[test]
fn a_tab_that_lets_go_of_a_file_writes_its_edits() {
    let (mut window, _) = window();
    let tree = window.tree();
    let browse = TabChange::Files(OpenFileChange::Browsed(tree));
    let close = |tab| TabChange::Close(tab);
    for (picked, leave) in [
        (true, browse),
        (true, close(PanelTab::Files(tree))),
        (false, close(own("a.rs"))),
    ] {
        if picked {
            window.pick(tree, "a.rs");
        }
        window.read_here("a.rs");
        window.type_in("a.rs");
        let left = window.change_here(leave);
        assert_eq!(written(&left), ["a.rs"]);
        let [Request::WriteFile(_) | Request::Answer { .. } | Request::Send { .. }] =
            &left.requests[..]
        else {
            panic!("nothing else is asked for");
        };
        for request in left.requests {
            if let Request::WriteFile(write) = request {
                let answer = write.ticket.answer(Ok(super::super::super::Wrote::Written));
                window.take(Input::Saves(SaveChange::Answered(write.target, answer)));
            }
        }
        assert!(window.state.file_saves().targets().is_empty());
    }
    assert!(window.tabs_here().is_empty());
}

#[test]
fn files_beside_a_tree_go_as_the_thread_works_elsewhere() {
    let (mut window, home) = window();
    let mut trees = Vec::new();
    for name in ["a.rs", "b.rs"] {
        let tree = window.tree();
        window.pick(tree, name);
        window.read_here(name);
        trees.push(PanelTab::Files(tree));
    }
    window.read_here("own.rs");
    window.type_in("a.rs");
    window.change_here(TabChange::Activate(trees[1].clone()));
    let out = window.shell_out(home, listing(PROJECT, Some("/worktree")));
    assert_eq!(written(&out), ["a.rs"]);
    // Told at once, so that a file that comes right after stays beside its tree.
    assert!(matches!(out.effects[..], [Effect::TreesMoved]));
    assert_eq!(window.tabs_here(), [trees[1].clone(), own("own.rs")]);
    assert!(!window.shows_file(&trees[1]) && window.shows_file(&own("own.rs")));
    let shown = window.state.shown().trees.unwrap();
    assert_eq!(shown.folder.as_deref(), Some("/worktree"));

    // Those of a thread that is not on screen follow as it shows.
    window.show("b");
    let tree = window.tree();
    window.pick(tree, "a.rs");
    window.read_here("a.rs");
    window.show("a");
    window.shell(home, listing("/elsewhere", None));
    assert_eq!(window.state.open().panels[1].files.len(), 1);
    window.show("b");
    assert!(!window.shows_file(&PanelTab::Files(tree)));
}

#[test]
fn edits_of_a_project_that_moved_keep_their_file_open() {
    let (mut window, home) = window();
    let trees = ["a.rs", "b.rs"].map(|name| {
        let tree = window.tree();
        window.pick(tree, name);
        window.read_here(name);
        PanelTab::Files(tree)
    });
    for name in ["c.rs", "d.rs"] {
        window.read_here(name);
    }
    let edited = window.state.panel().file(&trees[0]).unwrap().id();
    for name in ["a.rs", "d.rs"] {
        window.type_in(name);
    }
    let out = window.shell_out(home, listing("/moved", None));
    assert!(written(&out).is_empty(), "they wait for the pause");
    let [_, bare] = trees;
    assert_eq!(window.tabs_here(), [own("a.rs"), bare.clone(), own("d.rs")]);
    assert!(!window.shows_file(&bare));
    // It is the same file with the same editor.
    let moved = window.state.panel().file(&own("a.rs")).unwrap().id();
    assert_eq!(moved, edited);
}

#[test]
fn only_the_last_tab_of_a_file_asks_about_its_edits() {
    let (mut window, _) = window();
    window.take(Input::Saves(SaveChange::AutoSave(false)));
    window.read_here("a.rs");
    window.show("b");
    window.read_here("a.rs");
    assert_eq!(window.state.unsaved_in_tab(&own("a.rs")), None);
    window.type_in("a.rs");
    assert!(window.state.is_file_edited(&own("a.rs")));
    assert_eq!(window.state.unsaved_in_tab(&own("a.rs")), None);
    window.change_here(TabChange::Close(own("a.rs")));
    window.show("a");
    let asked = window.state.unsaved_in_tab(&own("a.rs"));
    assert_eq!(asked, Some(target("a.rs")));
    assert_eq!(window.state.unsaved_shown(), [target("a.rs")]);

    // One that turned read-only has nothing to save there, though its edits stay.
    let file = window.state.panel().file(&own("a.rs")).unwrap().id();
    window.take(Input::Panel(PanelChange::Editable(vec![file], None)));
    assert_eq!(window.state.unsaved_in_tab(&own("a.rs")), None);
    assert_eq!(window.state.unsaved_shown(), []);
    assert_eq!(window.state.unsaved(), [target("a.rs")]);
}
