//! Shortcut helpers shared by the views: Linux labels for Settings and the
//! pickers, and the platform's primary modifier.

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

/// Whether the platform's primary modifier is held without the other one:
/// Ctrl without Super on Linux, and Command without Ctrl elsewhere. Alt and
/// Shift are left to the caller.
pub fn primary_only(modifiers: Modifiers) -> bool {
    if cfg!(target_os = "linux") {
        modifiers.control && !modifiers.platform
    } else {
        modifiers.platform && !modifiers.control
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn primary_only_takes_the_platforms_own_modifier() {
        let ctrl = Modifiers {
            control: true,
            ..Modifiers::none()
        };
        let cmd = Modifiers {
            platform: true,
            ..Modifiers::none()
        };
        let both = Modifiers {
            control: true,
            platform: true,
            ..Modifiers::none()
        };
        let (primary, other) = if cfg!(target_os = "linux") {
            (ctrl, cmd)
        } else {
            (cmd, ctrl)
        };
        assert!(primary_only(primary));
        assert!(!primary_only(other));
        assert!(!primary_only(both));
        assert!(!primary_only(Modifiers::none()));
    }
}
