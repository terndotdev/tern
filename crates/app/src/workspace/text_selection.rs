//! The window's text selection, where the kit leaves gaps in it: a drag keeps
//! to the pane it starts in, and ends with the press that made it.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gpui_kit::base::{ElementExt as _, GlobalState, TextSelection, TextSelectionScopeId};
use gpui_kit::*;

#[cfg(test)]
mod tests;

/// A part of the window with text to select that shows beside another.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum TextPane {
    /// The conversation, or the page in its place.
    Main,
    /// The tool panel, or the inspector a page shows in its place.
    Tools,
}

/// Keeps a selection to the pane it starts in, however far the pointer goes.
///
/// The kit selects among the text in the window's active scope. On every
/// frame it makes the default scope active again, or the open dialog's, and
/// drops what is selected in any other, so a pane's own scope would not stay
/// active. Instead the pane pressed last has the default scope, and the text
/// of the other waits in a scope that is never active.
pub(super) struct TextPanes {
    active: Cell<TextPane>,
    waiting: TextSelectionScopeId,
    /// Where each pane was last drawn. One no longer drawn is never hovered.
    areas: RefCell<[Option<Hitbox>; 2]>,
    /// Whether a press waits for the panes to be drawn again.
    held: Cell<bool>,
}

impl Default for TextPanes {
    fn default() -> Self {
        Self {
            active: Cell::new(TextPane::Main),
            waiting: TextSelectionScopeId::new(),
            areas: RefCell::default(),
            held: Cell::default(),
        }
    }
}

impl TextPanes {
    /// `content` as what `pane` shows.
    pub(super) fn draw(self: &Rc<Self>, pane: TextPane, content: AnyElement) -> AnyElement {
        let scope = if pane == self.active.get() {
            TextSelectionScopeId::default()
        } else {
            self.waiting
        };
        let panes = self.clone();
        div()
            .size_full()
            .child(content)
            // Over the content, some of which hides what is under it from
            // the pointer.
            .on_prepaint(move |bounds, window, _| {
                let area = window.insert_hitbox(bounds, HitboxBehavior::Normal);
                panes.areas.borrow_mut()[pane as usize] = Some(area);
            })
            .text_selection_scope(scope)
            .into_any_element()
    }

    /// Hears the presses and releases of the left button before the window's
    /// content does. Add once at the window root.
    pub(super) fn listener(self: &Rc<Self>) -> impl IntoElement + use<> {
        let panes = self.clone();
        canvas(
            |_, _, _| {},
            move |_, (), window, _| {
                let released = panes.clone();
                window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
                        panes.press(event, window, cx);
                    }
                });
                window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
                        released.release(event, window, cx);
                    }
                });
            },
        )
        .absolute()
        .size_full()
    }

    /// Hands the selection to the pane under a press before the press reaches
    /// anything there. The text of a pane takes its scope as it is drawn, so
    /// a press on the waiting pane stops here, and the window gets it again,
    /// once, as soon as the panes are drawn with their new scopes.
    fn press(self: &Rc<Self>, event: &MouseDownEvent, window: &mut Window, cx: &mut App) {
        let hovered = [TextPane::Main, TextPane::Tools].into_iter().find(|pane| {
            let areas = self.areas.borrow();
            let area = areas[*pane as usize].as_ref();
            area.is_some_and(|area| area.is_hovered(window))
        });
        let Some(pane) = hovered.filter(|pane| *pane != self.active.get()) else {
            return;
        };
        cx.stop_propagation();
        self.held.set(true);
        let (panes, event) = (self.clone(), event.clone());
        window.defer(cx, move |window, cx| {
            // Also what a click with Shift would extend, which is in the
            // other pane.
            TextSelection::clear(window, cx);
            panes.active.set(pane);
            window.refresh();
            window.draw(cx).clear(cx);
            panes.held.set(false);
            window.dispatch_event(PlatformInput::MouseDown(event), cx);
        });
    }

    /// Ends the drag that selects text, whoever takes the release. The
    /// window's selection hears of it last, so a click that acts and stops the
    /// event there, as one on an answer's image does, would leave the drag
    /// going with no button held: the next scroll would select what moves
    /// under the pointer.
    fn release(&self, event: &MouseUpEvent, window: &mut Window, cx: &mut App) {
        if self.held.get() {
            // Sent right after its press, it follows the press again.
            cx.stop_propagation();
            let event = event.clone();
            window.defer(cx, |window, cx| {
                window.dispatch_event(PlatformInput::MouseUp(event), cx);
            });
            return;
        }
        // Once every listener has had the release, as the selection ends when
        // nothing stops it.
        window.defer(cx, TextSelection::end);
    }
}

/// Keeps a drag from `pane`, which has no text of the window's selection,
/// from selecting what is beside it.
pub(super) fn without_text(pane: Div) -> Div {
    pane.on_mouse_down(MouseButton::Left, |_, _, cx| {
        GlobalState::suppress_text_selection(cx);
    })
}
