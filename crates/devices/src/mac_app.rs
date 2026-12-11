//! Mirroring one window of another Mac app in the panel, as the device tab
//! shows a simulator: which windows to offer (`windows`), the apps tern
//! launches and remembers (`apps`), building an Xcode project's macOS app
//! (`xcode_build`), the permissions macOS asks for (`permissions`), how big
//! the picture is drawn (`zoom`), where a pointer on the picture lands in the
//! window, and which key the app is sent for a key pressed over it.
//!
//! Agents see and drive the mirrored window through this Mac's server
//! (`agent`): what the tab shares, the window a request may act on, and the
//! input that does it. The view's input functions take a window and a point
//! in it, not the panel, so the user's input and an agent's go the same way.

pub mod agent;
pub mod apps;
pub mod permissions;
pub mod windows;
pub mod xcode_build;
pub mod zoom;

/// Where the window's picture is drawn in the panel, in the panel's points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Picture {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Picture {
    /// Whether `point`, in the panel's points, falls on the picture.
    pub fn contains(&self, (x, y): (f32, f32)) -> bool {
        self.width > 0.
            && self.height > 0.
            && (self.x..=self.x + self.width).contains(&x)
            && (self.y..=self.y + self.height).contains(&y)
    }

    /// Where `point` on the picture lands in a window `window` points wide
    /// and tall, from the window's top-left corner. A point off the picture,
    /// as a drag that left it, lands on the window's nearest edge.
    pub fn to_window(&self, window: (f64, f64), (x, y): (f32, f32)) -> Option<(f64, f64)> {
        if self.width <= 0. || self.height <= 0. {
            return None;
        }
        let across = f64::from(((x - self.x) / self.width).clamp(0., 1.));
        let down = f64::from(((y - self.y) / self.height).clamp(0., 1.));
        Some((across * window.0, down * window.1))
    }
}

/// The size in pixels to capture a window `window` points wide and tall at,
/// when its picture is drawn `drawn` points wide on a display with `scale`
/// pixels a point: as sharp as the picture is drawn, and never more than the
/// window's own pixels. Before the picture is laid out, the window's own.
pub fn capture_size(window: (f64, f64), drawn: f32, scale: f64) -> (usize, usize) {
    let shrink = if drawn > 0. && window.0 > 0. {
        (f64::from(drawn) / window.0).min(1.)
    } else {
        1.
    };
    let pixels = |points: f64| ((points * shrink * scale).round() as usize).max(1);
    (pixels(window.0), pixels(window.1))
}

/// A key to send: its virtual key code, and the text it types, if any.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyPress {
    pub code: u16,
    /// Sent with the key as the characters it typed, so the app gets the
    /// character the user typed whatever keyboard layout it reads.
    pub text: Option<String>,
}

/// The key to send for `key`, as GPUI names it, with `typed` the text it
/// produced. A shortcut, held with Command or Control, sends the key alone,
/// as does a key that types nothing, such as an arrow. `None` when the key
/// has no code and types nothing.
pub fn key_press(key: &str, typed: Option<&str>, shortcut: bool) -> Option<KeyPress> {
    let code = key_code(key);
    let text = typed
        .filter(|text| !text.is_empty() && !shortcut && !is_control_key(key))
        .map(str::to_owned);
    match (code, text) {
        (None, None) => None,
        (code, text) => Some(KeyPress {
            code: code.unwrap_or_default(),
            text,
        }),
    }
}

/// Keys whose text, such as a newline for Return, the app should take from
/// the key code.
fn is_control_key(key: &str) -> bool {
    matches!(
        key,
        "enter"
            | "escape"
            | "backspace"
            | "delete"
            | "tab"
            | "left"
            | "right"
            | "up"
            | "down"
            | "home"
            | "end"
            | "pageup"
            | "pagedown"
    ) || function_key(key).is_some()
}

/// The ANSI virtual key code macOS gives `key`, as GPUI names it.
pub fn key_code(key: &str) -> Option<u16> {
    let code = match key {
        "a" => 0,
        "s" => 1,
        "d" => 2,
        "f" => 3,
        "h" => 4,
        "g" => 5,
        "z" => 6,
        "x" => 7,
        "c" => 8,
        "v" => 9,
        "b" => 11,
        "q" => 12,
        "w" => 13,
        "e" => 14,
        "r" => 15,
        "y" => 16,
        "t" => 17,
        "1" => 18,
        "2" => 19,
        "3" => 20,
        "4" => 21,
        "6" => 22,
        "5" => 23,
        "=" => 24,
        "9" => 25,
        "7" => 26,
        "-" => 27,
        "8" => 28,
        "0" => 29,
        "]" => 30,
        "o" => 31,
        "u" => 32,
        "[" => 33,
        "i" => 34,
        "p" => 35,
        "enter" => 36,
        "l" => 37,
        "j" => 38,
        "'" => 39,
        "k" => 40,
        ";" => 41,
        "\\" => 42,
        "," => 43,
        "/" => 44,
        "n" => 45,
        "m" => 46,
        "." => 47,
        "tab" => 48,
        "space" => 49,
        "`" => 50,
        "backspace" => 51,
        "escape" => 53,
        "home" => 115,
        "pageup" => 116,
        "delete" => 117,
        "end" => 119,
        "pagedown" => 121,
        "left" => 123,
        "right" => 124,
        "down" => 125,
        "up" => 126,
        _ => return function_key(key),
    };
    Some(code)
}

fn function_key(key: &str) -> Option<u16> {
    const CODES: [u16; 12] = [122, 120, 99, 118, 96, 97, 98, 100, 101, 109, 103, 111];
    let number: usize = key.strip_prefix('f')?.parse().ok()?;
    CODES.get(number.checked_sub(1)?).copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    const PICTURE: Picture = Picture {
        x: 100.,
        y: 50.,
        width: 400.,
        height: 300.,
    };

    #[test]
    fn a_point_on_the_picture_lands_at_the_same_place_in_the_window() {
        // The picture shows an 800 by 600 window at half its size.
        let window = (800., 600.);
        assert_eq!(PICTURE.to_window(window, (100., 50.)), Some((0., 0.)));
        assert_eq!(PICTURE.to_window(window, (300., 200.)), Some((400., 300.)));
        assert_eq!(PICTURE.to_window(window, (500., 350.)), Some((800., 600.)));
    }

    #[test]
    fn a_point_off_the_picture_lands_on_the_nearest_edge() {
        let window = (800., 600.);
        assert!(!PICTURE.contains((90., 200.)));
        assert_eq!(PICTURE.to_window(window, (90., 200.)), Some((0., 300.)));
        assert_eq!(PICTURE.to_window(window, (700., 400.)), Some((800., 600.)));
    }

    #[test]
    fn an_empty_picture_takes_no_points() {
        let empty = Picture {
            width: 0.,
            ..PICTURE
        };
        assert!(!empty.contains((100., 50.)));
        assert_eq!(empty.to_window((800., 600.), (100., 50.)), None);
    }

    #[test]
    fn a_capture_is_as_sharp_as_its_picture_is_drawn() {
        // A 1600 by 1000 window drawn 400 points wide on a 2x display.
        assert_eq!(capture_size((1600., 1000.), 400., 2.), (800, 500));
    }

    #[test]
    fn a_capture_never_takes_more_than_the_windows_own_pixels() {
        assert_eq!(capture_size((300., 200.), 900., 2.), (600, 400));
        // Before the picture is laid out.
        assert_eq!(capture_size((300., 200.), 0., 2.), (600, 400));
    }

    #[test]
    fn a_typed_key_sends_its_text_with_its_code() {
        assert_eq!(
            key_press("a", Some("a"), false),
            Some(KeyPress {
                code: 0,
                text: Some("a".into())
            })
        );
        // Text from an input method or another layout goes as it was typed.
        assert_eq!(
            key_press("a", Some("ㅁ"), false),
            Some(KeyPress {
                code: 0,
                text: Some("ㅁ".into())
            })
        );
    }

    #[test]
    fn a_shortcut_or_a_control_key_sends_the_code_alone() {
        assert_eq!(
            key_press("c", Some("c"), true),
            Some(KeyPress {
                code: 8,
                text: None
            })
        );
        assert_eq!(
            key_press("enter", Some("\n"), false),
            Some(KeyPress {
                code: 36,
                text: None
            })
        );
        assert_eq!(
            key_press("f5", None, false),
            Some(KeyPress {
                code: 96,
                text: None
            })
        );
    }

    #[test]
    fn a_key_with_no_code_sends_only_its_text_or_nothing() {
        assert_eq!(
            key_press("é", Some("é"), false),
            Some(KeyPress {
                code: 0,
                text: Some("é".into())
            })
        );
        assert_eq!(key_press("f13", None, false), None);
    }
}
