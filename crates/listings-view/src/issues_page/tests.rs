use gpui_kit::{App, AppContext as _, Entity, Pixels, TestAppContext, VisualTestContext};
use tern_listings::read::{Problem, Reads};
use tern_listings::testing;
use tern_protocol::ids::ProjectId;
use tern_protocol::shell::ShellThreadStatus;
use tern_ui::Sends;

use super::IssuesPage;
use crate::content::{Content, ListProject, OfServer};

/// What a page shows of a server that is not connected and has these projects.
fn content_of(projects: &[&str], cx: &mut App) -> Entity<Content> {
    let projects = projects.iter().map(|id| ListProject {
        id: ProjectId((*id).into()),
        title: (*id).into(),
    });
    let server = OfServer {
        projects: projects.collect(),
        ..OfServer::default()
    };
    cx.new(|_| {
        let mut content = Content::new(Sends::unheard(), |src| src.to_owned().into());
        content.show_server(server);
        content
    })
}

/// What the load-more footer draws: none, the button, or the spinner
/// alone, with its height.
#[derive(Debug, PartialEq)]
enum Footer {
    None,
    Button,
    Spinner,
}

fn footer(cx: &mut VisualTestContext) -> (Footer, Option<Pixels>) {
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let Some(bounds) = cx.debug_bounds("listing-load-more") else {
        return (Footer::None, None);
    };
    let button = cx.debug_bounds("listing-load-more-button").is_some();
    let spinner = cx.debug_bounds("listing-load-more-spinner").is_some();
    let state = match (button, spinner) {
        (true, false) => Footer::Button,
        (false, true) => Footer::Spinner,
        other => panic!("the footer draws one of its states, not {other:?}"),
    };
    (state, Some(bounds.size.height))
}

fn offline_host(cx: &mut TestAppContext) -> Entity<Content> {
    cx.update(|cx| {
        gpui_kit::init(cx);
        content_of(&["tern"], cx)
    })
}

#[gpui_kit::test]
fn the_issue_list_ends_in_the_same_load_more_footer(cx: &mut TestAppContext) {
    let content = offline_host(cx);
    let (page, cx) = cx.add_window_view(|window, cx| IssuesPage::new(content, None, window, cx));
    cx.run_until_parked();
    page.update(cx, |page, cx| {
        page.problem = None;
        page.reads = Reads::default();
        let mut first = testing::issues();
        first
            .next_cursors
            .insert("github.com 0".into(), "Y3Vyc29yOjU=".into());
        page.issues.take(first, false);
        cx.notify();
    });
    let (state, idle) = footer(cx);
    assert_eq!(state, Footer::Button);

    let more = page.update(cx, |page, cx| {
        cx.notify();
        page.reads.start(true)
    });
    assert_eq!(footer(cx), (Footer::Spinner, idle));

    // A failed read keeps the rows and offers the button again.
    page.update(cx, |page, cx| {
        assert!(page.reads.finish(more));
        page.problem = Some(Problem::Offline);
        cx.notify();
    });
    assert_eq!(footer(cx), (Footer::Button, idle));

    // The last page has no footer.
    page.update(cx, |page, cx| {
        page.problem = None;
        page.issues.take(testing::issues(), true);
        cx.notify();
    });
    assert_eq!(footer(cx).0, Footer::None);
}

#[gpui_kit::test]
fn a_row_says_how_the_step_that_works_on_it_stands_while_its_run_goes_on(cx: &mut TestAppContext) {
    let content = offline_host(cx);
    let mut threads = testing::threads().into_iter();
    let step = threads.find(|thread| thread.id.as_str() == "t-issue");
    let mut step = step.unwrap();
    step.lineage.workflow_step = Some(true);
    let of_page = content.clone();
    let (page, cx) = cx.add_window_view(|window, cx| IssuesPage::new(content, None, window, cx));
    cx.run_until_parked();
    page.update(cx, |page, cx| {
        page.problem = None;
        page.issues.take(testing::issues(), false);
        cx.notify();
    });
    let mut shown = |status, goes_on: bool, cx: &mut VisualTestContext| {
        step.status = status;
        let steps = goes_on.then(|| step.id.clone());
        let server = OfServer {
            threads: vec![step.clone()],
            steps: steps.into_iter().collect(),
            ..OfServer::default()
        };
        cx.update(|window, cx| {
            of_page.update(cx, |content, _| content.show_server(server));
            window.refresh();
            window.draw(cx).clear(cx);
        });
        let working = cx.debug_bounds("listing-agent-Working").is_some();
        (working, cx.debug_bounds("listing-agent-Failed").is_some())
    };
    assert_eq!(shown(ShellThreadStatus::Running, true, cx), (true, false));
    // It is done, and the run goes on to its next step.
    assert_eq!(
        shown(ShellThreadStatus::Completed, true, cx),
        (false, false)
    );
    assert_eq!(shown(ShellThreadStatus::Failed, true, cx), (false, true));
    assert_eq!(shown(ShellThreadStatus::Failed, false, cx), (false, false));
}
