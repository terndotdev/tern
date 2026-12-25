use std::path::PathBuf;
use std::rc::Rc;

use gpui_kit::component::{Root, WindowExt as _};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AppContext as _, Context, ElementId, Entity, IntoElement, Modifiers, ParentElement as _,
    Render, Styled as _, TestAppContext, VisualTestContext, Window, div, point, px, size,
};
use tern_protocol::backup::*;

use crate::testing::Computer;
use crate::{BackupView, Fold, show_taken_in};

struct Page(Entity<BackupView>);

impl Render for Page {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.0.update(cx, |view, cx| view.follow(true, cx));
        div().w(px(720.)).child(self.0.clone())
    }
}

/// The section on `computer`, on screen.
fn page<'a>(
    computer: &Rc<Computer>,
    cx: &'a mut TestAppContext,
) -> (Entity<BackupView>, &'a mut VisualTestContext) {
    cx.update(gpui_kit::init);
    let view = cx.new(|_| BackupView::new(computer.clone()));
    let page = view.clone();
    let (_, cx) = cx.add_window_view(|window, cx| Root::new(cx.new(|_| Page(page)), window, cx));
    // Tall enough for the whole opened file.
    cx.simulate_resize(size(px(800.), px(2400.)));
    draw(cx);
    (view, cx)
}

fn draw(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear(cx);
    });
}

fn click(id: impl Into<ElementId>, cx: &mut VisualTestContext) {
    draw(cx);
    let center = cx.update(|window, _| window.find(id).bounds().center());
    cx.simulate_click(center, Modifiers::default());
    draw(cx);
}

fn shows(id: impl Into<ElementId>, cx: &mut VisualTestContext) -> bool {
    draw(cx);
    cx.update(|window, _| window.try_find(id).is_some())
}

fn open(cx: &mut VisualTestContext) {
    click("backup-open", cx);
    cx.simulate_path_prompt_response(|_| Some(vec![PathBuf::from("/Volumes/usb/al.tern-backup")]));
    draw(cx);
}

fn press(key: &str, cx: &mut VisualTestContext) {
    cx.simulate_keystrokes(key);
    draw(cx);
}

/// Whether a dialog is open: the opened file's, or the question over it.
fn dialog(cx: &mut VisualTestContext) -> bool {
    draw(cx);
    cx.update(|window, cx| window.has_active_dialog(cx))
}

/// Answers yes to the question before the restart.
fn accept(cx: &mut VisualTestContext) {
    assert!(shows("ok", cx));
    press("enter", cx);
}

#[gpui_kit::test]
fn an_export_takes_what_is_checked_to_the_chosen_file(cx: &mut TestAppContext) {
    let computer = Rc::new(Computer::default());
    let (view, cx) = page(&computer, cx);
    click("backup-export-Agent(Claude)", cx);
    click("backup-export-Section(App)", cx);
    click("backup-export", cx);
    cx.simulate_new_path_selection(|_| Some(PathBuf::from("/Volumes/usb/mine.tern-backup")));
    draw(cx);
    let exports = computer.exports.borrow();
    let [export] = exports.as_slice() else {
        panic!("{exports:?}");
    };
    assert_eq!(export.path, "/Volumes/usb/mine.tern-backup");
    assert_eq!(
        export.sections,
        [BackupSection::Server, BackupSection::Chats]
    );
    assert_eq!(export.agents, [BackupAgent::Claude]);
    assert!(shows("backup-reveal", cx));
    // What stayed behind is listed when the user wants to see it.
    let listed = |cx: &mut VisualTestContext| {
        view.read_with(cx, |view, _| view.unfolded.contains(&Fold::LeftOut))
    };
    assert!(!listed(cx));
    click("backup-LeftOut", cx);
    assert!(listed(cx));
    // Opening a file to import leaves the export as it is.
    open(cx);
    assert!(dialog(cx) && listed(cx));
}

#[gpui_kit::test]
fn an_import_waits_for_the_users_word_and_restarts(cx: &mut TestAppContext) {
    let computer = Rc::new(Computer::default());
    let (_, cx) = page(&computer, cx);
    open(cx);
    assert_eq!(*computer.opened.borrow(), ["/Volumes/usb/al.tern-backup"]);

    // A CLI's files are replaced only once the user agrees to these files.
    click("backup-import-Agent(Claude)", cx);
    click("backup-import", cx);
    press("enter", cx);
    assert!(!shows("ok", cx));
    click("backup-agree", cx);
    click("backup-import", cx);
    // Taking the question back leaves the file open, as it was.
    press("escape", cx);
    assert!(!shows("ok", cx) && shows("backup-agree", cx));
    assert!(computer.imports.borrow().is_empty());
    click("backup-import", cx);
    accept(cx);
    {
        let imports = computer.imports.borrow();
        let [import] = imports.as_slice() else {
            panic!("{imports:?}");
        };
        assert_eq!(import.agents, [BackupAgent::Claude]);
        assert_eq!(import.replaces.len(), 3);
    }
    assert_eq!(computer.restarts.get(), 1);

    // The user kept tern open for an unsaved file: it can still be dropped.
    assert!(!dialog(cx) && shows("backup-restart", cx));
    click("backup-discard", cx);
    assert_eq!(computer.discarded.get(), 1);
    assert!(shows("backup-open", cx));
}

#[gpui_kit::test]
fn an_opened_file_shows_first_what_needs_the_user(cx: &mut TestAppContext) {
    let computer = Rc::new(Computer::default());
    let (_, cx) = page(&computer, cx);
    open(cx);
    // The project without a folder here is listed, the one tern found folded.
    let [found, missing] = [0_usize, 1].map(|index| ("backup-project", index));
    assert!(shows(missing, cx) && !shows(found, cx));
    click("backup-Found", cx);
    assert!(shows(missing, cx) && shows(found, cx));
    // A list that opens moves what is below it down.
    let end = |cx: &mut VisualTestContext| {
        draw(cx);
        cx.update(|window, _| window.find("backup-import").bounds().origin.y)
    };
    let opens = |fold: &'static str, cx: &mut VisualTestContext| {
        let folded = end(cx);
        click(fold, cx);
        assert!(end(cx) > folded, "{fold}");
        click(fold, cx);
        assert_eq!(end(cx), folded, "{fold}");
    };
    opens("backup-EnterAgain", cx);
    opens("backup-Commands", cx);

    // A few files to be replaced are all there is to see. More are a fold.
    click("backup-import-Agent(Claude)", cx);
    assert!(shows("backup-agree", cx) && !shows("backup-Replaces", cx));
    click("backup-import-Agent(Codex)", cx);
    opens("backup-Replaces", cx);

    // Another file starts folded.
    click("backup-close", cx);
    assert!(!dialog(cx));
    open(cx);
    assert!(!shows(found, cx));
}

#[gpui_kit::test]
fn an_opened_file_closes_unless_it_is_made_ready(cx: &mut TestAppContext) {
    let computer = Rc::new(Computer::default());
    let (_, cx) = page(&computer, cx);
    let beside = point(px(20.), px(400.));
    for dropped in 1..=3 {
        cx.simulate_resize(size(px(800.), px(2400.)));
        open(cx);
        // In a small window the buttons stay in sight, below what scrolls.
        cx.simulate_resize(size(px(800.), px(500.)));
        draw(cx);
        let buttons = cx.update(|window, _| window.find("backup-import").bounds());
        assert!(buttons.bottom() < px(500.));
        match dropped {
            1 => press("escape", cx),
            2 => click("close", cx),
            _ => cx.simulate_click(beside, Modifiers::default()),
        }
        assert!(!dialog(cx));
        assert_eq!(computer.discarded.get(), dropped);
    }

    cx.simulate_resize(size(px(800.), px(2400.)));
    open(cx);
    computer.slow.set(true);
    click("backup-import", cx);
    accept(cx);
    press("escape", cx);
    cx.simulate_click(beside, Modifiers::default());
    assert!(dialog(cx) && !shows("close", cx));
    // The connection went away, so the user can try again or leave it.
    computer.preparing.take();
    assert!(shows("close", cx));
    assert_eq!((computer.restarts.get(), computer.discarded.get()), (0, 3));
}

#[gpui_kit::test]
fn a_project_moves_to_the_folder_the_user_chooses(cx: &mut TestAppContext) {
    let computer = Rc::new(Computer::default());
    let (_, cx) = page(&computer, cx);
    open(cx);
    click(("backup-project", 1_usize), cx);
    let folder = std::env::temp_dir();
    let chosen = folder.clone();
    cx.simulate_path_prompt_response(|asked| {
        assert!(asked.directories && !asked.files);
        Some(vec![chosen])
    });
    // It stays on screen, with the folder the user chose.
    assert!(shows(("backup-project", 1_usize), cx));
    click("backup-import", cx);
    accept(cx);
    let imports = computer.imports.borrow();
    assert_eq!(
        imports[0].projects,
        [BackupFolderMove {
            from: "/Users/al/Developer/shop-api".into(),
            to: folder.display().to_string(),
        }]
    );
}

#[gpui_kit::test]
fn a_refused_import_leaves_the_file_open_and_tern_running(cx: &mut TestAppContext) {
    let computer = Rc::new(Computer::default());
    let (view, cx) = page(&computer, cx);
    computer
        .refuses
        .replace(Some(BackupErrorReason::NotABackup));
    open(cx);
    assert!(!dialog(cx) && shows("backup-open", cx));
    open(cx);
    computer.refuses.replace(Some(BackupErrorReason::Running));
    click("backup-import", cx);
    accept(cx);
    assert_eq!(computer.restarts.get(), 0);
    view.read_with(cx, |view, _| {
        let opened = view.opened.as_ref().unwrap();
        assert!(!opened.preparing && opened.problem.is_some());
    });
    // The same choices go again once the threads are done.
    click("backup-import", cx);
    accept(cx);
    assert_eq!(computer.restarts.get(), 1);
}

#[gpui_kit::test]
fn the_section_waits_for_this_computers_server(cx: &mut TestAppContext) {
    let computer = Rc::new(Computer::default());
    computer.disconnected.set(true);
    let (_, cx) = page(&computer, cx);
    assert!(!shows("backup-export", cx));
    computer.disconnected.set(false);
    draw(cx);
    assert!(shows("backup-export", cx));
}

#[gpui_kit::test]
fn the_restart_ends_with_word_of_the_import(cx: &mut TestAppContext) {
    let computer = Rc::new(Computer::default());
    let (_, cx) = page(&computer, cx);
    let outcome = tern_backup::testing::outcome(None);
    cx.update(|window, cx| show_taken_in(Ok(outcome), window, cx));
    assert!(shows("backup-taken-in", cx));
    click("backup-ok", cx);
    assert!(!cx.update(|window, cx| window.has_active_dialog(cx)));
    // Nothing moved to the backup folder when it was given up.
    let outcome = tern_backup::testing::outcome(Some("the disk is full"));
    cx.update(|window, cx| show_taken_in(Ok(outcome), window, cx));
    assert!(shows("backup-ok", cx));
    assert!(!shows("backup-taken-in", cx));
}
