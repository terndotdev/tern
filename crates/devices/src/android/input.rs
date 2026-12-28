//! Keyboard messages for serve-emu's control socket.
use serde_json::json;

/// Android KeyEvent codes. With no action the hub sends both down and up.
/// Printable keys go through the desktop input method instead.
pub fn key(name: &str) -> Option<Vec<u8>> {
    let code = match name {
        "up" => 19,
        "down" => 20,
        "left" => 21,
        "right" => 22,
        "tab" => 61,
        "enter" => 66,
        "backspace" => 67,
        "escape" => 111,
        "delete" => 112,
        _ => return None,
    };
    Some(
        json!({"type": "key", "keycode": code})
            .to_string()
            .into_bytes(),
    )
}

/// The hub truncates each message after 300 UTF-8 bytes. A composition
/// committed by the input method can hold several characters at once.
pub fn text(mut value: &str) -> impl Iterator<Item = Vec<u8>> + '_ {
    std::iter::from_fn(move || {
        if value.is_empty() {
            return None;
        }
        let (chunk, rest) = value.split_at(value.floor_char_boundary(300));
        value = rest;
        Some(
            json!({"type": "text", "text": chunk})
                .to_string()
                .into_bytes(),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_control_key_is_one_press_and_printable_keys_wait_for_text() {
        assert_eq!(key("a"), None);
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&key("enter").unwrap()).unwrap(),
            json!({"keycode":66,"type":"key"})
        );
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&key("backspace").unwrap()).unwrap(),
            json!({"keycode":67,"type":"key"})
        );
    }

    #[test]
    fn a_long_commit_loses_no_characters_at_the_hubs_byte_limit() {
        let typed = format!("{}안녕!{}", "a".repeat(299), "🦀".repeat(80));
        let mut received = String::new();
        for message in text(&typed) {
            let message: serde_json::Value = serde_json::from_slice(&message).unwrap();
            assert_eq!(message["type"], "text");
            let part = message["text"].as_str().unwrap();
            assert!(!part.is_empty() && part.len() <= 300);
            received.push_str(part);
        }
        assert_eq!(typed, received);
        assert_eq!(text("").count(), 0);
    }
}
