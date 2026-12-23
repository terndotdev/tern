//! Shortcut labels and primary modifiers shared by the views.

use gpui_kit::Modifiers;

/// Ctrl on Linux and Windows, Command on macOS.
pub const PRIMARY_IS_CONTROL: bool = cfg!(any(target_os = "linux", windows));

/// The name of the platform modifier in a shortcut with named keys.
const PLATFORM_KEY_NAME: &str = if cfg!(windows) { "Win" } else { "Super" };

/// Names joined with plus signs, as Linux and Windows display shortcuts.
pub fn named_label(modifiers: Modifiers, key: &str) -> String {
    let mut text = String::new();
    for (held, name) in [
        (modifiers.control, "Ctrl"),
        (modifiers.alt, "Alt"),
        (modifiers.shift, "Shift"),
        (modifiers.platform, PLATFORM_KEY_NAME),
        (modifiers.function, "Fn"),
    ] {
        if held {
            text.push_str(name);
            text.push('+');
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
/// Ctrl without Super or Win on Linux or Windows, and Command without Ctrl
/// on macOS. Alt and Shift are left to the caller.
pub fn primary_only(modifiers: Modifiers) -> bool {
    if PRIMARY_IS_CONTROL {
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
        let (primary, other) = if cfg!(any(target_os = "linux", windows)) {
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
