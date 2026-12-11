//! Agent access to the Mac app tab, tern's own: the window the user mirrors
//! there, which agents may see and drive while the server's
//! `enableAgentMacAppAccess` setting allows it, and the actions they ask for.
//!
//! The app on the Mac does the work, since it holds the window and the
//! permissions macOS gave tern. It follows [`SUBSCRIBE_AGENT_REQUESTS`] on
//! this Mac's server, tells it the window with [`SHARE`], and answers each
//! request with [`RESPOND`]. Agents reach it through the server's MCP tools,
//! and other clients through [`STATUS`] and [`CONTROL`].

use serde::{Deserialize, Serialize};

/// A stream of [`AgentRequestItem`]s for the app that mirrors the window.
pub const SUBSCRIBE_AGENT_REQUESTS: &str = "macApp.subscribeAgentRequests";
/// Takes a [`ShareInput`]: the window the tab mirrors now, or none.
pub const SHARE: &str = "macApp.share";
/// Takes a [`RespondInput`]: how a request of the stream went.
pub const RESPOND: &str = "macApp.respond";
/// Answers a [`MacAppStatus`].
pub const STATUS: &str = "macApp.status";
/// Takes a [`MacAppAction`] and answers what it did, as the agent tools do.
pub const CONTROL: &str = "macApp.control";

/// The server setting that lets agents and clients use the shared window.
pub const SETTING: &str = "enableAgentMacAppAccess";

/// The longest text one request types.
pub const MAX_TEXT: usize = 2_000;
/// The most clicks one click sends, a triple click.
pub const MAX_CLICKS: u8 = 3;
/// The farthest one scroll moves, in points.
pub const MAX_SCROLL: f64 = 10_000.;
/// The longest key name, such as `pagedown`.
pub const MAX_KEY: usize = 16;

/// The window the user mirrors in the Mac app tab, and what macOS allows
/// tern to do with it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SharedWindow {
    /// The window server's number for it.
    pub window_id: u32,
    pub pid: i32,
    pub app: String,
    pub title: String,
    /// Its size in points.
    pub width: f64,
    pub height: f64,
    /// Whether tern may take pictures of it.
    pub screen_recording: bool,
    /// Whether tern may send it clicks and keys.
    pub accessibility: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ShareInput {
    pub window: Option<SharedWindow>,
}

/// What the stream of [`SUBSCRIBE_AGENT_REQUESTS`] sends.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum AgentRequestItem {
    /// The stream is open: the server forgot any window shared before, so
    /// the app shares its window again.
    Ready,
    /// Do `action` on window `window_id`, and answer with `request_id`.
    #[serde(rename_all = "camelCase")]
    Request {
        request_id: String,
        window_id: u32,
        action: MacAppAction,
    },
}

/// How a request went: what it did, or why it did not.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RespondInput {
    pub request_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// What [`STATUS`] answers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MacAppStatus {
    /// Whether the setting lets agents and clients use the window.
    pub enabled: bool,
    /// Whether a tern app on this Mac listens for requests.
    pub connected: bool,
    pub window: Option<SharedWindow>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MouseButton {
    #[default]
    Left,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum KeyModifier {
    Command,
    Shift,
    Option,
    Control,
}

/// Something to do to the shared window. Points are in the window's points
/// from its top-left corner, as a screenshot of it shows them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "camelCase")]
pub enum MacAppAction {
    /// A PNG of the window as it is now.
    Screenshot,
    #[serde(rename_all = "camelCase")]
    Click {
        x: f64,
        y: f64,
        #[serde(default)]
        button: MouseButton,
        #[serde(default = "one")]
        clicks: u8,
        #[serde(default)]
        modifiers: Vec<KeyModifier>,
    },
    /// Presses the left button at one point, moves to another and lets go.
    #[serde(rename_all = "camelCase")]
    Drag {
        from_x: f64,
        from_y: f64,
        to_x: f64,
        to_y: f64,
        #[serde(default)]
        modifiers: Vec<KeyModifier>,
    },
    /// Scrolls by `delta_x` and `delta_y` points, right and down, at a point.
    #[serde(rename_all = "camelCase")]
    Scroll {
        x: f64,
        y: f64,
        #[serde(default)]
        delta_x: f64,
        #[serde(default)]
        delta_y: f64,
    },
    /// Types `text` into what has the window's keys.
    #[serde(rename_all = "camelCase")]
    TypeText { text: String },
    /// Presses one key, such as `enter` or `a`, with modifiers held.
    #[serde(rename_all = "camelCase")]
    PressKey {
        key: String,
        #[serde(default)]
        modifiers: Vec<KeyModifier>,
    },
}

fn one() -> u8 {
    1
}

impl MacAppAction {
    /// Whether it sends input, which needs Accessibility, rather than takes a
    /// picture, which needs Screen Recording.
    pub fn is_input(&self) -> bool {
        !matches!(self, Self::Screenshot)
    }

    /// Why the action cannot go to a window `width` by `height` points, in
    /// words an agent can act on, or `None` when it can.
    pub fn check(&self, width: f64, height: f64) -> Option<String> {
        let point = |name: &str, x: f64, y: f64| {
            let inside = x.is_finite()
                && y.is_finite()
                && (0.0..=width).contains(&x)
                && (0.0..=height).contains(&y);
            (!inside).then(|| {
                format!(
                    "{name} ({x}, {y}) is outside the window, which is {width} by {height} points. Pass points from the window's top-left corner, as mac_app_screenshot shows it."
                )
            })
        };
        let modifiers = |modifiers: &[KeyModifier]| {
            let repeated = modifiers
                .iter()
                .enumerate()
                .any(|(index, modifier)| modifiers[..index].contains(modifier));
            repeated.then(|| "Pass each modifier once.".to_owned())
        };
        match self {
            Self::Screenshot => None,
            Self::Click {
                x,
                y,
                clicks,
                modifiers: held,
                ..
            } => point("The point", *x, *y)
                .or_else(|| {
                    (!(1..=MAX_CLICKS).contains(clicks))
                        .then(|| format!("Pass clicks from 1 to {MAX_CLICKS}."))
                })
                .or_else(|| modifiers(held)),
            Self::Drag {
                from_x,
                from_y,
                to_x,
                to_y,
                modifiers: held,
            } => point("The start", *from_x, *from_y)
                .or_else(|| point("The end", *to_x, *to_y))
                .or_else(|| modifiers(held)),
            Self::Scroll {
                x,
                y,
                delta_x,
                delta_y,
            } => point("The point", *x, *y).or_else(|| {
                let within = |delta: f64| delta.is_finite() && delta.abs() <= MAX_SCROLL;
                if !within(*delta_x) || !within(*delta_y) {
                    Some(format!("Scroll at most {MAX_SCROLL} points each way."))
                } else if *delta_x == 0. && *delta_y == 0. {
                    Some("Pass deltaX or deltaY.".to_owned())
                } else {
                    None
                }
            }),
            Self::TypeText { text } => {
                let count = text.chars().count();
                if count == 0 {
                    Some("Pass the text to type.".to_owned())
                } else if count > MAX_TEXT {
                    Some(format!(
                        "Type at most {MAX_TEXT} characters at a time; split the text."
                    ))
                } else if text
                    .chars()
                    .any(|c| c.is_control() && !matches!(c, '\n' | '\t'))
                {
                    Some("The text holds control characters; use mac_app_press_key for keys such as escape.".to_owned())
                } else {
                    None
                }
            }
            Self::PressKey {
                key,
                modifiers: held,
            } => {
                let count = key.chars().count();
                if count == 0 || count > MAX_KEY || key.chars().any(char::is_whitespace) {
                    Some("Pass one key name, such as enter, escape, tab, left, f5 or a.".to_owned())
                } else {
                    modifiers(held)
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn action(value: serde_json::Value) -> MacAppAction {
        serde_json::from_value(value).expect("an action")
    }

    #[test]
    fn a_click_takes_one_left_click_unless_told_otherwise() {
        assert_eq!(
            action(json!({"action": "click", "x": 10, "y": 20})),
            MacAppAction::Click {
                x: 10.,
                y: 20.,
                button: MouseButton::Left,
                clicks: 1,
                modifiers: Vec::new(),
            }
        );
    }

    #[test]
    fn points_must_fall_on_the_window() {
        let inside = action(json!({"action": "click", "x": 800, "y": 0}));
        assert_eq!(inside.check(800., 600.), None);
        for (x, y) in [(-1., 0.), (801., 10.), (10., 600.5), (f64::NAN, 1.)] {
            let outside = MacAppAction::Click {
                x,
                y,
                button: MouseButton::Left,
                clicks: 1,
                modifiers: Vec::new(),
            };
            assert!(outside.check(800., 600.).is_some(), "({x}, {y})");
        }
        let drag = action(json!({"action": "drag", "fromX": 1, "fromY": 1, "toX": 900, "toY": 1}));
        assert!(
            drag.check(800., 600.)
                .is_some_and(|why| why.starts_with("The end"))
        );
    }

    #[test]
    fn clicks_scrolls_and_modifiers_stay_in_bounds() {
        let triple = action(json!({"action": "click", "x": 1, "y": 1, "clicks": 3}));
        assert_eq!(triple.check(10., 10.), None);
        let four = action(json!({"action": "click", "x": 1, "y": 1, "clicks": 4}));
        assert!(four.check(10., 10.).is_some());
        let twice =
            action(json!({"action": "pressKey", "key": "a", "modifiers": ["command", "command"]}));
        assert!(twice.check(10., 10.).is_some());
        let still = action(json!({"action": "scroll", "x": 1, "y": 1}));
        assert!(still.check(10., 10.).is_some());
        let far = action(json!({"action": "scroll", "x": 1, "y": 1, "deltaY": 20000}));
        assert!(far.check(10., 10.).is_some());
        let down = action(json!({"action": "scroll", "x": 1, "y": 1, "deltaY": -120}));
        assert_eq!(down.check(10., 10.), None);
    }

    #[test]
    fn text_and_keys_are_checked_before_they_go() {
        let empty = action(json!({"action": "typeText", "text": ""}));
        assert!(empty.check(10., 10.).is_some());
        let long = MacAppAction::TypeText {
            text: "a".repeat(MAX_TEXT + 1),
        };
        assert!(long.check(10., 10.).is_some());
        let escape = action(json!({"action": "typeText", "text": "a\u{1b}"}));
        assert!(escape.check(10., 10.).is_some());
        let lines = action(json!({"action": "typeText", "text": "안녕\n\tok"}));
        assert_eq!(lines.check(10., 10.), None);
        let spaced = action(json!({"action": "pressKey", "key": "page down"}));
        assert!(spaced.check(10., 10.).is_some());
        let enter = action(json!({"action": "pressKey", "key": "enter"}));
        assert_eq!(enter.check(10., 10.), None);
        assert!(!MacAppAction::Screenshot.is_input());
        assert!(enter.is_input());
    }
}
