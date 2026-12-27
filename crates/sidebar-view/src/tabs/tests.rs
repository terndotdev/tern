use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::Root;
use gpui_kit::{
    AppContext as _, Context, IntoElement, ParentElement as _, Render, Styled as _, TestAppContext,
    VisualTestContext, Window, div, px,
};
use tern_l10n::Locale;
use tern_sidebar::width;

use super::{Live, Tab, tabs};
use crate::text::text;

/// The tabs in the narrowest sidebar.
struct Tabs {
    live: Live,
    pressed: Rc<Cell<Option<Tab>>>,
}

impl Render for Tabs {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pressed = self.pressed.clone();
        let show = move |tab, _: &mut Window, _: &mut gpui_kit::App| pressed.set(Some(tab));
        div()
            .w(px(width::MIN))
            .px_2()
            .child(tabs(Tab::Threads, self.live, show, cx))
    }
}

fn live(needs_review: usize, running: usize) -> Live {
    Live {
        needs_review,
        running,
    }
}

fn draw(live: Live, cx: &mut TestAppContext) -> (Rc<Cell<Option<Tab>>>, &mut VisualTestContext) {
    cx.update(gpui_kit::component::init);
    let pressed = Rc::new(Cell::new(None));
    let kept = pressed.clone();
    let (_, cx) = cx.add_window_view(|window, cx| {
        tern_ui::theme::install(cx);
        let tabs = cx.new(|_| Tabs { live, pressed });
        Root::new(tabs, window, cx)
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    (kept, cx)
}

#[test]
fn the_runs_that_go_on_are_said_in_words() {
    let english = text(Locale::English);
    assert_eq!(live(0, 0).words(english), None);
    assert_eq!(live(1, 0).words(english).as_deref(), Some("1 needs review"));
    assert_eq!(
        live(2, 3).words(english).as_deref(),
        Some("2 need review, 3 running")
    );
    let korean = text(Locale::Korean);
    assert_eq!(
        live(1, 2).words(korean).as_deref(),
        Some("확인 필요 1개, 진행 중 2개")
    );
}

#[gpui_kit::test]
fn the_workflows_tab_marks_what_goes_on_and_nothing_else(cx: &mut TestAppContext) {
    for (needs_review, running) in [(0, 0), (1, 0), (0, 2), (1, 2)] {
        let (_, cx) = draw(live(needs_review, running), cx);
        let marks = ["sidebar-runs-need-review", "sidebar-runs-running"];
        let shown = marks.map(|mark| cx.debug_bounds(mark).is_some());
        assert_eq!(shown, [needs_review > 0, running > 0]);
    }
}

#[gpui_kit::test]
fn a_tab_has_room_for_its_marks_in_the_narrowest_sidebar(cx: &mut TestAppContext) {
    let label = |cx: &mut VisualTestContext| {
        let label = cx.debug_bounds("sidebar-tab-workflows-label");
        label.unwrap().size.width
    };
    let (_, alone) = draw(live(0, 0), cx);
    let whole = label(alone);
    let (pressed, cx) = draw(live(12, 12), cx);
    assert_eq!(label(cx), whole, "the marks cut the label");
    let tab = cx.debug_bounds("sidebar-tab-workflows").unwrap();
    let mark = cx.debug_bounds("sidebar-runs-running").unwrap();
    assert!(mark.right() <= tab.right());

    cx.simulate_click(tab.center(), Default::default());
    assert_eq!(pressed.get(), Some(Tab::Workflows));
}
