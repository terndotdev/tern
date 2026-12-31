//! The code of a block, laid out by its text view only as it is placed.
//!
//! A text view shapes every line of its code to tell how tall it is, a piece for
//! each color. A list asks that of a row that is not in view yet, so an answer
//! with much code held up the frame it was measured in (#1737). The code is as
//! tall without its colors, which [`LongTextView`] tells from the widths of its
//! letters, so its text view is made once the block has its place. In a row that
//! is laid out ahead, the blocks then go one after the other.

use gpui_kit::component::text::TextView;
use gpui_kit::component::{ActiveTheme as _, StyledExt as _};
use gpui_kit::*;

use super::kept::{Kept, LaidOut};
use crate::long_text::LongTextView;
use crate::scroller::ahead;

/// The text `view` of a block's code, in the style of its text and the room
/// around it that `style` gives.
pub(super) struct Body {
    kept: Kept,
    view: Option<TextView>,
    style: StyleRefinement,
}

impl Body {
    pub(super) fn new(kept: Kept, view: TextView, style: StyleRefinement) -> Self {
        Self {
            kept,
            view: Some(view),
            style,
        }
    }
}

impl Element for Body {
    type RequestLayoutState = AnyElement;
    /// The text view, unless its turn is still to come.
    type PrepaintState = Option<AnyElement>;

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
    ) -> (LayoutId, AnyElement) {
        // As the text view has the code, but for its colors.
        let mut plain = div()
            .w_full()
            .min_w_0()
            .font_family(cx.theme().mono_font_family.clone())
            .refine_style(&self.style)
            .child(LongTextView::new(self.kept.code.clone()))
            .into_any_element();
        (plain.request_layout(window, cx), plain)
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut AnyElement,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        let laid_out = &self.kept.laid_out;
        // It keeps what it laid out, so once is enough out of sight.
        if ahead::is_placing(cx) && laid_out.get().width == Some(bounds.size.width) {
            return None;
        }
        if !ahead::has_room(self.kept.code.as_str().len(), cx) {
            return None;
        }
        let mut view = self.view.take()?.into_any_element();
        let space = size(bounds.size.width.into(), AvailableSpace::MinContent);
        let height = view.layout_as_root(space, window, cx).height;
        // Colors part the letters a font would join, or move closer, so in
        // some fonts a line can wrap elsewhere without them. The text view has
        // the say from the next frame on.
        let uneven = (height - bounds.size.height).abs() >= px(1.);
        if uneven && !self.kept.is_read(cx) {
            // It draws the window again once it has read the code.
            ahead::await_text(cx);
        } else {
            if uneven {
                ahead::height_changed(cx);
                window.request_animation_frame();
            }
            let width = Some(bounds.size.width);
            laid_out.set(LaidOut { width, uneven });
        }
        view.prepaint_at(bounds.origin, window, cx);
        Some(view)
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut AnyElement,
        view: &mut Option<AnyElement>,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(view) = view {
            view.paint(window, cx);
        }
    }
}

#[cfg(test)]
mod tests;
