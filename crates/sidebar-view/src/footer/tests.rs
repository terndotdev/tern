use gpui_kit::component::button::Button;
use gpui_kit::{
    Bounds, Context, InteractiveElement as _, IntoElement, ParentElement as _, Pixels, Render,
    Styled as _, TestAppContext, Window, div, px, transparent_black,
};
use tern_sidebar::width;

use super::{BottomRow, Page, Shown, bottom_row, icon_row, pages};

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
