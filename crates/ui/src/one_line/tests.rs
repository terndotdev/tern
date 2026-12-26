use std::time::Duration;

use gpui_kit::{
    Context, InteractiveElement as _, IntoElement, ParentElement as _, Render, Styled as _,
    TestAppContext, Window, div, point, px, size,
};

use super::one_line;

/// Two lines that differ in how long they are, by the names of their rows, and
/// one with a line break.
const ROWS: [(&str, &str); 3] = [
    ("short", "Nightly"),
    ("long", "Approves edits by itself and asks before all else"),
    ("lines", "The first\nand the second"),
];

struct Rows;

impl Render for Rows {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let rows = ROWS.map(|(id, text)| one_line(id, text).debug_selector(|| id.into()));
        div().children(rows.map(|row| div().w_full().child(row)))
    }
}

#[gpui_kit::test]
fn a_line_stays_one_and_has_a_tooltip_only_where_it_is_cut(cx: &mut TestAppContext) {
    cx.update(gpui_kit::component::init);
    let (_, cx) = cx.add_window_view(|_, _| Rows);
    for (width, cut) in [(2000., [false; 3]), (160., [false, true, true])] {
        cx.simulate_resize(size(px(width), px(400.)));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let rows = ROWS.map(|(row, _)| cx.debug_bounds(row).unwrap());
        assert_eq!(rows.map(|row| row.size.height), [rows[0].size.height; 3]);
        for ((row, (_, whole)), cut) in rows.into_iter().zip(ROWS).zip(cut) {
            // The pointer rests on it until its tooltip would be open.
            let at = row.origin + point(px(4.), px(4.));
            cx.simulate_mouse_move(at, None, Default::default());
            cx.executor().advance_clock(Duration::from_secs(1));
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
            assert_eq!(cx.debug_bounds(whole).is_some(), cut, "{whole} in {width}");
        }
    }
}
