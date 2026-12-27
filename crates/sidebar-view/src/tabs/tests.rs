use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::component::Root;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AppContext as _, Bounds, Context, IntoElement, ParentElement as _, Pixels, Render, Styled as _,
    TestAppContext, VisualTestContext, Window, div, px, size,
};
use tern_l10n::Locale;
use tern_sidebar::width;
use tern_ui::text::ChosenLocale;

use super::{Live, Tab, shown, spoken, tabs};
use crate::text::text;

const WORKFLOWS: &str = "sidebar-tab-workflows";
const NEEDS_REVIEW: &str = "sidebar-runs-need-review";
const RUNNING: &str = "sidebar-runs-running";

/// The size of the tabs' text, `text_xs` at the default text size.
const TEXT: f32 = 12.;
/// How wide the tests' font draws every character, in parts of its size. Real
/// ones draw the tabs' English narrower.
const CHARACTER: f32 = 0.6;

/// The tabs in a sidebar of a width.
struct Tabs {
    sidebar: f32,
    live: Live,
    locked: bool,
    pressed: Rc<Cell<Option<Tab>>>,
}

impl Render for Tabs {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pressed = self.pressed.clone();
        let show = move |tab, _: &mut Window, _: &mut gpui_kit::App| pressed.set(Some(tab));
        div()
            .w(px(self.sidebar))
            .px_2()
            // The sidebar's own, which its width counts.
            .border_r_1()
            .child(tabs(Tab::Threads, self.live, self.locked, show, cx))
    }
}

fn live(needs_review: usize, running: usize) -> Live {
    Live {
        needs_review,
        running,
    }
}

fn draw(
    sidebar: f32,
    live: Live,
    locale: Locale,
    cx: &mut TestAppContext,
) -> (Rc<Cell<Option<Tab>>>, &mut VisualTestContext) {
    draw_locked(false, sidebar, live, locale, cx)
}

fn draw_locked(
    locked: bool,
    sidebar: f32,
    live: Live,
    locale: Locale,
    cx: &mut TestAppContext,
) -> (Rc<Cell<Option<Tab>>>, &mut VisualTestContext) {
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        cx.set_global(ChosenLocale(Some(locale)));
    });
    let pressed = Rc::new(Cell::new(None));
    let kept = pressed.clone();
    let (_, cx) = cx.add_window_view(|window, cx| {
        tern_ui::theme::install(cx);
        let tabs = cx.new(|_| Tabs {
            sidebar,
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
fn a_tab_counts_to_99_and_its_words_have_the_exact_number() {
    let counts = [1, 99, 100, 12_345].map(shown);
    assert_eq!(counts, ["1", "99", "99+", "99+"]);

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
    let (_, cx) = draw(width::MIN, live(100, 250), Locale::English, cx);
    let tab = bounds(WORKFLOWS, cx);
    cx.simulate_mouse_move(tab.center(), None, Default::default());
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    bounds("100 need review, 250 running", cx);
}

#[gpui_kit::test]
fn the_workflows_tab_marks_what_goes_on_and_nothing_else(cx: &mut TestAppContext) {
    for (needs_review, running) in [(0, 0), (1, 0), (0, 2), (1, 2)] {
        let live = live(needs_review, running);
        let (_, cx) = draw(width::MIN, live, Locale::English, cx);
        let shown = [NEEDS_REVIEW, RUNNING].map(|mark| cx.debug_bounds(mark).is_some());
        assert_eq!(shown, [needs_review > 0, running > 0]);
    }
}

#[gpui_kit::test]
fn the_narrowest_sidebar_has_room_for_both_labels_and_the_widest_marks(cx: &mut TestAppContext) {
    const LABELS: [&str; 2] = ["sidebar-tab-threads-label", "sidebar-tab-workflows-label"];
    for locale in [Locale::English, Locale::Korean] {
        let sizes = |sidebar, cx: &mut TestAppContext| {
            let (_, cx) = draw(sidebar, live(100, 100), locale, cx);
            [LABELS[0], LABELS[1], NEEDS_REVIEW, RUNNING].map(|part| bounds(part, cx).size)
        };
        let whole = sizes(800., cx);
        assert_eq!(sizes(width::MIN, cx), whole, "cut in {locale:?}");

        // What is left on both sides of what the tabs hold.
        let (_, cx) = draw(width::MIN, live(100, 100), locale, cx);
        let [threads, workflows] = LABELS.map(|label| bounds(label, cx));
        let ends = [
            ("sidebar-tab-threads", threads.left(), threads.right()),
            (WORKFLOWS, workflows.left(), bounds(RUNNING, cx).right()),
        ];
        // A tab's border and padding.
        let edges = px(2. * (1. + 4.));
        let left = ends.map(|(tab, start, end)| bounds(tab, cx).size.width - (end - start) - edges);
        // A syllable of Hangul is up to as wide as its font's size.
        let text = text(locale);
        let characters = text.threads.chars().chain(text.workflows.chars());
        let syllables = characters.filter(|character| !character.is_ascii());
        let wider = syllables.count() as f32 * (1. - CHARACTER) * TEXT;
        assert!(
            left[0] + left[1] >= px(wider),
            "{left:?} left in {locale:?}, and {wider} needed"
        );
    }
}

#[gpui_kit::test]
fn a_press_on_a_tab_shows_it(cx: &mut TestAppContext) {
    let (pressed, cx) = draw(width::MIN, live(0, 0), Locale::English, cx);
    let tab = bounds(WORKFLOWS, cx);
    cx.simulate_click(tab.center(), Default::default());
    assert_eq!(pressed.get(), Some(Tab::Workflows));
}

#[gpui_kit::test]
fn a_locked_tab_takes_neither_a_press_nor_the_keyboard(cx: &mut TestAppContext) {
    let none = live(0, 0);
    for (locked, expected) in [(false, Some(Tab::Threads)), (true, None)] {
        let (pressed, cx) = draw_locked(locked, width::MIN, none, Locale::English, cx);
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
