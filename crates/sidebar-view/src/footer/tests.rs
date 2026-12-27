use gpui_kit::component::button::Button;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Bounds, Context, InteractiveElement as _, IntoElement, ParentElement as _, Pixels, Render,
    StatefulInteractiveElement as _, Styled as _, TestAppContext, Window, div, px, size,
    transparent_black,
};
use tern_sidebar::width;

use super::{BottomRow, Page, Shown, bottom_row, callout, icon_row, pages};

/// How many pages have a button while the server runs workflows.
const PAGES: usize = 6;

#[test]
fn the_footer_trades_its_icons_for_back_on_the_pages() {
    assert_eq!(bottom_row(Shown::Thread), Some(BottomRow::Icons));
    assert_eq!(bottom_row(Shown::Archive), Some(BottomRow::Back));
    assert_eq!(bottom_row(Shown::PullRequests), Some(BottomRow::Back));
    assert_eq!(bottom_row(Shown::Issues), Some(BottomRow::Back));
    assert_eq!(bottom_row(Shown::Workflows), Some(BottomRow::Back));
    // Settings draws its own sidebar, with its own way back.
    assert_eq!(bottom_row(Shown::Settings), None);
}

#[test]
fn the_workflows_have_a_button_only_while_the_server_runs_them() {
    let on = [
        Page::Settings,
        Page::PullRequests,
        Page::Issues,
        Page::Usage,
        Page::Workflows,
        Page::Archive,
    ];
    assert!(pages(true).eq(on));
    let others = on.into_iter().filter(|page| *page != Page::Workflows);
    assert!(pages(false).eq(others));
}

/// The footer's buttons in a sidebar of a width, with an update's or without.
struct Buttons {
    sidebar: f32,
    update: bool,
}

const IDS: [&str; PAGES] = ["one", "two", "three", "four", "five", "six"];

impl Render for Buttons {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        // One with a dot is as large as the others.
        let pages = IDS.map(|id| {
            let mark = (id == "five").then(transparent_black);
            (Button::new(id).debug_selector(|| id.into()), mark)
        });
        let update = div().size(px(32.)).debug_selector(|| "update".into());
        div()
            .w(px(self.sidebar))
            // The sidebar's own, which its width counts.
            .border_r_1()
            .child(icon_row(
                pages,
                self.update.then(|| update.into_any_element()),
            ))
    }
}

/// Where the pages' buttons are, and an update's.
fn placed(
    sidebar: f32,
    update: bool,
    cx: &mut TestAppContext,
) -> ([Bounds<Pixels>; PAGES], Option<Bounds<Pixels>>) {
    cx.update(gpui_kit::init);
    let (_, cx) = cx.add_window_view(|_, _| Buttons { sidebar, update });
    let pages = IDS.map(|id| cx.debug_bounds(id).unwrap());
    (pages, cx.debug_bounds("update"))
}

#[gpui_kit::test]
fn the_pages_buttons_stay_where_they_are_beside_an_update_and_at_every_width(
    cx: &mut TestAppContext,
) {
    for sidebar in [width::MIN, width::DEFAULT, 320., 480.] {
        for update in [false, true] {
            let (pages, update) = placed(sidebar, update, cx);
            let lefts = pages.map(|page| page.left());
            assert_eq!(lefts, [8., 44., 80., 116., 152., 188.].map(px));
            assert!(pages.iter().all(|page| page.size.width == px(32.)));
            if let Some(update) = update {
                // Under the last server button, inside the border.
                assert_eq!(update.right(), px(sidebar - 1. - 4.));
            }
        }
    }
}

#[gpui_kit::test]
fn the_narrowest_sidebar_has_just_the_room_for_every_button(cx: &mut TestAppContext) {
    let (pages, update) = placed(width::MIN, true, cx);
    let update = update.unwrap();
    assert_eq!(update.size.width, px(32.));
    // The same gap as between the pages' buttons.
    assert_eq!(update.left() - pages[PAGES - 1].right(), px(4.));
}

/// The end of a sidebar of a width: its last row, the line of the servers,
/// the news, if there are any, and the row with the update's button, with a
/// callout over that, or without.
struct End {
    sidebar: f32,
    news: bool,
    callout: bool,
    /// How often the last row was clicked.
    clicked: usize,
}

impl Render for End {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let update = div().size(px(32.)).debug_selector(|| "update".into());
        // Wider than the callout gets.
        let content = div().h(px(60.)).w(px(400.)).max_w_full().into_any_element();
        let callout = self
            .callout
            .then(|| callout::over_the_button(content, !self.news, cx));
        let row = div()
            .id("row")
            .debug_selector(|| "row".into())
            .h(px(100.))
            .on_click(cx.listener(|end, _, _, _| end.clicked += 1));
        // As the footer lays them out.
        let notes = div()
            .flex()
            .flex_col()
            .gap_1()
            .pl(px(18.))
            .pr_2()
            .child(div().relative().w_full().h(px(24.)).children(callout))
            .when(self.news, |notes| {
                notes.child(div().h(px(30.)).debug_selector(|| "news".into()))
            });
        div().size_full().flex().flex_col().justify_end().child(
            div()
                .w(px(self.sidebar))
                .border_r_1()
                .flex()
                .flex_col()
                .gap_1()
                .child(row)
                .child(notes)
                .child(icon_row([], Some(update.into_any_element()))),
        )
    }
}

#[gpui_kit::test]
fn the_callout_ends_with_the_updates_button_and_stays_in_the_sidebar(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    for sidebar in [width::MIN, 320., 480.] {
        for news in [false, true] {
            let (_, cx) = cx.add_window_view(|_, _| End {
                sidebar,
                news,
                callout: true,
                clicked: 0,
            });
            cx.simulate_resize(size(px(1000.), px(400.)));
            let card = cx.debug_bounds("sidebar-callout").unwrap();
            let button = cx.debug_bounds("update").unwrap();
            assert_eq!(card.right(), button.right());
            assert!(card.left() >= px(4.) && card.size.width <= px(280.));
            // Over the button, or over the news, which it leaves to be read.
            let under = match news {
                true => cx.debug_bounds("news").unwrap(),
                false => button,
            };
            assert_eq!(under.top() - card.bottom(), px(6.));
        }
    }
}

#[gpui_kit::test]
fn the_callout_moves_nothing_and_takes_only_the_clicks_on_it(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let (end, cx) = cx.add_window_view(|_, _| End {
        sidebar: 480.,
        news: false,
        callout: false,
        clicked: 0,
    });
    cx.simulate_resize(size(px(1000.), px(400.)));
    let row = cx.debug_bounds("row").unwrap();
    end.update(cx, |end, cx| {
        end.callout = true;
        cx.notify();
    });
    cx.run_until_parked();
    assert_eq!(cx.debug_bounds("row").unwrap(), row);

    let card = cx.debug_bounds("sidebar-callout").unwrap();
    let shared = card.intersect(&row).center();
    cx.simulate_click(shared, Default::default());
    assert_eq!(end.read_with(cx, |end, _| end.clicked), 0);
    // The same row beside the card.
    cx.simulate_click(gpui_kit::point(px(20.), shared.y), Default::default());
    assert_eq!(end.read_with(cx, |end, _| end.clicked), 1);
}
