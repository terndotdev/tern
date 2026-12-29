use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::component::{ActiveTheme as _, Root};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AppContext as _, Bounds, Context, IntoElement, ParentElement as _, Pixels, Render,
    TestAppContext, VisualTestContext, Window, div, px, size,
};
use tern_l10n::Locale;
use tern_ui::text::ChosenLocale;

use super::{Live, Tab, spoken, tabs};
use crate::text::text;

const WORKFLOWS: &str = "sidebar-tab-workflows";
const MARK: &str = "sidebar-runs-mark";

struct Tabs {
    live: Live,
    locked: bool,
    pressed: Rc<Cell<Option<Tab>>>,
}

impl Render for Tabs {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pressed = self.pressed.clone();
        let show = move |tab, _: &mut Window, _: &mut gpui_kit::App| pressed.set(Some(tab));
        div().child(tabs(Tab::Threads, self.live, self.locked, show, cx))
    }
}

fn live(needs_review: usize, running: usize) -> Live {
    Live {
        needs_review,
        running,
    }
}

fn draw(
    locked: bool,
    live: Live,
    cx: &mut TestAppContext,
) -> (Rc<Cell<Option<Tab>>>, &mut VisualTestContext) {
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        cx.set_global(ChosenLocale(Some(Locale::English)));
    });
    let pressed = Rc::new(Cell::new(None));
    let kept = pressed.clone();
    let (_, cx) = cx.add_window_view(|window, cx| {
        tern_ui::theme::install(cx);
        let tabs = cx.new(|_| Tabs {
            live,
            locked,
            pressed,
        });
        Root::new(tabs, window, cx)
    });
    cx.simulate_resize(size(px(1000.), px(400.)));
    cx.update(|window, cx| window.draw(cx).clear(cx));
    (kept, cx)
}

fn bounds(selector: &'static str, cx: &mut VisualTestContext) -> Bounds<Pixels> {
    let bounds = cx.debug_bounds(selector);
    bounds.unwrap_or_else(|| panic!("{selector} is not on screen"))
}

#[test]
fn the_words_of_the_workflows_say_what_goes_on() {
    let words = |live: Live, locale| live.words(text(locale));
    assert_eq!(words(live(0, 0), Locale::English), None);
    for (live, english, korean) in [
        (live(1, 0), "1 needs review", "확인 필요 1개"),
        (live(0, 99), "99 running", "진행 중 99개"),
        (
            live(100, 250),
            "100 need review, 250 running",
            "확인 필요 100개, 진행 중 250개",
        ),
    ] {
        assert_eq!(words(live, Locale::English).as_deref(), Some(english));
        assert_eq!(words(live, Locale::Korean).as_deref(), Some(korean));
    }
    assert_eq!(
        spoken("Workflows", Some("100 need review, 250 running")),
        "Workflows. 100 need review, 250 running"
    );
    assert_eq!(spoken("Workflows", None), "Workflows");
}

#[gpui_kit::test]
fn the_tooltip_has_the_exact_number(cx: &mut TestAppContext) {
    let (_, cx) = draw(false, live(100, 250), cx);
    let tab = bounds(WORKFLOWS, cx);
    cx.simulate_mouse_move(tab.center(), None, Default::default());
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    bounds("Workflows. 100 need review, 250 running", cx);
}

#[gpui_kit::test]
fn the_workflows_have_a_mark_only_while_something_goes_on(cx: &mut TestAppContext) {
    for (needs_review, running) in [(0, 0), (1, 0), (0, 2), (1, 2)] {
        let live = live(needs_review, running);
        let (_, cx) = draw(false, live, cx);
        let marked = cx.debug_bounds(MARK).is_some();
        assert_eq!(marked, needs_review + running > 0);
        cx.update(|_, cx| {
            let theme = cx.theme();
            let color = match (needs_review, running) {
                (0, 0) => None,
                (0, _) => Some(theme.info),
                _ => Some(theme.warning),
            };
            assert_eq!(live.color(cx), color);
        });
    }
}

#[gpui_kit::test]
fn a_press_on_a_tab_shows_it(cx: &mut TestAppContext) {
    let (pressed, cx) = draw(false, live(0, 0), cx);
    let tab = bounds(WORKFLOWS, cx);
    cx.simulate_click(tab.center(), Default::default());
    assert_eq!(pressed.get(), Some(Tab::Workflows));
}

#[gpui_kit::test]
fn a_locked_tab_takes_neither_a_press_nor_the_keyboard(cx: &mut TestAppContext) {
    let none = live(0, 0);
    for (locked, expected) in [(false, Some(Tab::Threads)), (true, None)] {
        let (pressed, cx) = draw(locked, none, cx);
        cx.update(|window, cx| {
            window.focus_next(cx);
            window.press("enter", cx);
        });
        assert_eq!(pressed.take(), expected);
        let tab = bounds(WORKFLOWS, cx);
        cx.simulate_click(tab.center(), Default::default());
        assert_eq!(pressed.get().is_some(), !locked);
    }
}
