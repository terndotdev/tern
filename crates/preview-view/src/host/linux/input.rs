//! Translates input delivered to the GPUI page rectangle into GDK events for
//! its offscreen widget. GTK and the compositor never see a synthetic input
//! event for any other window.

#![allow(unsafe_code)]

use std::cell::Cell;
use std::rc::{Rc, Weak};

use gpui_kit::*;
use gtk::gdk::{self, Event, EventType, ModifierType, ffi as gdk_ffi};
use gtk::glib::{self, translate::*};
use gtk::prelude::*;
use webkit2gtk::WebView;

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
            window.focus(&focus, cx);
            surface.focus(true);
            surface.pressed_button.set(Some(event.button));
            let point = location(&surface.view, press_bounds.get(), event.position);
            button(
                &surface.view,
                point,
                event.button,
                event.modifiers,
                EventType::ButtonPress,
            );
            let additional_press = match event.click_count {
                2 => Some(EventType::DoubleButtonPress),
                3 => Some(EventType::TripleButtonPress),
                _ => None,
            };
            if let Some(kind) = additional_press {
                button(&surface.view, point, event.button, event.modifiers, kind);
            }
            cx.stop_propagation();
        })
        .on_mouse_move(move |event, _, _| {
            if let Some(surface) = motion.upgrade().filter(|surface| surface.visible()) {
                let pos = location(&surface.view, motion_bounds.get(), event.position);
                pointer(&surface.view, pos, event.modifiers, event.pressed_button);
            }
        })
        .on_mouse_exit(move |event, _, _| {
            if let Some(surface) = leave.upgrade().filter(|surface| surface.visible()) {
                let pos = location(&surface.view, leave_bounds.get(), event.position);
                pointer_left(&surface.view, pos, event.modifiers, event.pressed_button);
            }
        })
        .on_scroll(move |event, _, cx| {
            if let Some(surface) = scroll.upgrade().filter(|surface| surface.visible()) {
                let pos = location(&surface.view, bounds.get(), event.position);
                wheel(&surface.view, pos, event);
                cx.stop_propagation();
            }
        })
        .on_key_down(move |event, _, cx| {
            if let Some(surface) = keys.upgrade().filter(|surface| surface.visible()) {
                surface.focus(true);
                key(&surface.view, &event.keystroke, EventType::KeyPress);
                cx.stop_propagation();
            }
        });

    let keys_up = surface.clone();
    page = page.on_key_up(move |event, _, _| {
        if let Some(surface) = keys_up.upgrade().filter(|surface| surface.visible()) {
            key(&surface.view, &event.keystroke, EventType::KeyRelease);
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

fn location(view: &WebView, bounds: Bounds<Pixels>, position: Point<Pixels>) -> (f64, f64) {
    let local = position - bounds.origin;
    let scale = |coord: Pixels, dimension: Pixels, available: i32| {
        f64::from(f32::from(coord)) * f64::from(available)
            / f64::from(f32::from(dimension).max(1.0))
    };
    (
        scale(local.x, bounds.size.width, view.allocated_width()),
        scale(local.y, bounds.size.height, view.allocated_height()),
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
    button(
        &surface.view,
        location(&surface.view, bounds, event.position),
        event.button,
        event.modifiers,
        EventType::ButtonRelease,
    );
    true
}

fn modifiers(modifiers: Modifiers, button: Option<MouseButton>) -> u32 {
    let mut flags = ModifierType::empty();
    flags.set(ModifierType::SHIFT_MASK, modifiers.shift);
    flags.set(ModifierType::CONTROL_MASK, modifiers.control);
    flags.set(ModifierType::MOD1_MASK, modifiers.alt);
    flags.set(ModifierType::SUPER_MASK, modifiers.platform);
    flags.set(
        ModifierType::BUTTON1_MASK,
        button == Some(MouseButton::Left),
    );
    flags.set(
        ModifierType::BUTTON2_MASK,
        button == Some(MouseButton::Middle),
    );
    flags.set(
        ModifierType::BUTTON3_MASK,
        button == Some(MouseButton::Right),
    );
    flags.bits()
}

fn event(
    view: &WebView,
    kind: EventType,
    fill: impl FnOnce(&mut gdk_ffi::GdkEvent),
) -> Option<Event> {
    let window = view.window()?;
    // SAFETY: the event is newly allocated by GDK. Every caller writes only
    // the member for its event tag. Every event type used here starts with
    // GdkEventAny and the event owns the reference to its window.
    let mut event: Event = unsafe { from_glib_full(gdk_ffi::gdk_event_new(kind.into_glib())) };
    let raw: *mut gdk_ffi::GdkEvent = event.to_glib_none_mut().0;
    unsafe {
        (*raw).any.window = window.to_glib_full();
        fill(&mut *raw);
    }
    if let Some(seat) = window.display().default_seat() {
        let device = match kind {
            EventType::KeyPress | EventType::KeyRelease => seat.keyboard(),
            _ => seat.pointer(),
        };
        if let Some(device) = device {
            event.set_device(Some(&device));
        }
    }
    Some(event)
}

fn time() -> u32 {
    (glib::monotonic_time() / 1000) as u32
}

pub(super) fn focus(view: &WebView, active: bool) {
    if let Some(event) = event(view, EventType::FocusChange, |raw| {
        raw.focus_change.in_ = i16::from(active);
    }) {
        view.send_focus_change(&event);
    }
}

fn button(
    view: &WebView,
    (x, y): (f64, f64),
    button: MouseButton,
    mods: Modifiers,
    kind: EventType,
) {
    let number = match button {
        MouseButton::Left => 1,
        MouseButton::Middle => 2,
        MouseButton::Right => 3,
        MouseButton::Navigate(NavigationDirection::Back) => 8,
        MouseButton::Navigate(NavigationDirection::Forward) => 9,
    };
    if let Some(event) = event(view, kind, |raw| {
        // SAFETY: all the supplied kinds are button press or release events.
        let ev = unsafe { &mut raw.button };
        ev.time = time();
        ev.x = x;
        ev.y = y;
        ev.x_root = x;
        ev.y_root = y;
        ev.button = number;
        ev.state = modifiers(mods, (kind == EventType::ButtonRelease).then_some(button));
    }) {
        view.event(&event);
    }
}

fn pointer(view: &WebView, (x, y): (f64, f64), mods: Modifiers, held: Option<MouseButton>) {
    if let Some(event) = event(view, EventType::MotionNotify, |raw| {
        // SAFETY: this is a motion-notify event.
        let ev = unsafe { &mut raw.motion };
        ev.time = time();
        ev.x = x;
        ev.y = y;
        ev.x_root = x;
        ev.y_root = y;
        ev.state = modifiers(mods, held);
    }) {
        view.event(&event);
    }
}

fn pointer_left(view: &WebView, (x, y): (f64, f64), mods: Modifiers, held: Option<MouseButton>) {
    if let Some(event) = event(view, EventType::LeaveNotify, |raw| {
        // SAFETY: this is the crossing member of a leave-notify event.
        let ev = unsafe { &mut raw.crossing };
        ev.time = time();
        ev.x = x;
        ev.y = y;
        ev.x_root = x;
        ev.y_root = y;
        ev.mode = gdk_ffi::GDK_CROSSING_NORMAL;
        ev.detail = gdk_ffi::GDK_NOTIFY_NONLINEAR;
        ev.state = modifiers(mods, held);
    }) {
        view.event(&event);
    }
}

fn wheel(view: &WebView, (x, y): (f64, f64), scroll: &ScrollEvent) {
    let delta = match scroll.delta {
        ScrollDelta::Pixels(pixels) => point(f32::from(pixels.x) / 40., f32::from(pixels.y) / 40.),
        ScrollDelta::Lines(lines) => lines,
    };
    if let Some(event) = event(view, EventType::Scroll, |raw| {
        // SAFETY: this is a scroll event.
        let ev = unsafe { &mut raw.scroll };
        ev.time = time();
        ev.x = x;
        ev.y = y;
        ev.x_root = x;
        ev.y_root = y;
        ev.direction = gdk_ffi::GDK_SCROLL_SMOOTH;
        ev.delta_x = -f64::from(delta.x);
        ev.delta_y = -f64::from(delta.y);
        ev.state = modifiers(scroll.modifiers, None);
    }) {
        view.event(&event);
    }
}

fn key(view: &WebView, keystroke: &Keystroke, kind: EventType) {
    use gdk::keys::{Key, constants as key};
    let code = match keystroke.key.as_str() {
        "backspace" => key::BackSpace,
        "delete" => key::Delete,
        "enter" => key::Return,
        "escape" => key::Escape,
        "tab" if keystroke.modifiers.shift => key::ISO_Left_Tab,
        "tab" => key::Tab,
        "space" => key::space,
        "left" => key::Left,
        "right" => key::Right,
        "up" => key::Up,
        "down" => key::Down,
        "pageup" => key::Page_Up,
        "pagedown" => key::Page_Down,
        "home" => key::Home,
        "end" => key::End,
        name => {
            let text = keystroke.key_char.as_deref().unwrap_or(name);
            let mut chars = text.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) => Key::from_unicode(c),
                _ => Key::from_name(name),
            }
        }
    };
    if code == key::VoidSymbol {
        return;
    }
    let hardware = gdk::Keymap::for_display(&view.display())
        .and_then(|map| {
            map.entries_for_keyval(*code)
                .first()
                .map(|key| key.keycode())
        })
        .unwrap_or_default();
    if let Some(event) = event(view, kind, |raw| {
        // SAFETY: key() is called with only the key press and release tags.
        let ev = unsafe { &mut raw.key };
        ev.time = time();
        ev.keyval = *code;
        ev.hardware_keycode = hardware as u16;
        ev.state = modifiers(keystroke.modifiers, None);
    }) {
        view.event(&event);
    }
}
