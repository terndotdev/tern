use std::cell::RefCell;
use std::rc::Rc;

use gpui_kit::base::test_support;
use gpui_kit::component::Root;
use gpui_kit::component::menu::PopupMenu;
use gpui_kit::{AppContext as _, Modifiers, TestAppContext, VisualTestContext, px, size};
use tern_usage::read::{Answer, Problem};
use tern_usage::servers::{Link, Listed};

use super::UsagePage;

fn draw(cx: &mut VisualTestContext) {
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

fn check_status(cx: &mut VisualTestContext, status: &'static str) {
    draw(cx);
    assert!(cx.debug_bounds(status).is_some(), "missing {status}");
}

#[gpui_kit::test]
fn open_picker_tracks_reads_and_releases_each_popup(cx: &mut TestAppContext) {
    let popup = Rc::new(RefCell::new(None));
    let _observer = cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
        let popup = popup.clone();
        cx.observe_new::<PopupMenu>(move |_, _, cx| {
            *popup.borrow_mut() = Some(cx.weak_entity());
        })
    });
    let mut page = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        let content = cx.new(|_| crate::content::Content::alone());
        let usage = cx.new(|cx| UsagePage::new(content, cx));
        page = Some(usage.clone());
        Root::new(usage, window, cx)
    });
    cx.simulate_resize(size(px(1100.), px(720.)));
    cx.run_until_parked();
    let page = page.unwrap();
    page.update(cx, |page, cx| {
        page.reads.set_listed(vec![Listed {
            key: "b".into(),
            label: "B".into(),
            link: Link::Connected,
        }]);
        cx.notify();
    });
    let finish = |cx: &mut VisualTestContext, offline: bool| {
        page.update(cx, |page, cx| {
            let input = page.asked.clone();
            let summary = tern_usage::testing::summary(&input, tern_usage::testing::Fake::Data);
            let id = page.reads.start("b");
            page.land(
                "b",
                id,
                if offline {
                    Err(Problem::Offline)
                } else {
                    Ok(Answer { input, summary })
                },
                cx,
            );
        });
    };
    finish(cx, false);
    for attempt in 0..3 {
        draw(cx);
        let button = cx.update(|window, _| {
            test_support::find(window, &[], &"usage-server".into())
                .unwrap()
                .bounds()
        });
        cx.simulate_click(button.center(), Modifiers::default());
        check_status(cx, "usage-status-Ready");
        let opened = popup.borrow_mut().take().unwrap();
        cx.simulate_keystrokes(if attempt == 0 { "up" } else { "down down" });
        finish(cx, false);
        check_status(cx, "usage-status-Ready");
        // A status-only change keeps the highlighted server, even while
        // a read is outstanding.
        page.update(cx, |page, cx| {
            page.reads.start("b");
            cx.notify();
        });
        check_status(cx, "usage-status-Refreshing");
        finish(cx, false);
        if attempt == 2 {
            cx.simulate_keystrokes("enter");
            assert!(!page.read_with(cx, |page, _| page.reads.selection().includes("b")));
            break;
        }
        finish(cx, true);
        check_status(cx, "usage-status-Connecting");
        // Adding a note changes the items. Enter must not activate a
        // different row at the old index.
        cx.simulate_keystrokes("enter");
        check_status(cx, "usage-status-Connecting");
        finish(cx, false);
        check_status(cx, "usage-status-Ready");
        assert!(opened.upgrade().is_some());
        cx.simulate_keystrokes("escape");
        draw(cx);
        cx.run_until_parked();
        assert!(opened.upgrade().is_none());
    }
}
