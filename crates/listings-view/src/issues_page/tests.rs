use gpui_kit::{Pixels, TestAppContext, VisualTestContext};
use tern_listings::read::{Problem, Reads};
use tern_listings::testing;
use tern_protocol::ids::ProjectId;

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

#[gpui_kit::test]
fn the_issue_list_ends_in_the_same_load_more_footer(cx: &mut TestAppContext) {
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
            open_thread: |_, _, _| {},
            start_thread: |_, _, _, _| {},
            back: |_, _| {},
            open_link: host::open_link_in_system,
            image: |src| gpui_kit::ImageSource::from(src.to_owned()),
            fake: false,
        });
    });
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
