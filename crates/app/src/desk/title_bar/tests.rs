//! Whose title the top bar has.

use gpui_kit::{Context, TestAppContext, Window};

use crate::desk::test_support::{self, open_window};
use crate::desk::{Desk, ThreadId};
use crate::state::ListingKind;

#[test]
fn a_page_has_the_threads_title_put_away() {
    test_support::run_in_scratch(&format!("{}::pages_in_scratch", module_path!()));
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn pages_in_scratch(cx: &mut TestAppContext) {
    type Act = fn(&mut Desk, &mut Window, &mut Context<Desk>);
    let pages: [(Act, Act); 4] = [
        (Desk::open_archive, Desk::close_archive),
        (Desk::open_workflows, Desk::close_workflows),
        (
            |this, window, cx| this.open_listing(ListingKind::Pulls, window, cx),
            Desk::close_listing,
        ),
        (
            |this, window, cx| this.open_listing(ListingKind::Issues, window, cx),
            Desk::close_listing,
        ),
    ];
    let (workspace, cx) = open_window(cx);
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.select(Some(ThreadId("a".into())), cx);
            let has_title = |this: &Desk, cx: &mut Context<Desk>| {
                let place = this.title_bar_place(cx);
                assert_eq!(place.title.is_some(), place.controls.is_some());
                place.title.is_some()
            };
            assert!(has_title(this, cx));
            for (at, (open, close)) in pages.into_iter().enumerate() {
                open(this, window, cx);
                assert!(!has_title(this, cx), "page {at}");
                close(this, window, cx);
                assert!(has_title(this, cx), "after page {at}");
            }
        });
    });
}
