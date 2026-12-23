use std::path::Path;

use gpui_kit::component::{Root, WindowExt as _};
use gpui_kit::{
    AppContext as _, Context, IntoElement, Modifiers, ParentElement as _, Render, Styled as _,
    TestAppContext, VisualTestContext, Window, div, px,
};
use tern_crash_reports::{Redactor, Report, SystemReports, testing, unread};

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
