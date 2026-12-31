//! A tooltip that keeps up with the element it is on.
//!
//! GPUI builds a tooltip's view once, as it opens, so the text put in it with
//! `tooltip` stays as it was then while the row under it goes on changing. And
//! whether it stays goes by the element's bounds alone, so it would show over
//! what opens on top of the element, such as the image viewer or a dialog.

use std::cell::OnceCell;
use std::rc::Rc;

use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::*;

/// Draws what a tooltip says.
type Content = Rc<dyn Fn(&mut Window, &mut App) -> AnyElement>;

/// The tooltips of every element but the kit's `Button`, which has its own. They
/// say what the element does now, such as a running action's output, and show
/// only while nothing covers the element under the pointer.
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
        let kept = Rc::new(OnceCell::new());
        let keep = Keep {
            content: Rc::new(move |window, cx| content(window, cx).into_any_element()),
            kept: kept.clone(),
        };
        self.child(keep).tooltip(move |window, cx| {
            // Set since the element was laid out, before the pointer could
            // reach it.
            let Some(kept) = kept.get().filter(|_| need()).cloned() else {
                // GPUI takes no answer that there is none.
                return cx.new(|_| EmptyView).into();
            };
            let latest = kept.clone();
            let tooltip = Tooltip::element(move |window, cx| {
                let content = latest.read(cx).content.clone();
                content(window, cx)
            })
            .build(window, cx);
            cx.new(|_| LiveTooltipView { tooltip, kept }).into()
        })
    }
}

impl<E: StatefulInteractiveElement + ParentElement> LiveTooltip for E {}

/// What an open tooltip needs of its element's last frame.
struct Kept {
    content: Content,
    /// Over the element, for whether the pointer reaches it.
    hitbox: Option<HitboxId>,
}

/// Keeps what the tooltip says and where its element is from one frame to the
/// next, and draws nothing. As a child of the tooltip's element it keeps them
/// under that element's id, so rows that name their parts alike do not share a
/// text.
#[derive(IntoElement)]
struct Keep {
    content: Content,
    /// Where the tooltip of this frame's element finds what is kept.
    kept: Rc<OnceCell<Entity<Kept>>>,
}

impl RenderOnce for Keep {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let kept = window.use_state(cx, |_, _| Kept {
            content: self.content.clone(),
            hitbox: None,
        });
        // An open tooltip draws after its element in every frame, so it reads
        // this without being told of it.
        kept.update(cx, |kept, _| kept.content = self.content);
        self.kept.get_or_init(|| kept.clone());
        canvas(
            move |bounds, window, cx| {
                let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
                kept.update(cx, |kept, _| kept.hitbox = Some(hitbox.id));
            },
            |_, _, _, _| {},
        )
        .absolute()
        // Over the element's border too, where the pointer can rest as well.
        .inset(px(-1.))
    }
}

/// An open tooltip, which shows while the pointer reaches its element.
struct LiveTooltipView {
    tooltip: AnyView,
    kept: Entity<Kept>,
}

impl Render for LiveTooltipView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        WhileReached {
            tooltip: self.tooltip.clone().into_any_element(),
            kept: self.kept.clone(),
        }
    }
}

/// Paints the tooltip only while the pointer reaches its element. Only painting
/// can tell: GPUI knows what covers what once the whole frame is laid out, so
/// this hides the tooltip in the very frame that covers the element.
struct WhileReached {
    tooltip: AnyElement,
    kept: Entity<Kept>,
}

impl Element for WhileReached {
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
        (self.tooltip.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.tooltip.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let hitbox = self.kept.read(cx).hitbox;
        if hitbox.is_some_and(|hitbox| hitbox.is_hovered(window)) {
            self.tooltip.paint(window, cx);
        }
    }
}

#[cfg(test)]
mod tests;
