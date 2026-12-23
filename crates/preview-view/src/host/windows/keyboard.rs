//! Routes WebView2 accelerators through the current GPUI keymap.

#![allow(unsafe_code)] // The key and WebView2 APIs are called on the owning UI thread.

use gpui_kit::{App, KeyDownEvent, Keystroke, Modifiers, PlatformInput, Window};
use webview2_com::AcceleratorKeyPressedEventHandler;
use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN, COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN,
    ICoreWebView2Controller,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, MAPVK_VK_TO_CHAR, MapVirtualKeyW, ToUnicode, VIRTUAL_KEY, VK_CONTROL, VK_LWIN,
    VK_MENU, VK_RMENU, VK_RWIN, VK_SHIFT,
};

pub(super) fn attach(
    controller: &ICoreWebView2Controller,
    window: &Window,
    cx: &App,
) -> webview2_com::Result<()> {
    let mut window = window.to_async(cx);
    // SAFETY: The controller and its callback are owned by the GPUI thread.
    unsafe {
        controller.add_AcceleratorKeyPressed(
            &AcceleratorKeyPressedEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else { return Ok(()) };
                let mut kind = Default::default();
                args.KeyEventKind(&mut kind)?;
                if !matches!(
                    kind,
                    COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN
                        | COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN
                ) {
                    return Ok(());
                }
                let mut vk = 0;
                args.VirtualKey(&mut vk)?;
                let mut status = Default::default();
                args.PhysicalKeyStatus(&mut status)?;
                // The child window receives the modifier events. Sample the
                // native input state before entering GPUI.
                let down = |key: VIRTUAL_KEY| GetKeyState(key.0.into()) < 0;
                let modifiers = native_modifiers(down);
                if !shortcut_candidate(vk, modifiers, down(VK_RMENU)) {
                    return Ok(());
                }
                // The callback must mark handled before returning. GPUI actions
                // run on its executor afterward, since WebView2 can reject
                // calls made while this synchronous native callback is active.
                let handled = window
                    .update(|window, cx| {
                        let Some(key) = keystroke(vk, status.ScanCode, modifiers) else {
                            return false;
                        };
                        if !handled_by_app(window, cx, &key) {
                            return false;
                        }
                        let mut target = window.to_async(cx);
                        cx.spawn(async move |_| {
                            let _ = target.update(|window, cx| {
                                window.dispatch_event(
                                    PlatformInput::KeyDown(KeyDownEvent {
                                        keystroke: key,
                                        is_held: status.WasKeyDown.as_bool(),
                                        prefer_character_input: false,
                                    }),
                                    cx,
                                );
                            });
                        })
                        .detach();
                        true
                    })
                    .unwrap_or(false);
                if handled {
                    args.SetHandled(true)?;
                }
                Ok(())
            })),
            &mut 0,
        )?;
    }
    Ok(())
}

fn native_modifiers(down: impl Fn(VIRTUAL_KEY) -> bool) -> Modifiers {
    Modifiers {
        control: down(VK_CONTROL),
        alt: down(VK_MENU),
        shift: down(VK_SHIFT),
        platform: down(VK_LWIN) || down(VK_RWIN),
        function: false,
    }
}

fn handled_by_app(window: &Window, cx: &mut App, key: &Keystroke) -> bool {
    if crate::panel::is_browser_chord(key) {
        return true;
    }
    let (bindings, _) = cx
        .key_bindings()
        .borrow()
        .bindings_for_input(std::slice::from_ref(key), &window.context_stack());
    bindings.iter().any(|binding| {
        window.is_action_available(binding.action(), cx) || cx.is_action_available(binding.action())
    })
}

fn shortcut_candidate(vk: u32, modifiers: Modifiers, right_alt: bool) -> bool {
    // VK_PROCESSKEY and VK_PACKET carry IME or Unicode input. AltGr uses
    // right Alt with the synthetic Ctrl modifier in Windows.
    !matches!(vk, 0xe5 | 0xe7)
        && !(right_alt && modifiers.control && modifiers.alt)
        && !web_editing_key(vk, modifiers)
        && (modifiers.control || modifiers.alt || modifiers.platform || (0x70..=0x87).contains(&vk))
}

fn web_editing_key(vk: u32, modifiers: Modifiers) -> bool {
    if modifiers.alt || modifiers.platform || !modifiers.control {
        return false;
    }
    // Clipboard, select all, undo and redo belong to the web page while it
    // has native focus. Use VK codes so this matches Windows editing keys.
    if modifiers.shift {
        return matches!(vk, 0x56 | 0x5a);
    }
    matches!(vk, 0x2d | 0x41 | 0x43 | 0x56 | 0x58 | 0x59 | 0x5a)
}

fn keystroke(vk: u32, scan: u32, mut modifiers: Modifiers) -> Option<Keystroke> {
    let key = match vk {
        0x08 => "backspace".into(),
        0x09 => "tab".into(),
        0x0d => "enter".into(),
        0x1b => "escape".into(),
        0x20 => "space".into(),
        0x21 => "pageup".into(),
        0x22 => "pagedown".into(),
        0x23 => "end".into(),
        0x24 => "home".into(),
        0x25 => "left".into(),
        0x26 => "up".into(),
        0x27 => "right".into(),
        0x28 => "down".into(),
        0x2d => "insert".into(),
        0x2e => "delete".into(),
        0x70..=0x87 => format!("f{}", vk - 0x6f),
        _ => {
            // SAFETY: This layout lookup does not change the keyboard state.
            let mapped = unsafe { MapVirtualKeyW(vk, MAPVK_VK_TO_CHAR) };
            if mapped & 0x8000_0000 != 0 {
                return None;
            }
            let unshifted = char::from_u32(mapped & 0xffff)
                .filter(|c| !c.is_control())?
                .to_ascii_lowercase();
            if modifiers.shift && (unshifted.is_ascii_punctuation() || unshifted.is_ascii_digit()) {
                let mut state = [0; 256];
                state[usize::from(VK_SHIFT.0)] = 0x80;
                let mut buffer = [0; 8];
                // SAFETY: These are call-local buffers. Flag 4 prevents
                // modifying the keyboard's dead-key state.
                let length = unsafe { ToUnicode(vk, scan, Some(&state), &mut buffer, 4) };
                if length == 1
                    && let Some(shifted) = char::from_u32(u32::from(buffer[0]))
                    && !shifted.is_control()
                {
                    modifiers.shift = false;
                    shifted.to_string()
                } else {
                    unshifted.to_string()
                }
            } else {
                unshifted.to_string()
            }
        }
    };
    Some(Keystroke {
        key,
        modifiers,
        key_char: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    gpui_kit::actions!(test, [CloseFixtureTab]);

    #[gpui_kit::test]
    fn the_current_application_binding_controls_what_the_page_keeps(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let window = cx.add_window(|_, _| gpui_kit::Empty);
        window
            .update(cx, |_, window, cx| {
                let cx: &mut App = cx;
                cx.on_action(|_: &CloseFixtureTab, _| {});
                let claimed = |key: &'static str, cx: &mut App| {
                    handled_by_app(window, cx, &Keystroke::parse(key).unwrap())
                };
                cx.bind_keys([gpui_kit::KeyBinding::new("ctrl-w", CloseFixtureTab, None)]);
                assert!(claimed("ctrl-w", cx));
                cx.clear_key_bindings();
                cx.bind_keys([gpui_kit::KeyBinding::new(
                    "ctrl-shift-q",
                    CloseFixtureTab,
                    None,
                )]);
                assert!(!claimed("ctrl-w", cx));
                assert!(claimed("ctrl-shift-q", cx));
                assert!(claimed("ctrl-l", cx));
                assert!(!claimed("ctrl-c", cx));
                cx.bind_keys([gpui_kit::KeyBinding::new("ctrl-z", CloseFixtureTab, None)]);
                assert!(claimed("ctrl-z", cx));
                assert!(!shortcut_candidate(
                    u32::from(b'Z'),
                    native_modifiers(|key| key == VK_CONTROL),
                    false,
                ));
            })
            .unwrap();
    }

    #[test]
    fn shortcuts_leave_normal_text_altgr_and_ime_to_webview() {
        let ctrl = Modifiers {
            control: true,
            ..Modifiers::none()
        };
        let altgr = Modifiers { alt: true, ..ctrl };
        assert!(!shortcut_candidate(0x4c, Modifiers::none(), false));
        assert!(shortcut_candidate(0x4c, ctrl, false));
        assert!(shortcut_candidate(0x57, ctrl, false));
        assert!(!shortcut_candidate(0x4c, altgr, true));
        assert!(!shortcut_candidate(0xe5, ctrl, false));
        assert!(!shortcut_candidate(0xe7, ctrl, false));
    }

    #[test]
    fn native_modifier_state_routes_browser_accelerators_without_a_preceding_gpui_event() {
        let ctrl = native_modifiers(|key| key == VK_CONTROL);
        assert!(shortcut_candidate(u32::from(b'L'), ctrl, false));
        assert!(shortcut_candidate(u32::from(b'W'), ctrl, false));
        assert!(native_modifiers(|key| key == VK_RWIN).platform);
        let remapped = native_modifiers(|key| matches!(key, VK_CONTROL | VK_SHIFT));
        assert!(shortcut_candidate(u32::from(b'Q'), remapped, false));
    }

    #[test]
    fn standard_web_editing_keys_are_left_to_the_page_before_keymap_lookup() {
        let ctrl = native_modifiers(|key| key == VK_CONTROL);
        for key in *b"ACVXYZ" {
            assert!(!shortcut_candidate(u32::from(key), ctrl, false));
        }
        assert!(!shortcut_candidate(0x2d, ctrl, false));
        let ctrl_shift = native_modifiers(|key| matches!(key, VK_CONTROL | VK_SHIFT));
        assert!(!shortcut_candidate(u32::from(b'Z'), ctrl_shift, false));
        assert!(!shortcut_candidate(u32::from(b'V'), ctrl_shift, false));
        assert!(shortcut_candidate(u32::from(b'Q'), ctrl_shift, false));
    }
}
