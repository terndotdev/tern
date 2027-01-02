use gpui_kit::component::Root;
use gpui_kit::{
    AppContext as _, Context, Entity, IntoElement, KeyBinding, KeyUpEvent, Keystroke, Modifiers,
    ParentElement as _, Render, ScrollDelta, ScrollEvent, Styled as _, TestAppContext,
    VisualTestContext, Window, div, point, px, size,
};
use tern_usage::read::Answer;

use super::super::{UsagePage, overlay};
use crate::ClosePage;

struct TestPage(Entity<UsagePage>);

impl Render for TestPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(overlay(&self.0, window, cx))
    }
}

fn draw(cx: &mut VisualTestContext) {
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

fn activate(cx: &mut VisualTestContext, key: &'static str) {
    cx.simulate_keystrokes(key);
    cx.simulate_event(KeyUpEvent {
        keystroke: Keystroke::parse(key).unwrap(),
    });
    draw(cx);
}

#[gpui_kit::test]
fn model_dialog_close_returns_to_the_scrolled_row(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
        cx.bind_keys([KeyBinding::new("escape", ClosePage, Some(crate::CONTEXT))]);
    });
    let mut page = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        let content = cx.new(|_| crate::content::Content::alone());
        let usage = cx.new(|cx| UsagePage::new(content, cx));
        page = Some(usage.clone());
        let view = cx.new(|_| TestPage(usage));
        Root::new(view, window, cx)
    });
    cx.simulate_resize(size(px(1100.), px(720.)));
    cx.run_until_parked();
    page.unwrap().update(cx, |page, cx| {
        let input = page.asked.clone();
        let summary = tern_usage::testing::summary(&input, tern_usage::testing::Fake::Data);
        page.reads.set_listed(vec![tern_usage::servers::Listed {
            key: "mac".into(),
            label: "Mac".into(),
            link: tern_usage::servers::Link::Connected,
        }]);
        let id = page.reads.start("mac");
        page.land("mac", id, Ok(Answer { input, summary }), cx);
    });
    draw(cx);
    let row = |cx: &mut VisualTestContext| cx.debug_bounds("usage-model-row-0").unwrap();
    let before = row(cx);
    cx.simulate_event(ScrollEvent {
        position: point(px(400.), px(450.)),
        delta: ScrollDelta::Pixels(point(px(0.), px(-2000.))),
        ..Default::default()
    });
    draw(cx);
    let scrolled = row(cx);
    assert!(scrolled.top() < before.top());
    assert!(scrolled.bottom() < px(680.));

    cx.simulate_click(scrolled.center(), Modifiers::default());
    draw(cx);
    assert!(cx.debug_bounds("dialog-0").is_some());
    cx.simulate_keystrokes("escape");
    draw(cx);
    assert!(cx.debug_bounds("dialog-0").is_none());
    assert_eq!(row(cx), scrolled);

    // The row took focus back, so a new keyboard activation opens it again.
    activate(cx, "enter");
    let dialog = cx.debug_bounds("dialog-0").unwrap();
    let close = point(dialog.right() - px(28.), dialog.top() + px(28.));
    cx.simulate_click(close, Modifiers::default());
    draw(cx);
    assert!(cx.debug_bounds("dialog-0").is_none());
    assert_eq!(row(cx), scrolled);
    activate(cx, "space");
    assert!(cx.debug_bounds("dialog-0").is_some());
}
