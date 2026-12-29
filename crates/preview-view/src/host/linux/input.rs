//! Input from the GPUI tab stays on its private GTK seat. Wayland event
//! coordinates are logical, independently of GPUI's render scale.

use std::cell::Cell;
use std::rc::{Rc, Weak};
use std::time::Instant;

use gpui_kit::*;
use gtk::gdk::{Key, ModifierType};
use gtk::prelude::*;
use smithay::backend::input::{ButtonState, KeyState};
use smithay::input::keyboard::xkb;
use tern_preview::host::{Does, HostEvent, Pointer};
use tern_preview::wheel::{Swipe, WheelTo};
use webkit6::prelude::WebViewExt as _;

use super::clipboard;
use super::display::{Command, Scroll};
use super::page::Surface;

pub(super) fn element(
    surface: Weak<Surface>,
    focus: FocusHandle,
    bounds: Rc<Cell<Bounds<Pixels>>>,
) -> Div {
    let press = surface.clone();
    let motion = surface.clone();
    let scroll = surface.clone();
    let leave = surface.clone();
    let keys = surface.clone();
    let modifiers = surface.clone();
    let press_bounds = bounds.clone();
    let motion_bounds = bounds.clone();
    let leave_bounds = bounds.clone();
    let outside_bounds = bounds.clone();

    let mut page = div()
        .size_full()
        .key_context(crate::panel::PAGE_CONTEXT)
        .track_focus(&focus)
        .on_any_mouse_down(move |event, window, cx| {
            let Some(surface) = press.upgrade().filter(|surface| surface.visible()) else {
                return;
            };
            surface.menu.press(event, &focus);
            window.focus(&focus, cx);
            surface.focus(true);
            surface.pressed_button.set(Some(event.button));
            pointer(
                &surface,
                press_bounds.get(),
                event.position,
                event.modifiers,
                true,
                Some((button_code(event.button), ButtonState::Pressed)),
                None,
            );
            cx.stop_propagation();
        })
        .on_mouse_move(move |event, _, _| {
            if let Some(surface) = motion.upgrade().filter(|surface| surface.visible()) {
                pointer(
                    &surface,
                    motion_bounds.get(),
                    event.position,
                    event.modifiers,
                    true,
                    None,
                    None,
                );
            }
        })
        .on_mouse_exit(move |event, _, _| {
            if let Some(surface) = leave.upgrade().filter(|surface| surface.visible()) {
                pointer(
                    &surface,
                    leave_bounds.get(),
                    event.position,
                    event.modifiers,
                    false,
                    None,
                    None,
                );
            }
        })
        .on_scroll(move |event, _, cx| {
            if let Some(surface) = scroll.upgrade().filter(|surface| surface.visible()) {
                let delta = event.delta.pixel_delta(px(20.));
                // GPUI's Linux backends tell no swipe's start, so a swipe
                // there ends where the wheel keeps still.
                let swipe = match event.touch_phase {
                    TouchPhase::Started => Swipe::Starts,
                    _ => Swipe::Unknown,
                };
                if let Some((wheel, events)) = &*surface.wheel.borrow() {
                    let (x, y) = (f32::from(delta.x), f32::from(delta.y));
                    let to = wheel
                        .borrow_mut()
                        .route(x.into(), y.into(), swipe, Instant::now());
                    if let WheelTo::Holder(by) = to {
                        let _ = events.send(HostEvent::Wheel(by as f32));
                        cx.stop_propagation();
                        return;
                    }
                }
                let scroll = match event.delta {
                    ScrollDelta::Pixels(delta) => Scroll::Pixels(
                        -f64::from(f32::from(delta.x)),
                        -f64::from(f32::from(delta.y)),
                    ),
                    ScrollDelta::Lines(delta) => {
                        Scroll::Lines(-f64::from(delta.x), -f64::from(delta.y))
                    }
                };
                pointer(
                    &surface,
                    bounds.get(),
                    event.position,
                    event.modifiers,
                    true,
                    None,
                    Some(scroll),
                );
                cx.stop_propagation();
            }
        })
        .on_key_down(move |event, _, cx| {
            if let Some(surface) = keys.upgrade().filter(|surface| surface.visible()) {
                surface.focus(true);
                if let Some(zoom) = surface
                    .zoom
                    .as_ref()
                    .filter(|_| reset_zoom(&event.keystroke))
                {
                    surface.view.set_zoom_level(zoom.reset());
                } else if !surface.options.handle_key(&event.keystroke.key) {
                    key(&surface, &event.keystroke, KeyState::Pressed);
                }
                cx.stop_propagation();
            }
        })
        .on_modifiers_changed(move |event, _, _| {
            if let Some(surface) = modifiers.upgrade().filter(|surface| surface.focused()) {
                surface.display.send(Command::Modifiers(event.modifiers));
            }
        });

    page = clipboard::bind(page, surface.clone());
    let keys_up = surface.clone();
    page = page.on_key_up(move |event, _, _| {
        if let Some(surface) = keys_up.upgrade().filter(|surface| surface.focused())
            && (surface.zoom.is_none() || !reset_zoom(&event.keystroke))
        {
            key(&surface, &event.keystroke, KeyState::Released);
        }
    });
    for button in MouseButton::all() {
        let inside = surface.clone();
        let outside = surface.clone();
        let inside_bounds = outside_bounds.clone();
        let outside_bounds = outside_bounds.clone();
        page = page
            .on_mouse_up(button, move |event, _, cx| {
                if mouse_up(&inside, inside_bounds.get(), event) {
                    cx.stop_propagation();
                }
            })
            .on_mouse_up_out(button, move |event, _, _| {
                mouse_up(&outside, outside_bounds.get(), event);
            });
    }
    page
}

fn reset_zoom(key: &Keystroke) -> bool {
    key.key == "0"
        && tern_ui::shortcut::primary_only(key.modifiers)
        && !key.modifiers.alt
        && !key.modifiers.shift
}

/// Div::on_pinch ignores the pointer after a keypress, even Escape to
/// dismiss a menu. Hit-test the gesture itself, respecting overlays.
pub(super) fn pinch(surface: Weak<Surface>, hitbox: Hitbox, window: &mut Window) {
    window.on_mouse_event(move |event: &PinchEvent, phase, window, cx| {
        if phase.bubble()
            && hitbox.is_hovered_at(event.position, window)
            && let Some(surface) = surface.upgrade().filter(|surface| surface.visible())
            && let Some(zoom) = &surface.zoom
        {
            if let Some(level) = zoom.pinch(event.phase, event.delta) {
                surface.view.set_zoom_level(level);
            }
            cx.stop_propagation();
        }
    });
}

fn location(
    view: &webkit6::WebView,
    bounds: Bounds<Pixels>,
    position: Point<Pixels>,
) -> (f64, f64) {
    let local = position - bounds.origin;
    let scale = |coord: Pixels, dimension: Pixels, available: i32| {
        f64::from(f32::from(coord)) * f64::from(available)
            / f64::from(f32::from(dimension).max(1.0))
    };
    (
        scale(local.x, bounds.size.width, view.width()),
        scale(local.y, bounds.size.height, view.height()),
    )
}

fn mouse_up(surface: &Weak<Surface>, bounds: Bounds<Pixels>, event: &MouseUpEvent) -> bool {
    let Some(surface) = surface.upgrade().filter(|surface| surface.visible()) else {
        return false;
    };
    if surface.pressed_button.get() != Some(event.button) {
        return false;
    }
    surface.pressed_button.set(None);
    pointer(
        &surface,
        bounds,
        event.position,
        event.modifiers,
        bounds.contains(&event.position),
        Some((button_code(event.button), ButtonState::Released)),
        None,
    );
    true
}

/// Goes on telling the page where the pointer is while a button pressed on it
/// is down, wherever the pointer goes, as a browser does: GPUI tells an element
/// of the pointer only while it is over it.
pub(super) fn follow_drag(surface: Weak<Surface>, bounds: Bounds<Pixels>, window: &mut Window) {
    window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, _| {
        if phase != DispatchPhase::Capture || bounds.contains(&event.position) {
            return;
        }
        if let Some(surface) = surface
            .upgrade()
            .filter(|surface| surface.visible() && surface.pressed_button.get().is_some())
        {
            // The seat keeps the page its pointer until the button is let go.
            pointer(
                &surface,
                bounds,
                event.position,
                event.modifiers,
                false,
                None,
                None,
            );
        }
    });
}

/// Does in the page what `pointer` says the left button did over it.
pub(super) fn point(surface: &Rc<Surface>, pointer: Pointer) {
    if !surface.visible() {
        return;
    }
    let left = button_code(MouseButton::Left);
    let button = match pointer.does {
        Does::Press => {
            surface.focus(true);
            surface.pressed_button.set(Some(MouseButton::Left));
            Some((left, ButtonState::Pressed))
        }
        Does::Drag => None,
        // The page heard of it already.
        Does::Release if surface.pressed_button.get() != Some(MouseButton::Left) => return,
        Does::Release => {
            surface.pressed_button.set(None);
            Some((left, ButtonState::Released))
        }
    };
    if button.is_some() {
        surface.presses.press();
    }
    let zoom = surface.view.zoom_level();
    let keys = pointer.keys;
    surface.display.send(Command::Pointer {
        point: (
            f64::from(pointer.at.0) * zoom,
            f64::from(pointer.at.1) * zoom,
        ),
        inside: true,
        modifiers: Modifiers {
            control: keys.control,
            alt: keys.alt,
            shift: keys.shift,
            platform: keys.command,
            function: false,
        },
        button,
        scroll: None,
    });
}

fn pointer(
    surface: &Surface,
    bounds: Bounds<Pixels>,
    position: Point<Pixels>,
    modifiers: Modifiers,
    inside: bool,
    button: Option<(u32, ButtonState)>,
    scroll: Option<Scroll>,
) {
    if button.is_some() {
        surface.presses.press();
    }
    surface.display.send(Command::Pointer {
        point: location(&surface.view, bounds, position),
        inside,
        modifiers,
        button,
        scroll,
    });
}

fn button_code(button: MouseButton) -> u32 {
    match button {
        MouseButton::Left => 0x110,
        MouseButton::Right => 0x111,
        MouseButton::Middle => 0x112,
        MouseButton::Navigate(NavigationDirection::Back) => 0x116,
        MouseButton::Navigate(NavigationDirection::Forward) => 0x115,
    }
}

// Shift+Delete reaches GTK directly, bypassing the panel's Cut action.
fn cut_key(key: &Keystroke) -> bool {
    let modifiers = key.modifiers;
    !modifiers.alt
        && !modifiers.platform
        && ((key.key == "delete" && modifiers.shift && !modifiers.control)
            || (key.key == "x" && modifiers.control && !modifiers.shift))
}

fn key(surface: &Surface, keystroke: &Keystroke, state: KeyState) {
    surface.presses.press();
    if surface.clipboard.is_some() && cut_key(keystroke) {
        return;
    }
    let keyval = match keystroke.key.as_str() {
        "backspace" => Key::BackSpace,
        "delete" => Key::Delete,
        "enter" => Key::Return,
        "escape" => Key::Escape,
        "tab" => Key::Tab,
        "space" => Key::space,
        "left" => Key::Left,
        "right" => Key::Right,
        "up" => Key::Up,
        "down" => Key::Down,
        "pageup" => Key::Page_Up,
        "pagedown" => Key::Page_Down,
        "home" => Key::Home,
        "end" => Key::End,
        name => {
            let mut chars = name.chars();
            match (chars.next(), chars.next()) {
                (Some(ch), None) => {
                    let name = xkb::keysym_get_name(xkb::utf32_to_keysym(u32::from(ch)));
                    Key::from_name(name).unwrap_or(Key::VoidSymbol)
                }
                _ => Key::from_name(name).unwrap_or(Key::VoidSymbol),
            }
        }
    };
    let display = &surface.display.gtk;
    let keys = display.map_keyval(keyval);
    let modifiers = keystroke.modifiers;
    if let Some(text) = keystroke.key_char.as_deref()
        && !modifiers.control
        && !modifiers.platform
        && !modifiers.alt
    {
        let mask = if modifiers.shift {
            ModifierType::SHIFT_MASK
        } else {
            ModifierType::empty()
        };
        let native_text = keys.as_ref().and_then(|keys| {
            display
                .translate_key(keys.first()?.keycode(), mask, 0)?
                .0
                .to_unicode()
        });
        if !native_text.is_some_and(|ch| text.starts_with(ch) && text.len() == ch.len_utf8()) {
            if state == KeyState::Pressed
                && let Some(context) = surface.view.input_method_context()
            {
                context.emit_by_name::<()>("committed", &[&text]);
            }
            return;
        }
    }
    if let Some(code) = keys.and_then(|keys| keys.first().map(|key| key.keycode())) {
        surface.display.send(Command::Key(code, state, modifiers));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn only_cut_shortcuts_are_blocked_on_the_private_wayland_seat() {
        for key in ["ctrl-x", "shift-delete"] {
            assert!(cut_key(&Keystroke::parse(key).unwrap()));
        }
        for key in [
            "x",
            "shift-x",
            "delete",
            "ctrl-delete",
            "ctrl-c",
            "ctrl-v",
            "ctrl-shift-x",
        ] {
            assert!(!cut_key(&Keystroke::parse(key).unwrap()));
        }
    }
}
