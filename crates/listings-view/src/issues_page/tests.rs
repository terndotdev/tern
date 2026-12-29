use std::collections::HashSet;

use gpui_kit::{Global, Pixels, TestAppContext, VisualTestContext};
use tern_listings::read::{Problem, Reads};
use tern_listings::testing;
use tern_protocol::ids::ProjectId;
use tern_protocol::shell::{ShellThreadStatus, ThreadShell};

use super::IssuesPage;
use crate::host;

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

fn offline_host(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_global(host::Host {
            backend: |_| None,
            projects: |_| {
                vec![host::ListProject {
                    id: ProjectId("tern".into()),
                    title: "tern".into(),
                }]
            },
            threads: |_| Vec::new(),
            step_threads: |_| HashSet::new(),
            open_thread: |_, _, _| {},
            start_thread: |_, _, _, _| {},
            back: |_, _| {},
            open_link: host::open_link_in_system,
            image: |src| gpui_kit::ImageSource::from(src.to_owned()),
            fake: false,
        });
    });
}

#[gpui_kit::test]
fn the_issue_list_ends_in_the_same_load_more_footer(cx: &mut TestAppContext) {
    offline_host(cx);
    let (page, cx) = cx.add_window_view(|window, cx| IssuesPage::new(None, window, cx));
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

/// The one thread there is, and whether the run it is a step of goes on.
struct Step(ThreadShell, bool);

impl Global for Step {}

#[gpui_kit::test]
fn a_row_says_how_the_step_that_works_on_it_stands_while_its_run_goes_on(cx: &mut TestAppContext) {
    offline_host(cx);
    let mut threads = testing::threads().into_iter();
    let step = threads.find(|thread| thread.id.as_str() == "t-issue");
    let mut step = step.unwrap();
    step.lineage.workflow_step = Some(true);
    step.status = ShellThreadStatus::Running;
    cx.update(|cx| {
        cx.set_global(Step(step, true));
        let host = cx.global_mut::<host::Host>();
        host.threads = |cx| vec![cx.global::<Step>().0.clone()];
        host.step_threads = |cx| {
            let Step(step, goes_on) = cx.global();
            goes_on.then(|| step.id.clone()).into_iter().collect()
        };
    });
    let (page, cx) = cx.add_window_view(|window, cx| IssuesPage::new(None, window, cx));
    cx.run_until_parked();
    page.update(cx, |page, cx| {
        page.problem = None;
        page.issues.take(testing::issues(), false);
        cx.notify();
    });
    let shown = |status, goes_on, cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            let Step(step, run) = cx.global_mut();
            (step.status, *run) = (status, goes_on);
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
