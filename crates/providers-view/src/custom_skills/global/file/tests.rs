use std::rc::Rc;

use gpui_kit::{AppContext as _, Entity, TestAppContext, VisualTestContext};
use tern_protocol::global_skills::GlobalSkillInput;

use super::super::Call;
use super::super::tests::{Fake, connect, open as open_agent};
use super::super::text::text;
use super::{Opened, SkillFile};
use crate::content::Content;

/// A file with a key tern does not know of, and lines that end as Windows
/// ends them.
const FILE: &str =
    "---\r\nname: review\r\nallowed-tools: Bash(git diff:*)\r\n---\r\n\r\nRead the diff.\r\n";

fn open_file<'a>(
    app: &Rc<Fake>,
    cx: &'a mut TestAppContext,
) -> (
    Entity<SkillFile>,
    Entity<Content>,
    &'a mut VisualTestContext,
) {
    let (skills, content, cx) = open_agent(app, &["review"], cx);
    let file = cx.update(|window, cx| {
        let skill = GlobalSkillInput {
            instance_id: "codex".into(),
            folder: "/home/me/.codex/skills".into(),
            name: "review".into(),
        };
        let read = skills.update(cx, |skills, cx| skills.read_file(skill.clone(), cx));
        cx.new(|cx| SkillFile::new(skills, skill, true, read, window, cx))
    });
    cx.run_until_parked();
    (file, content, cx)
}

/// Types `text` over the whole file.
fn write(file: &Entity<SkillFile>, text: &str, cx: &mut VisualTestContext) {
    let area = file.read_with(cx, |file, _| match &file.opened {
        Opened::Text(area, _) => area.clone(),
        Opened::Loading | Opened::Failed(_) => panic!("not open"),
    });
    cx.update(|window, cx| {
        area.update(cx, |area, cx| {
            area.set_value(text.to_owned(), window, cx);
        });
    });
    cx.run_until_parked();
}

fn save(file: &Entity<SkillFile>, cx: &mut VisualTestContext) {
    cx.update(|window, cx| file.update(cx, |file, cx| file.save(window, cx)));
    cx.run_until_parked();
}

#[gpui_kit::test]
fn a_file_is_saved_whole_over_the_one_that_was_read(cx: &mut TestAppContext) {
    let app = Rc::new(Fake {
        file: FILE.into(),
        ..Fake::default()
    });
    let (file, _, cx) = open_file(&app, cx);
    // Nothing to save.
    save(&file, cx);
    assert!(app.asked.borrow().is_empty());

    let edited = FILE.replace("diff.", "whole diff.");
    write(&file, &edited, cx);
    save(&file, cx);
    let Call::Update(update) = app.answer(&["review"], cx) else {
        panic!("not a change");
    };
    assert_eq!((update.contents, update.revision), (edited, "1".into()));
}

#[gpui_kit::test]
fn what_is_written_stays_when_it_cannot_be_saved(cx: &mut TestAppContext) {
    let app = Rc::new(Fake {
        file: FILE.into(),
        ..Fake::default()
    });
    let (file, content, cx) = open_file(&app, cx);
    let error = |file: &Entity<SkillFile>, cx: &VisualTestContext| {
        file.read_with(cx, |file, _| file.error.clone())
    };

    write(&file, " \n", cx);
    save(&file, cx);
    assert!(app.asked.borrow().is_empty());
    let t = cx.update(|_, cx| text(cx));
    assert_eq!(error(&file, cx).as_deref(), Some(t.file_empty));

    write(&file, "Read it twice.", cx);
    save(&file, cx);
    app.refuse("changed", cx);
    assert_eq!(error(&file, cx).as_deref(), Some(t.changed));

    // A notification can show another server while the dialog is open.
    app.asked.borrow_mut().clear();
    cx.update(|_, cx| connect(&content, "two", &["review"], cx));
    save(&file, cx);
    assert!(app.asked.borrow().is_empty());
    assert_eq!(error(&file, cx).as_deref(), Some(t.disconnected));
}
