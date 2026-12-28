//! The hidden child never takes Windows focus. Only events routed to the
//! page by GPUI reach its own WebView2 controller.
use std::cell::Cell;
use std::rc::{Rc, Weak};
use std::time::Instant;

use gpui_kit::*;
use serde_json::{Value, json};
use tern_preview::host::{Does, HostEvent, Keys, Pointer};
use tern_preview::wheel::{Swipe, WheelTo};

use super::{Surface, scripts};

fn keys(modifiers: Modifiers) -> Keys {
    Keys {
        alt: modifiers.alt,
        control: modifiers.control,
        shift: modifiers.shift,
        command: modifiers.platform,
    }
}

fn mask(keys: Keys) -> u8 {
    u8::from(keys.alt)
        | u8::from(keys.control) << 1
        | u8::from(keys.command) << 2
        | u8::from(keys.shift) << 3
}

impl Surface {
    fn dispatch(&self, method: &str, params: Value) {
        if let Some(page) = self.page().filter(|_| self.visible.get()) {
            scripts::call(&page, method, params, |_| {});
        }
    }

    fn local(&self, bounds: Bounds<Pixels>, position: Point<Pixels>) -> (f32, f32) {
        let at = position - bounds.origin;
        let zoom = self.scale.get() as f32;
        (f32::from(at.x) / zoom, f32::from(at.y) / zoom)
    }

    pub(in crate::host::windows) fn point(&self, pointer: Pointer) {
        let (kind, button) = match pointer.does {
            Does::Press => {
                self.pressed.set(true);
                ("mousePressed", "left")
            }
            Does::Release if self.pressed.replace(false) => ("mouseReleased", "left"),
            Does::Release => return,
            Does::Drag if self.pressed.get() => ("mouseMoved", "left"),
            Does::Drag => ("mouseMoved", "none"),
        };
        self.dispatch(
            "Input.dispatchMouseEvent",
            json!({
                "type": kind,
                "x": pointer.at.0,
                "y": pointer.at.1,
                "button": button,
                "buttons": u8::from(self.pressed.get()),
                "clickCount": pointer.clicks,
                "modifiers": mask(pointer.keys),
            }),
        );
    }

    pub(super) fn cancel_press(&self) {
        self.point(Pointer {
            does: Does::Release,
            at: (-1., -1.),
            clicks: 1,
            keys: Keys::default(),
        });
    }

    fn key(&self, stroke: &Keystroke, down: bool) -> bool {
        let modifiers = stroke.modifiers;
        if modifiers.platform || modifiers.alt || modifiers.control {
            return false;
        }
        let (key, vk, text) = match stroke.key.as_str() {
            "backspace" => ("Backspace", 8, ""),
            "tab" => ("Tab", 9, ""),
            "enter" => ("Enter", 13, "\r"),
            "escape" => ("Escape", 27, ""),
            "space" => (" ", 32, " "),
            "pageup" => ("PageUp", 33, ""),
            "pagedown" => ("PageDown", 34, ""),
            "end" => ("End", 35, ""),
            "home" => ("Home", 36, ""),
            "left" => ("ArrowLeft", 37, ""),
            "up" => ("ArrowUp", 38, ""),
            "right" => ("ArrowRight", 39, ""),
            "down" => ("ArrowDown", 40, ""),
            "delete" => ("Delete", 46, ""),
            _ => {
                let Some(text) = stroke.key_char.as_deref() else {
                    return false;
                };
                let vk = text
                    .chars()
                    .next()
                    .filter(char::is_ascii_alphanumeric)
                    .map_or(0, |c| c.to_ascii_uppercase() as u32);
                (text, vk, text)
            }
        };
        self.dispatch(
            "Input.dispatchKeyEvent",
            json!({
                "type": if down { "keyDown" } else { "keyUp" },
                "key": key,
                "windowsVirtualKeyCode": vk,
                "text": if down { text } else { "" },
                "modifiers": mask(keys(modifiers)),
            }),
        );
        true
    }
}

pub(super) fn element(
    surface: Weak<Surface>,
    focus: FocusHandle,
    bounds: Rc<Cell<Bounds<Pixels>>>,
) -> Div {
    let active = move || surface.upgrade().filter(|surface| surface.visible.get());
    let press = active.clone();
    let motion = active.clone();
    let leave = active.clone();
    let scroll = active.clone();
    let down = active.clone();
    let up = active.clone();
    let press_bounds = bounds.clone();
    let motion_bounds = bounds.clone();
    let scroll_bounds = bounds.clone();
    let release = move |event: &MouseUpEvent| {
        if let Some(surface) = active().filter(|s| s.pressed.get()) {
            surface.point(Pointer {
                does: Does::Release,
                at: surface.local(bounds.get(), event.position),
                clicks: event.click_count,
                keys: keys(event.modifiers),
            });
            true
        } else {
            false
        }
    };
    let outside = release.clone();
    div()
        .size_full()
        .track_focus(&focus)
        .on_mouse_down(MouseButton::Left, move |event, window, cx| {
            if let Some(surface) = press() {
                window.focus(&focus, cx);
                surface.point(Pointer {
                    does: Does::Press,
                    at: surface.local(press_bounds.get(), event.position),
                    clicks: event.click_count,
                    keys: keys(event.modifiers),
                });
                cx.stop_propagation();
            }
        })
        .on_mouse_up(MouseButton::Left, move |event, _, cx| {
            if release(event) {
                cx.stop_propagation();
            }
        })
        .on_mouse_up_out(MouseButton::Left, move |event, _, _| {
            outside(event);
        })
        .on_mouse_move(move |event, _, _| {
            if let Some(surface) = motion() {
                surface.point(Pointer {
                    does: Does::Drag,
                    at: surface.local(motion_bounds.get(), event.position),
                    clicks: 0,
                    keys: keys(event.modifiers),
                });
            }
        })
        .on_mouse_exit(move |event, _, _| {
            if let Some(surface) = leave() {
                surface.point(Pointer {
                    does: Does::Drag,
                    at: (-1., -1.),
                    clicks: 0,
                    keys: keys(event.modifiers),
                });
            }
        })
        .on_scroll(move |event, _, cx| {
            let Some(surface) = scroll() else { return };
            let delta = event.delta.pixel_delta(px(20.));
            let (dx, dy) = (f64::from(f32::from(delta.x)), f64::from(f32::from(delta.y)));
            let swipe = match event.touch_phase {
                TouchPhase::Started => Swipe::Starts,
                _ => Swipe::Unknown,
            };
            cx.stop_propagation();
            if let Some(wheel) = &*surface.wheel.borrow()
                && let WheelTo::Holder(by) = wheel.borrow_mut().route(dx, dy, swipe, Instant::now())
            {
                let _ = surface.events.send(HostEvent::Wheel(by as f32));
                return;
            }
            let (x, y) = surface.local(scroll_bounds.get(), event.position);
            surface.dispatch(
                "Input.dispatchMouseEvent",
                json!({
                    "type": "mouseWheel",
                    "x": x,
                    "y": y,
                    "deltaX": -dx,
                    "deltaY": -dy,
                    "modifiers": mask(keys(event.modifiers)),
                }),
            );
        })
        .on_key_down(move |event, _, cx| {
            if down().is_some_and(|s| s.key(&event.keystroke, true)) {
                cx.stop_propagation();
            }
        })
        .on_key_up(move |event, _, cx| {
            if up().is_some_and(|s| s.key(&event.keystroke, false)) {
                cx.stop_propagation();
            }
        })
}
