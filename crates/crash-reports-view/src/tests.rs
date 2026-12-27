use std::path::Path;

use gpui_kit::component::{Root, WindowExt as _};
use gpui_kit::{
    AppContext as _, ClipboardItem, Context, IntoElement, KeyUpEvent, Keystroke, Modifiers,
    ParentElement as _, Render, Styled as _, TestAppContext, VisualTestContext, Window, div, point,
    px,
};
use tern_crash_reports::{Redactor, Report, SystemReports, testing, unread};

use crate::text::{EN, KO};

/// The window's content, with the notice where the sidebar has it.
struct Sidebar;

impl Render for Sidebar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div().w(px(260.)).children(super::notice(cx))
    }
}

/// A window at the launch after two runs that ended unexpectedly.
fn launch<'a>(
    folder: &Path,
    cx: &'a mut TestAppContext,
) -> (Vec<Report>, &'a mut VisualTestContext) {
    let reports = testing::unread();
    for report in &reports {
        let text = serde_json::to_vec(report).unwrap();
        std::fs::write(folder.join(format!("report-{}.json", report.id)), text).unwrap();
    }
    cx.update(|cx| {
        gpui_kit::init(cx);
        let system = SystemReports::in_folders(Vec::new(), Redactor::default());
        super::install(folder.to_owned(), system, cx);
    });
    let (_, cx) = cx.add_window_view(|window, cx| Root::new(cx.new(|_| Sidebar), window, cx));
    cx.run_until_parked();
    (reports, cx)
}

fn click(selector: &'static str, cx: &mut VisualTestContext) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("no {selector}"));
    cx.simulate_click(bounds.center(), Modifiers::default());
    cx.run_until_parked();
}

/// Presses `key` and lets go of it, which is when it clicks a focused button.
fn press(key: &'static str, cx: &mut VisualTestContext) {
    cx.simulate_keystrokes(key);
    let keystroke = Keystroke::parse(key).unwrap();
    cx.simulate_event(KeyUpEvent { keystroke });
    cx.run_until_parked();
}

fn copied(cx: &mut VisualTestContext) -> Option<String> {
    cx.read_from_clipboard()?.text()
}

#[gpui_kit::test]
fn a_dismissed_report_does_not_come_back(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (_, cx) = launch(folder.path(), cx);
    click("crash-report-dismiss", cx);
    assert!(cx.debug_bounds("crash-report-notice").is_none());
    assert!(!cx.update(|window, cx| window.has_active_dialog(cx)));
    assert_eq!(unread(folder.path()), []);
}

#[gpui_kit::test]
fn the_notice_opens_the_latest_report_to_copy_and_file(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (reports, cx) = launch(folder.path(), cx);
    click("crash-report-notice", cx);
    assert!(cx.update(|window, cx| window.has_active_dialog(cx)));
    assert!(cx.debug_bounds("crash-report-notice").is_none());
    assert_eq!(unread(folder.path()), []);

    click("crash-report-copy", cx);
    assert_eq!(copied(cx), Some(reports[0].details()));
    click("crash-report-older", cx);
    click("crash-report-copy", cx);
    assert_eq!(copied(cx), Some(reports[1].details()));
    // The last one has none older, so it stays.
    click("crash-report-older", cx);
    click("crash-report-issue", cx);
    assert_eq!(cx.opened_url(), Some(reports[1].issue_url()));
}

#[gpui_kit::test]
fn opening_an_issue_copies_the_whole_report_and_says_so_once(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (reports, cx) = launch(folder.path(), cx);
    click("crash-report-notice", cx);
    let notes = |cx: &mut VisualTestContext| cx.update(|window, cx| window.notifications(cx).len());
    cx.write_to_clipboard(ClipboardItem::new_string("something else".into()));
    assert_eq!((notes(cx), cx.opened_url()), (0, None));

    click("crash-report-issue", cx);
    assert_eq!(copied(cx), Some(reports[0].details()));
    assert_eq!(cx.opened_url(), Some(reports[0].issue_url()));
    assert_eq!(notes(cx), 1);
    // The dialog stays, for the other reports and to copy again.
    assert!(cx.update(|window, cx| window.has_active_dialog(cx)));

    click("crash-report-older", cx);
    click("crash-report-issue", cx);
    assert_eq!(copied(cx), Some(reports[1].details()));
    assert_eq!(cx.opened_url(), Some(reports[1].issue_url()));
    assert_eq!(notes(cx), 1);
}

/// Opens the dialog on made-up reports, with nothing copied or opened yet.
fn reopen(folder: &Path, cx: &mut VisualTestContext) {
    cx.update(|window, cx| {
        super::open(folder.to_owned(), testing::unread(), window, cx);
        cx.write_to_clipboard(ClipboardItem::new_string("something else".into()));
    });
    cx.run_until_parked();
    assert!(cx.update(|window, cx| window.has_active_dialog(cx)));
}

#[gpui_kit::test]
fn the_dialog_closes_without_filing_anything(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (_, cx) = launch(folder.path(), cx);
    let closed = |how: &str, cx: &mut VisualTestContext| {
        assert!(
            !cx.update(|window, cx| window.has_active_dialog(cx)),
            "{how}"
        );
        assert_eq!(copied(cx).as_deref(), Some("something else"), "{how}");
        assert_eq!(cx.opened_url(), None, "{how}");
    };

    reopen(folder.path(), cx);
    // The kit's × has no name to find it by: it is in the top right corner.
    let corner = cx.debug_bounds("dialog-0").unwrap().top_right();
    cx.simulate_click(corner + point(px(-20.), px(20.)), Modifiers::default());
    cx.run_until_parked();
    closed("×", cx);

    reopen(folder.path(), cx);
    cx.simulate_click(point(px(5.), px(300.)), Modifiers::default());
    cx.run_until_parked();
    closed("a click outside", cx);

    for key in ["escape", "enter"] {
        // Wherever the focus is, on the button that files the report too.
        for tabs in 0..5 {
            reopen(folder.path(), cx);
            for _ in 0..tabs {
                press("tab", cx);
            }
            press(key, cx);
            closed(&format!("{key} after {tabs} tabs"), cx);
        }
    }
}

#[gpui_kit::test]
fn tab_goes_through_the_buttons_and_ends_at_the_one_that_closes(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let (_, cx) = launch(folder.path(), cx);
    let reports = testing::unread();
    reopen(folder.path(), cx);
    // Past the arrow to the older report. The one to a newer report is off.
    press("tab", cx);
    press("tab", cx);
    press("space", cx);
    assert_eq!(copied(cx), Some(reports[0].details()));
    assert_eq!(cx.opened_url(), None);
    press("tab", cx);
    press("space", cx);
    assert_eq!(cx.opened_url(), Some(reports[0].issue_url()));
    press("tab", cx);
    press("space", cx);
    assert!(!cx.update(|window, cx| window.has_active_dialog(cx)));
}

#[test]
fn the_text_names_this_systems_keys_to_paste() {
    let (here, elsewhere) = if cfg!(target_os = "macos") {
        ("⌘V", "Ctrl+V")
    } else {
        ("Ctrl+V", "⌘V")
    };
    for text in [&EN, &KO] {
        for hint in [text.paste, text.paste_into_issue] {
            assert!(hint.contains(here) && !hint.contains(elsewhere), "{hint}");
        }
    }
}
