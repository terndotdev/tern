//! Linux shortcut labels shared by Settings and the pickers.

use gpui_kit::Modifiers;

/// The platform modifier is Super on Linux, including saved `cmd-` bindings.
pub fn linux_label(modifiers: Modifiers, key: &str) -> String {
    let mut text = String::new();
    for (held, name) in [
        (modifiers.control, "Ctrl+"),
        (modifiers.alt, "Alt+"),
        (modifiers.shift, "Shift+"),
        (modifiers.platform, "Super+"),
        (modifiers.function, "Fn+"),
    ] {
        if held {
            text.push_str(name);
        }
    }
    match key {
        "escape" => text.push_str("Esc"),
        "pageup" => text.push_str("Page Up"),
        "pagedown" => text.push_str("Page Down"),
        key => {
            let mut chars = key.chars();
            if let Some(first) = chars.next() {
                text.push(first.to_ascii_uppercase());
            }
            text.push_str(chars.as_str());
        }
    }
    text
}
