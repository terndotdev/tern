use std::collections::HashSet;

use gpui_kit::{Global, Pixels, TestAppContext, VisualTestContext, px};
use tern_listings::read::{Problem, Reads};
use tern_listings::{pulls, testing};
use tern_protocol::ids::ProjectId;
use tern_protocol::pull_request_list::{
    ListProjectError, PullRequestListResult, PullRequestListState,
};
use tern_protocol::shell::{ShellThreadStatus, ThreadShell};

use super::{Detail, PullRequestsPage};
use crate::host;

fn assert_empty_hint(cx: &mut VisualTestContext, has_action: bool) {
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let hint = cx
        .debug_bounds("listing-empty-hint")
        .expect("the state draws its hint");
    assert!(hint.size.height > px(0.));
    assert_eq!(
        cx.debug_bounds("listing-empty-actions").is_some(),
        has_action
    );
}

#[gpui_kit::test]
fn empty_and_failed_pull_request_lists_keep_hints_without_a_retry_button(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_global(host::Host {
            backend: |_| None,
            projects: |_| {
                vec![host::ListProject {
                    id: ProjectId("sample".into()),
                    title: "Sample".into(),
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
    let (page, cx) = cx.add_window_view(|window, cx| PullRequestsPage::new(None, window, cx));
    cx.run_until_parked();

    // Offline before any answer.
    assert_empty_hint(cx, false);

    page.update(cx, |page, cx| {
        page.problem = None;
        page.pulls.take(PullRequestListResult::default(), false);
        cx.notify();
    });
    assert_empty_hint(cx, false);

    // Search still offers its distinct Clear search action.
    cx.update(|window, cx| {
        page.update(cx, |page, cx| {
            page.set_search("sample search".into(), window, cx);
            assert!(page.pulls.result.is_none());
        });
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(cx.debug_bounds("listing-loading").is_some());
    assert!(cx.debug_bounds("listing-empty-hint").is_none());
    page.update(cx, |page, cx| {
        page._settle = None;
        let id = page.reads.start(false);
        assert!(page.reads.finish(id));
        page.pulls.take(PullRequestListResult::default(), false);
        cx.notify();
    });
    assert_empty_hint(cx, true);

    cx.update(|window, cx| {
        page.update(cx, |page, cx| {
            page.set_search(String::new(), window, cx);
            assert!(page.query.search.is_empty());
        });
    });
    let initial = page.update(cx, |page, cx| {
        page._settle = None;
        cx.notify();
        page.reads.start(false)
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(cx.debug_bounds("listing-loading").is_some());
    assert!(cx.debug_bounds("listing-empty-hint").is_none());

    page.update(cx, |page, cx| {
        assert!(page.reads.finish(initial));
        page.pulls.take(PullRequestListResult::default(), false);
        cx.notify();
    });
    assert_empty_hint(cx, false);

    let refresh = page.update(cx, |page, cx| {
        cx.notify();
        page.reads.start(false)
    });
    assert_empty_hint(cx, false);
    assert!(cx.debug_bounds("listing-loading").is_none());

    page.update(cx, |page, cx| {
        assert!(page.reads.finish(refresh));
        page.errors.push(ListProjectError {
            project_id: ProjectId("sample".into()),
            project_title: "Sample".into(),
            message: "Sign in to the sample GitHub host.".into(),
        });
        cx.notify();
    });
    assert_empty_hint(cx, false);
}

#[gpui_kit::test]
fn a_new_query_disposes_the_old_list_and_detail_during_the_debounce(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (page, cx) = cx.add_window_view(|window, cx| PullRequestsPage::new(None, window, cx));
    cx.run_until_parked();
    cx.update(|window, cx| {
        page.update(cx, |page, cx| {
            page.problem = None;
            page.pulls.take(testing::pull_requests(), false);
            let key = pulls::key(&page.pulls.entries()[0]);
            page.selected = Some(key.clone());
            page.detail = Some((key, Detail::Loading));
            let refresh = page.reads.start(false);
            assert!(!page.pulls.entries().is_empty());
            assert!(page.render_detail(cx).is_some());

            page.set_search("another query".to_owned(), window, cx);

            assert!(page.pulls.result.is_none());
            assert!(page.selected.is_none());
            assert!(page.detail.is_none());
            assert!(!page.reads.finish(refresh));
            assert!(page.reads.loading_first_page());
        });
    });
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
fn the_list_ends_in_one_load_more_footer_that_keeps_its_height_while_it_reads(
    cx: &mut TestAppContext,
) {
    offline_host(cx);
    let (page, cx) = cx.add_window_view(|window, cx| PullRequestsPage::new(None, window, cx));
    cx.run_until_parked();
    page.update(cx, |page, cx| {
        page.problem = None;
        page.reads = Reads::default();
        page.pulls.take(testing::pull_requests(), false);
        cx.notify();
    });
    let (state, idle) = footer(cx);
    assert_eq!(state, Footer::Button);

    let more = page.update(cx, |page, cx| {
        cx.notify();
        page.reads.start(true)
    });
    let (state, loading) = footer(cx);
    assert_eq!(state, Footer::Spinner);
    assert_eq!(loading, idle, "the footer keeps its height");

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
        let mut last = testing::pull_requests();
        last.truncated = false;
        page.pulls.take(last, true);
        cx.notify();
    });
    assert_eq!(footer(cx).0, Footer::None);
}

#[gpui_kit::test]
fn a_list_empty_under_filters_with_more_to_read_offers_the_same_footer(cx: &mut TestAppContext) {
    offline_host(cx);
    let (page, cx) = cx.add_window_view(|window, cx| PullRequestsPage::new(None, window, cx));
    cx.run_until_parked();
    page.update(cx, |page, cx| {
        page.problem = None;
        page.reads = Reads::default();
        page.query.state = PullRequestListState::Closed;
        let mut empty = testing::pull_requests();
        empty.entries.clear();
        page.pulls.take(empty, false);
        cx.notify();
    });
    let (state, idle) = footer(cx);
    assert_eq!(state, Footer::Button);
    assert!(cx.debug_bounds("listing-empty-actions").is_some());

    page.update(cx, |page, cx| {
        page.reads.start(true);
        cx.notify();
    });
    assert_eq!(footer(cx), (Footer::Spinner, idle));
}

#[gpui_kit::test]
fn a_page_the_setting_opened_on_a_project_no_host_reads_shows_every_project(
    cx: &mut TestAppContext,
) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_global(host::Host {
            backend: |_| None,
            projects: |_| Vec::new(),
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
    let sample = ProjectId("sample".into());
    let opened = sample.clone();
    let (page, cx) =
        cx.add_window_view(move |window, cx| PullRequestsPage::new(Some(opened), window, cx));
    cx.run_until_parked();
    page.update(cx, |page, cx| {
        assert_eq!(page.query.project.as_ref(), Some(&sample));
        // A host reads it: the page stays on it, and a later answer that
        // lists none no longer widens it.
        assert!(!page.widen(1, cx));
        assert!(!page.widen(0, cx));
        assert_eq!(page.query.project.as_ref(), Some(&sample));
    });

    let opened = sample.clone();
    let (page, cx) =
        cx.add_window_view(move |window, cx| PullRequestsPage::new(Some(opened), window, cx));
    cx.run_until_parked();
    page.update(cx, |page, cx| {
        assert!(page.widen(0, cx));
        assert_eq!(page.query.project, None);
    });

    // A project the user picked stays, even when no host reads it.
    let opened = sample.clone();
    let (page, cx) =
        cx.add_window_view(move |window, cx| PullRequestsPage::new(Some(opened), window, cx));
    cx.run_until_parked();
    page.update(cx, |page, cx| {
        let other = ProjectId("other".into());
        page.set_query(|query| query.project = Some(other.clone()), cx);
        assert!(!page.widen(0, cx));
        assert_eq!(page.query.project, Some(other));
    });
}

/// The one thread there is, and whether the run it is a step of goes on.
struct Step(ThreadShell, bool);

impl Global for Step {}

#[gpui_kit::test]
fn a_row_says_how_the_step_that_works_on_it_stands_while_its_run_goes_on(cx: &mut TestAppContext) {
    offline_host(cx);
    let mut threads = testing::threads().into_iter();
    let step = threads.find(|thread| thread.id.as_str() == "t-linked");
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
    let (page, cx) = cx.add_window_view(|window, cx| PullRequestsPage::new(None, window, cx));
    cx.run_until_parked();
    page.update(cx, |page, cx| {
        page.problem = None;
        page.pulls.take(testing::pull_requests(), false);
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
