//! A dialog's body leaves room for the focus ring of a field at its edges, and
//! the room moves nothing: the title, the body and the footer stay where the
//! kit's own dialog puts them.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::dialog::Dialog;
use gpui_kit::component::{Root, Theme, WindowExt as _, v_flex};
use gpui_kit::{
    AbsoluteLength, App, AppContext as _, Bounds, Empty, InteractiveElement as _, IntoElement,
    ParentElement as _, Pixels, SharedString, Styled as _, TestAppContext, VisualTestContext,
    Window, canvas, div, point, px, rems, size,
};

/// How far outside a field the kit draws its focus ring.
const RING: Pixels = px(3.);

/// Where a field is, and the part of the window it can draw in.
type Drawn = Rc<Cell<Option<(Bounds<Pixels>, Bounds<Pixels>)>>>;

/// Stands in for a field: notes where it is and what clips it.
fn field(drawn: &Drawn) -> impl IntoElement + use<> {
    let drawn = drawn.clone();
    canvas(
        move |bounds, window, _| drawn.set(Some((bounds, window.content_mask().bounds))),
        |_, _, _, _| {},
    )
    .w_full()
    .h(px(32.))
}

/// Opens the dialog `build` makes in a window of its own, with text at
/// `font_size`, and draws it at rest.
fn open(
    font_size: Pixels,
    build: impl Fn(Dialog, &mut Window, &mut App) -> Dialog + 'static,
    cx: &mut TestAppContext,
) -> &mut VisualTestContext {
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
        Theme::update(cx, |theme| theme.font_size = font_size);
    });
    let (_, cx) = cx.add_window_view(|window, cx| Root::new(cx.new(|_| Empty), window, cx));
    cx.simulate_resize(size(px(1000.), px(800.)));
    cx.update(|window, cx| window.open_dialog(cx, build));
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx
}

/// Checks that nothing clips the ring of `first`, at the body's top, or of
/// `last`, at its bottom.
fn assert_rings_are_whole(first: &Drawn, last: &Drawn) {
    for drawn in [first, last] {
        let (field, clip) = drawn.get().expect("the field is drawn");
        assert!(
            clip.contains(&(field.origin - point(RING, RING)))
                && clip.contains(&(field.bottom_right() + point(RING, RING))),
            "the ring around {field:?} is cut at {clip:?}"
        );
    }
}

#[gpui_kit::test]
fn a_ring_at_the_edge_of_a_dialog_is_whole(cx: &mut TestAppContext) {
    let (first, last) = (Drawn::default(), Drawn::default());
    let fields = (first.clone(), last.clone());
    open(
        px(16.),
        move |dialog, _, cx| {
            let body = v_flex().child(field(&fields.0)).child(field(&fields.1));
            super::dialog(dialog, "Rename", body, cx).footer(div().h(px(32.)))
        },
        cx,
    );
    assert_rings_are_whole(&first, &last);
}

#[gpui_kit::test]
fn a_ring_at_the_edge_of_a_scrolled_form_is_whole(cx: &mut TestAppContext) {
    let (first, last) = (Drawn::default(), Drawn::default());
    let fields = (first.clone(), last.clone());
    open(
        px(16.),
        move |dialog, window, cx| {
            let fields = [&fields.0, &fields.1].map(|drawn| field(drawn).into_any_element());
            let form = super::form_body("form", fields, window);
            super::dialog(dialog, "New task", form, cx).footer(div().h(px(32.)))
        },
        cx,
    );
    assert_rings_are_whole(&first, &last);
}

#[gpui_kit::test]
fn the_room_for_a_ring_moves_nothing(cx: &mut TestAppContext) {
    const PARTS: [&str; 4] = ["dialog-0", "title", "body", "footer"];
    let part = |name: &'static str| {
        div()
            .debug_selector(move || name.into())
            .child(SharedString::from(name))
    };
    // The usual padding and one of a dialog's own, with a footer and without,
    // at the default text size and a larger one.
    let usual = AbsoluteLength::from(super::DIALOG_PADDING);
    for font_size in [px(16.), px(20.)] {
        for padding in [usual, rems(1.5).into()] {
            for footer in [true, false] {
                let finish = move |dialog: Dialog| {
                    if footer {
                        dialog.footer(part("footer"))
                    } else {
                        dialog
                    }
                };
                let bounds = |cx: &mut VisualTestContext| PARTS.map(|name| cx.debug_bounds(name));
                let kit = bounds(open(
                    font_size,
                    move |dialog, _, _| {
                        let dialog = dialog
                            .centered()
                            .w(px(super::DIALOG_WIDTH))
                            .p(padding)
                            .title(part("title"))
                            .child(part("body"));
                        finish(dialog)
                    },
                    cx,
                ));
                let tern = bounds(open(
                    font_size,
                    move |dialog, _, cx| {
                        let dialog = super::dialog(dialog, part("title"), part("body"), cx);
                        finish(if footer && padding == usual {
                            dialog
                        } else {
                            super::dialog_padding(dialog, padding, footer, cx)
                        })
                    },
                    cx,
                ));
                assert!(kit[..3].iter().all(Option::is_some), "the dialog is drawn");
                assert_eq!(
                    tern, kit,
                    "text at {font_size:?}, padding {padding:?}, footer {footer}"
                );
            }
        }
    }
}
