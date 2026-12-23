//! Drawing a part of a view larger or smaller than the rest.
//!
//! Text, icons and the kit's controls take their sizes from the window's text
//! size, one rem. Inside a [`zoomed`] element that is another one, so all of
//! them keep their proportions. Sizes in pixels stay as they are.

use gpui_kit::*;

/// `child`, with one rem as large as `rem_size` for all that is in it.
pub fn zoomed(rem_size: Pixels, child: impl IntoElement) -> Zoomed {
    Zoomed {
        rem_size,
        child: child.into_any_element(),
    }
}

/// What [`zoomed`] makes.
pub struct Zoomed {
    rem_size: Pixels,
    child: AnyElement,
}

impl Element for Zoomed {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let layout = window.with_rem_size(Some(self.rem_size), |window| {
            self.child.request_layout(window, cx)
        });
        (layout, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        window.with_rem_size(Some(self.rem_size), |window| {
            self.child.prepaint(window, cx);
        });
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut (),
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        window.with_rem_size(Some(self.rem_size), |window| {
            self.child.paint(window, cx);
        });
    }
}

#[cfg(test)]
mod tests {
    // Named, not globbed: a glob brings in the kit's `test` macro in place
    // of the built-in one its expansion uses.
    use gpui_kit::{
        Context, InteractiveElement as _, IntoElement, ParentElement as _, Render, Styled as _,
        TestAppContext, Window, div, px, size,
    };

    struct Boxes;

    impl Render for Boxes {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let of_a_size = |name: &'static str| div().size_4().debug_selector(move || name.into());
            div()
                .child(of_a_size("before"))
                .child(super::zoomed(px(4.), div().child(of_a_size("within"))))
                .child(of_a_size("after"))
        }
    }

    #[gpui_kit::test]
    fn only_what_is_in_it_is_drawn_at_another_size(cx: &mut TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, _| Boxes);
        cx.run_until_parked();
        let rem = cx.update(|window, _| window.rem_size());
        let mut size_of = |name| cx.debug_bounds(name).unwrap().size;
        assert_eq!(size_of("before"), size(rem, rem));
        assert_eq!(size_of("within"), size(px(4.), px(4.)));
        assert_eq!(size_of("after"), size(rem, rem));
    }
}
