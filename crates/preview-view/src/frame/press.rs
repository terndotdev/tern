//! A press on a page that does not show yet: on its picture, or while its web
//! view loads it. The window takes the press, and the page would never know of
//! it. So the frame keeps it, with the drag that follows, and gives them to the
//! page once it shows and its scripts run. The window goes on taking a drag it
//! took the press of, so the frame hands the page the rest of it too.

use std::time::{Duration, Instant};

use gpui_kit::*;
use tern_preview::host::{Does, Keys, Pointer};

use super::{PageFrame, State};

#[cfg(test)]
mod tests;

/// How long a press waits for the page. One the page took longer to come to
/// would land on it out of nowhere.
const WAITS: Duration = Duration::from_secs(3);

pub(super) struct Press {
    since: Instant,
    /// What the page has yet to see, until it is given it.
    waiting: Option<Vec<Pointer>>,
    /// Whether the button is still down.
    held: bool,
    /// How many clicks in a row it makes.
    clicks: usize,
    /// What had the keys once the button was down. The page takes them, as from
    /// any press, unless the reader gave them to something else since.
    focused: Option<FocusHandle>,
}

impl PageFrame {
    /// Takes the press `event` of the left button for the page, `at` from the
    /// top left of its place.
    pub fn press(
        &mut self,
        at: Point<Pixels>,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let now = cx.background_executor().now();
        let press = self.press.get_or_insert_with(|| Press {
            since: now,
            waiting: Some(Vec::new()),
            held: true,
            clicks: 1,
            focused: None,
        });
        (press.held, press.clicks) = (true, event.click_count);
        self.point(Does::Press, at, event.modifiers);
        // The press goes on to what the page is in, which may take the keys.
        cx.defer_in(window, |this, window, cx| {
            if let Some(press) = &mut this.press {
                press.focused = window.focused(cx);
            }
        });
        cx.notify();
    }

    /// Whether the reader holds the button on the page, from a press the frame
    /// took for it.
    pub fn is_pressed(&self) -> bool {
        self.press.as_ref().is_some_and(|press| press.held)
    }

    fn point(&mut self, does: Does, at: Point<Pixels>, held: Modifiers) {
        let Some(press) = &mut self.press else {
            return;
        };
        let pointer = Pointer {
            does,
            at: (f32::from(at.x) / self.zoom, f32::from(at.y) / self.zoom),
            clicks: press.clicks,
            keys: Keys {
                shift: held.shift,
                control: held.control,
                alt: held.alt,
                command: held.platform,
            },
        };
        match &mut press.waiting {
            Some(waiting) => waiting.push(pointer),
            None => self.view.borrow_mut().point(pointer),
        }
    }

    /// Follows the drag of a press the frame took, wherever the pointer goes,
    /// until the button is let go.
    pub(super) fn follow_press(this: &WeakEntity<Self>, window: &mut Window) {
        let (drags, ends) = (this.clone(), this.clone());
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
            if phase != DispatchPhase::Capture {
                return;
            }
            // The frame outlives what it draws.
            let _ = drags.update(cx, |this, cx| {
                let does = match event.pressed_button {
                    Some(MouseButton::Left) => Does::Drag,
                    // The button was let go where the window did not hear it.
                    _ => Does::Release,
                };
                this.press_went(does, event.position, event.modifiers, cx);
            });
        });
        window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
            if phase != DispatchPhase::Capture || event.button != MouseButton::Left {
                return;
            }
            let _ = ends.update(cx, |this, cx| {
                this.press_went(Does::Release, event.position, event.modifiers, cx);
            });
        });
    }

    fn press_went(
        &mut self,
        does: Does,
        position: Point<Pixels>,
        keys: Modifiers,
        cx: &mut Context<Self>,
    ) {
        let (true, Some(placed)) = (self.is_pressed(), self.placed) else {
            return;
        };
        self.point(does, position - placed.origin, keys);
        if does != Does::Release {
            return;
        }
        if let Some(press) = &mut self.press {
            press.held = false;
            if press.waiting.is_none() {
                self.press = None;
            }
        }
        cx.notify();
    }

    /// Gives the page the press it did not see, once it shows and hears it.
    pub(super) fn hand_press(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.state, State::Shown) || !self.ready {
            return;
        }
        let Some(press) = &mut self.press else {
            return;
        };
        let Some(waiting) = press.waiting.take() else {
            return;
        };
        let waited = cx.background_executor().now() - press.since;
        let (held, late) = (press.held, waited > WAITS);
        let focuses = press.focused == window.focused(cx);
        if late || !held {
            self.press = None;
        }
        if late {
            return;
        }
        if focuses {
            self.focus_page(window, cx);
        }
        for pointer in waiting {
            self.view.borrow_mut().point(pointer);
        }
    }

    fn focus_page(&self, window: &mut Window, cx: &mut Context<Self>) {
        #[cfg(any(target_os = "linux", windows))]
        if let Some((_, focus, ..)) = &self.raster {
            focus.focus(window, cx);
        }
        if let Some(page) = &self.page {
            page.focus_handle(cx).focus(window, cx);
        }
    }
}
