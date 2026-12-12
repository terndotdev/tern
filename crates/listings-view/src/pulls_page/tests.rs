use gpui_kit::{TestAppContext, VisualTestContext, px};
use tern_protocol::ids::ProjectId;
use tern_protocol::pull_request_list::{ListProjectError, PullRequestListResult};

use super::PullRequestsPage;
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
            open_thread: |_, _, _| {},
            start_thread: |_, _, _, _| {},
            back: |_, _| {},
            fake: false,
        });
    });
    let (page, cx) = cx.add_window_view(PullRequestsPage::new);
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
    page.update(cx, |page, cx| {
        page.query.search = "sample search".into();
        cx.notify();
    });
    assert_empty_hint(cx, true);

    let refresh = page.update(cx, |page, cx| {
        page.query.search.clear();
        cx.notify();
        page.reads.start(false)
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(cx.debug_bounds("listing-loading").is_some());
    assert!(cx.debug_bounds("listing-empty-hint").is_none());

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
