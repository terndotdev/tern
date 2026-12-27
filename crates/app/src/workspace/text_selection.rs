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
    /// Where each pane is on the frame drawn last, if it is.
    areas: RefCell<[Option<Area>; 2]>,
    /// Whether a frame is drawn to tell what a press is on.
    asks: Cell<bool>,
    /// Whether a press waits for the panes to be drawn again.
    held: Cell<bool>,
    /// Whether the window gets a press again that waited.
    again: Cell<bool>,
}

struct Area {
    bounds: Bounds<Pixels>,
    /// Over all the pane shows, and under what shows over the pane, as a dialog
    /// does. Only on a frame that asks: AppKit gives a web view the pointer
    /// only while nothing at all of the window's is over it.
    over: Option<Hitbox>,
}

impl Default for TextPanes {
    fn default() -> Self {
        Self {
            active: Cell::new(TextPane::Main),
            waiting: TextSelectionScopeId::new(),
            areas: RefCell::default(),
            asks: Cell::default(),
            held: Cell::default(),
            again: Cell::default(),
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
                let over = (panes.asks.get())
                    .then(|| window.insert_hitbox(bounds, HitboxBehavior::Normal));
                panes.areas.borrow_mut()[pane as usize] = Some(Area { bounds, over });
            })
            .text_selection_scope(scope)
            .into_any_element()
    }

    /// Hears the presses and releases of the left button before the window's
    /// content does. Add once at the window root, ahead of the panes.
    pub(super) fn listener(self: &Rc<Self>) -> impl IntoElement + use<> {
        let (panes, last) = (self.clone(), self.clone());
        canvas(
            move |_, _, _| *last.areas.borrow_mut() = Default::default(),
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
        if self.again.get() {
            return;
        }
        // A maximized panel has the conversation's place too, over it.
        let under = [TextPane::Tools, TextPane::Main].into_iter().find(|pane| {
            let areas = self.areas.borrow();
            let area = areas[*pane as usize].as_ref();
            area.is_some_and(|area| area.bounds.contains(&event.position))
        });
        let Some(pane) = under.filter(|pane| *pane != self.active.get()) else {
            return;
        };
        cx.stop_propagation();
        self.held.set(true);
        let (panes, event) = (self.clone(), event.clone());
        window.defer(cx, move |window, cx| {
            let draw = |window: &mut Window, cx: &mut App| {
                window.refresh();
                window.draw(cx).clear(cx);
            };
            // The first of the two frames tells whose the press is. The second
            // has nothing over the panes again, as the web views need.
            panes.asks.set(true);
            draw(window, cx);
            panes.asks.set(false);
            if panes.is_on(pane, window) {
                // Also what a click with Shift would extend, which is in the
                // other pane.
                TextSelection::clear(window, cx);
                panes.active.set(pane);
            }
            draw(window, cx);
            panes.held.set(false);
            panes.again.set(true);
            window.dispatch_event(PlatformInput::MouseDown(event), cx);
            panes.again.set(false);
        });
    }

    /// Whether the pointer is on what `pane` shows, on a frame that asks.
    fn is_on(&self, pane: TextPane, window: &Window) -> bool {
        let areas = self.areas.borrow();
        let over = areas[pane as usize]
            .as_ref()
            .and_then(|area| area.over.as_ref());
        over.is_some_and(|over| over.is_hovered(window))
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
