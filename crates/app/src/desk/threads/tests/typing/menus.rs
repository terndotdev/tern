//! Whose files and commands the menus of a composer offer.

use std::time::Duration;

use super::*;
use crate::state::SubagentChange;

/// Another folder than that of the thread on screen.
const ELSEWHERE: &str = "/elsewhere";

impl Scene<'_> {
    /// Types `text` in the composer of `view`, which has the keys, and waits for its menu to ask.
    fn writes(&mut self, view: &Entity<PaneView>, text: &str) {
        self.cx.update(|window, cx| {
            let field = view.read(cx).field(cx);
            field.focus_handle(cx).focus(window, cx);
        });
        self.type_in(view, text);
        self.waits();
    }

    fn waits(&mut self) {
        self.draw();
        self.cx.executor().advance_clock(Duration::from_secs(1));
        self.draw();
    }

    /// Has the server say that it found a file of the folder's name in `folder`.
    fn finds(&mut self, folder: &str, query: &str) {
        let name = folder.trim_start_matches('/').replace('/', "-");
        let found = json!({
            "entries": [{ "path": format!("notes-{name}.md"), "kind": "file" }],
            "truncated": false,
        });
        let found = Event::Entries {
            cwd: folder.into(),
            query: query.into(),
            result: Ok(serde_json::from_value(found).unwrap()),
        };
        self.update(|this, cx| receive(this, found, cx));
        self.draw();
    }

    /// What the open menu of `view` offers.
    fn offers(&mut self, view: &Entity<PaneView>) -> Vec<String> {
        let composer = view.read_with(self.cx, |view, _| view.composer().clone());
        self.cx
            .update(|window, cx| composer.read(cx).menu_rows(window, cx))
    }

    fn works_in(&mut self, thread: &str, folder: &str) {
        self.update(|this, cx| {
            this.change_shell(
                |shell| {
                    let mut rows = shell.threads.iter_mut();
                    let row = rows.find(|row| row.id == id(thread)).unwrap();
                    row.worktree_path = Some(folder.into());
                },
                cx,
            );
        });
    }
}

#[test]
fn a_subagents_menu_offers_the_files_of_the_folder_it_works_in() {
    run("menus::files_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn files_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    desk.works_in("b", ELSEWHERE);
    desk.update(|this, cx| this.open_subagent_tab(id("b"), cx));
    let beside = desk.beside();
    desk.writes(&beside, "@notes");
    desk.finds(test_support::FOLDER, "notes");
    assert!(
        desk.offers(&beside).is_empty(),
        "not of the thread on screen"
    );
    desk.finds(ELSEWHERE, "notes");
    assert_eq!(desk.offers(&beside), ["notes-elsewhere.md"]);

    // It goes to another folder while the menu is open, and asks there.
    desk.works_in("b", "/moved");
    desk.waits();
    desk.finds(ELSEWHERE, "notes");
    assert!(desk.offers(&beside).is_empty(), "late");
    desk.finds("/moved", "notes");
    assert_eq!(desk.offers(&beside), ["notes-moved.md"]);

    // That of the thread on screen has its own files, also of the same name.
    let main = desk.main();
    desk.writes(&main, "@notes");
    desk.finds("/moved", "notes");
    assert!(desk.offers(&main).is_empty());
    desk.finds(test_support::FOLDER, "notes");
    assert_eq!(desk.offers(&main).len(), 1);
}

#[test]
fn the_menu_of_a_new_subagent_offers_the_files_of_the_folder_it_starts_in() {
    run("menus::new_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn new_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(cx);
    desk.works_in("a", ELSEWHERE);
    desk.update(|this, cx| this.take(Input::Subagents(SubagentChange::OpenNew), cx));
    let beside = desk.beside();
    desk.writes(&beside, "@notes");
    desk.finds(ELSEWHERE, "notes");
    assert_eq!(desk.offers(&beside), ["notes-elsewhere.md"]);
}
