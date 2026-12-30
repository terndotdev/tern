//! The computer's keys as the keys of a simulator's hardware keyboard, for
//! serve-sim's input socket.
//!
//! A simulator takes keys, not text: a message presses or releases one by its
//! HID usage, and iOS makes the text, with the keyboard language picked there.
//! So Korean is typed with iOS's own Korean keyboard, as in Simulator, whatever
//! input method the computer uses. The keys type with the software keyboard
//! chosen as well.
//!
//! The usages are those of a US keyboard, as upstream's
//! (`HID_USAGE_BY_CODE` in `upstream/packages/client-runtime/src/device/stream.ts`).
//! GPUI names a key by the character it types and not by its place, so tern
//! presses the key that types that character on a US keyboard. On a layout
//! without Latin letters, such as the Korean one, it names the Latin letter of
//! the key. A character no US key types, such as `é`, cannot be typed.

use serde_json::json;

use crate::device::tagged;

const CONTROL: u8 = 0xe0;
const SHIFT: u8 = 0xe1;
const ALT: u8 = 0xe2;

/// The modifiers a key is pressed with. Command is never sent: its keys are
/// tern's shortcuts and the system's.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct KeyModifiers {
    pub control: bool,
    pub shift: bool,
    pub alt: bool,
}

/// The key that types the character `name`, or that has the name, and whether
/// it takes Shift.
fn hid_key(name: &str) -> Option<(u8, bool)> {
    let named = match name {
        "enter" => 0x28,
        "escape" => 0x29,
        "backspace" => 0x2a,
        "tab" => 0x2b,
        "space" => 0x2c,
        "home" => 0x4a,
        "pageup" => 0x4b,
        "delete" => 0x4c,
        "end" => 0x4d,
        "pagedown" => 0x4e,
        "right" => 0x4f,
        "left" => 0x50,
        "down" => 0x51,
        "up" => 0x52,
        _ => 0,
    };
    if named != 0 {
        return Some((named, false));
    }
    let mut characters = name.chars();
    let (character, None) = (characters.next()?, characters.next()) else {
        return None;
    };
    if character.is_ascii_alphabetic() {
        let letter = character.to_ascii_lowercase() as u8 - b'a';
        return Some((0x04 + letter, character.is_ascii_uppercase()));
    }
    // Each key from 1 on, plain and with Shift. The gap is the key ISO
    // keyboards have in place of the backslash.
    const PLAIN: &str = "1234567890";
    const SHIFTED: &str = "!@#$%^&*()";
    const PLAIN_SIGNS: &str = "-=[]\\\0;'`,./";
    const SHIFTED_SIGNS: &str = "_+{}|\0:\"~<>?";
    let at = |row: &str| {
        let at = row.find(character).filter(|_| character != '\0')?;
        u8::try_from(at).ok()
    };
    None.or_else(|| Some((0x1e + at(PLAIN)?, false)))
        .or_else(|| Some((0x1e + at(SHIFTED)?, true)))
        .or_else(|| Some((0x2d + at(PLAIN_SIGNS)?, false)))
        .or_else(|| Some((0x2d + at(SHIFTED_SIGNS)?, true)))
}

fn key_message(phase: &str, usage: u8) -> Vec<u8> {
    tagged(0x06, json!({ "type": phase, "usage": usage }))
}

/// The messages that press the key `name` and let it go, or `None` when a
/// simulator has no such key.
///
/// Both go at once, also for a key held down, which the computer presses again
/// and again. iOS repeats a key it holds down on its own, so when the release
/// was late, as over a slow connection or from a busy computer, it typed a
/// letter many times. And a release the computer never tells of, as macOS does
/// while Command is down, would leave the key down for good.
pub fn key_messages(name: &str, modifiers: KeyModifiers) -> Option<Vec<Vec<u8>>> {
    let (usage, shifted) = hid_key(name)?;
    let held = [
        (modifiers.control, CONTROL),
        (modifiers.shift || shifted, SHIFT),
        (modifiers.alt, ALT),
    ];
    let mut keys: Vec<u8> = held
        .into_iter()
        .filter_map(|(held, usage)| held.then_some(usage))
        .collect();
    keys.push(usage);
    let down = keys.iter().map(|usage| key_message("down", *usage));
    let up = keys.iter().rev().map(|usage| key_message("up", *usage));
    Some(down.chain(up).collect())
}

/// The message that pastes `text` into the field with the focus. The hub puts
/// it on the simulator's clipboard, presses Command-V there, and answers with
/// [`crate::device::HelperMessage::Pasted`].
pub fn paste_message(text: &str) -> Vec<u8> {
    // The hub answers with the number it was sent and takes none under 1.
    // tern tells each failure the same way, so one number does for all.
    tagged(0x12, json!({ "requestId": 1, "text": text }))
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: KeyModifiers = KeyModifiers {
        control: false,
        shift: false,
        alt: false,
    };

    /// The messages as the hub reads them: `+` presses a usage, `-` releases
    /// it.
    fn pressed(name: &str, modifiers: KeyModifiers) -> String {
        let messages = key_messages(name, modifiers).unwrap();
        let read = messages.iter().map(|message| {
            let (tag, json) = message.split_first().unwrap();
            assert_eq!(*tag, 6);
            let key: serde_json::Value = serde_json::from_slice(json).unwrap();
            let sign = match key["type"].as_str().unwrap() {
                "down" => "+",
                "up" => "-",
                other => panic!("{other}"),
            };
            format!("{sign}{}", key["usage"])
        });
        read.collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn a_key_goes_down_and_comes_up_again() {
        assert_eq!(
            key_messages("a", NONE).unwrap(),
            [
                b"\x06{\"type\":\"down\",\"usage\":4}".to_vec(),
                b"\x06{\"type\":\"up\",\"usage\":4}".to_vec(),
            ]
        );
        for (name, usage) in [
            ("enter", 40),
            ("escape", 41),
            ("backspace", 42),
            ("tab", 43),
            ("space", 44),
            ("delete", 76),
            ("right", 79),
            ("left", 80),
            ("down", 81),
            ("up", 82),
            ("z", 29),
            ("1", 30),
            ("0", 39),
            ("-", 45),
            ("\\", 49),
            (";", 51),
            ("/", 56),
        ] {
            assert_eq!(pressed(name, NONE), format!("+{usage} -{usage}"), "{name}");
        }
    }

    #[test]
    fn capitals_and_signs_take_shift_along() {
        let shift = KeyModifiers {
            shift: true,
            ..NONE
        };
        assert_eq!(pressed("a", shift), "+225 +4 -4 -225");
        // GPUI names a sign by what it types, without Shift beside it.
        for (name, usage) in [
            ("!", 30),
            (")", 39),
            ("_", 45),
            ("|", 49),
            (":", 51),
            ("?", 56),
        ] {
            let sent = format!("+225 +{usage} -{usage} -225");
            assert_eq!(pressed(name, NONE), sent, "{name}");
            assert_eq!(pressed(name, shift), sent, "{name}");
        }
    }

    #[test]
    fn control_and_option_are_held_around_their_key() {
        let control = KeyModifiers {
            control: true,
            ..NONE
        };
        // How iOS switches between keyboard languages.
        assert_eq!(pressed("space", control), "+224 +44 -44 -224");
        let alt = KeyModifiers { alt: true, ..NONE };
        assert_eq!(pressed("left", alt), "+226 +80 -80 -226");
    }

    #[test]
    fn a_key_a_us_keyboard_lacks_is_not_typed() {
        for name in ["é", "ㅎ", "한", "f5", "insert", "\0", ""] {
            assert_eq!(key_messages(name, NONE), None, "{name}");
        }
    }

    #[test]
    fn text_is_pasted_whole_with_a_number_the_hub_takes() {
        let message = paste_message("한글 🦀\n\"둘째\" 줄");
        assert_eq!(message[0], 18);
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&message[1..]).unwrap(),
            json!({ "requestId": 1, "text": "한글 🦀\n\"둘째\" 줄" })
        );
    }
}
