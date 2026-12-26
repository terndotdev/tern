//! A tooltip that keeps up with the element it is on.
//!
//! GPUI builds a tooltip's view once, as it opens, so the text put in it with
//! `tooltip` stays as it was then while the row under it goes on changing.

use std::cell::OnceCell;
use std::rc::Rc;

use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::*;

/// Draws what a tooltip says.
type Content = Rc<dyn Fn(&mut Window, &mut App) -> AnyElement>;

/// Tooltips for text that can change while the pointer rests on the element,
/// such as a running action's output. A text that never changes under one
/// element id, such as what a button does, needs only GPUI's `tooltip`.
pub trait LiveTooltip: StatefulInteractiveElement + ParentElement + Sized {
    /// A tooltip that says `text`, and the text of each later frame while it
    /// is open.
    fn live_tooltip(self, text: impl Into<SharedString>) -> Self {
        let text = text.into();
        self.live_tooltip_element(move |_, _| {
            div()
                .debug_selector(|| text.to_string())
                .child(text.clone())
        })
    }

    /// [`Self::live_tooltip`], for more than a line of text.
    fn live_tooltip_element<E: IntoElement>(
        self,
        content: impl Fn(&mut Window, &mut App) -> E + 'static,
    ) -> Self {
        self.live_tooltip_if(|| true, content)
    }

    /// [`Self::live_tooltip_element`], which opens only where there is a `need`
    /// for it once the pointer rests on the element.
    fn live_tooltip_if<E: IntoElement>(
        self,
        need: impl Fn() -> bool + 'static,
        content: impl Fn(&mut Window, &mut App) -> E + 'static,
    ) -> Self {
        let latest = Rc::new(OnceCell::new());
        let keep = KeepContent {
            content: Rc::new(move |window, cx| content(window, cx).into_any_element()),
            latest: latest.clone(),
        };
        self.child(keep).tooltip(move |window, cx| {
            if !need() {
                // GPUI takes no answer that there is none.
                return cx.new(|_| EmptyView).into();
            }
            let latest = latest.clone();
            Tooltip::element(move |window, cx| {
                // Set since the element was laid out, before the pointer
                // could reach it.
                let content = latest.get().map(|latest| latest.read(cx).clone());
                div().children(content.map(|content| content(window, cx)))
            })
            .build(window, cx)
        })
    }
}

impl<E: StatefulInteractiveElement + ParentElement> LiveTooltip for E {}

/// Keeps what the tooltip says from one frame to the next, and draws nothing.
/// As a child of the tooltip's element it keeps it under that element's id, so
/// rows that name their parts alike do not share a text.
#[derive(IntoElement)]
struct KeepContent {
    content: Content,
    /// Where the tooltip of this frame's element finds what is kept.
    latest: Rc<OnceCell<Entity<Content>>>,
}

impl RenderOnce for KeepContent {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let kept = window.use_state(cx, |_, _| self.content.clone());
        // An open tooltip draws after its element in every frame, so it reads
        // this without being told of it.
        kept.update(cx, |kept, _| *kept = self.content);
        self.latest.get_or_init(|| kept);
        Empty
    }
}

#[cfg(test)]
mod tests;
