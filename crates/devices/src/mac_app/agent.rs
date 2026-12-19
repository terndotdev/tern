//! What an agent's request to the mirrored window turns into
//! (`tern_protocol::mac_app`): the window it may act on, the steps of input
//! that do it, and what the tab shares with this Mac's server.
//!
//! The server checked the request against the window it was told of; the
//! tab checks it again against the window as it is now, since the window may
//! have moved on, shrunk or lost a permission in between.

use tern_protocol::mac_app::{KeyModifier, MacAppAction, MouseButton, SharedWindow};

use super::key_code;
use super::permissions::Permissions;
use super::windows::AppWindow;

/// How many moves a drag makes between its two points, so the app sees the
/// pointer travel rather than jump.
const DRAG_MOVES: u32 = 8;

/// What an agent is told when it acts on the window while the tab is closed.
pub const TAB_CLOSED: &str =
    "The Mac app tab is closed, so no window is shared. Ask the user to open it and pick a window.";

/// What the tab shares with the server for `window`, with what macOS
/// allows tern now.
pub fn shared(window: &AppWindow, permissions: Permissions) -> SharedWindow {
    let (width, height) = window.frame.size();
    SharedWindow {
        window_id: window.id,
        pid: window.pid,
        app: window.app.clone(),
        title: window.title.clone(),
        width,
        height,
        screen_recording: permissions.screen_recording,
        accessibility: permissions.accessibility,
    }
}

/// Modifier keys held with a step.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Held {
    pub command: bool,
    pub shift: bool,
    pub option: bool,
    pub control: bool,
}

impl Held {
    fn from(modifiers: &[KeyModifier]) -> Self {
        let mut held = Self::default();
        for modifier in modifiers {
            match modifier {
                KeyModifier::Command => held.command = true,
                KeyModifier::Shift => held.shift = true,
                KeyModifier::Option => held.option = true,
                KeyModifier::Control => held.control = true,
            }
        }
        held
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pointer {
    Move,
    Down(MouseButton),
    Drag(MouseButton),
    Up(MouseButton),
}

/// One event to post to the window. Points are in the window's points from
/// its top-left corner.
#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    Pointer {
        kind: Pointer,
        at: (f64, f64),
        clicks: u8,
        held: Held,
    },
    /// Scrolls by `delta` as the scroll wheel posts it: positive moves the
    /// content down and right.
    Scroll { at: (f64, f64), delta: (f64, f64) },
    Key {
        code: u16,
        text: Option<String>,
        held: Held,
    },
}

/// What the tab does for a request.
#[derive(Debug, Clone, PartialEq)]
pub enum Plan {
    Screenshot,
    Input(Vec<Step>),
}

/// The window a request for window `asked` may act on: `mirrored`, the one
/// the tab shows now, when it is the same and macOS allows what the request
/// needs.
pub fn window_for<'a>(
    asked: u32,
    mirrored: Option<&'a AppWindow>,
    permissions: Permissions,
    action: &MacAppAction,
) -> Result<&'a AppWindow, String> {
    let Some(window) = mirrored else {
        return Err("The Mac app tab mirrors no window now. Call mac_app_status, and ask the user to pick one if none is shared.".to_owned());
    };
    if window.id != asked {
        return Err("The Mac app tab mirrors another window now. Call mac_app_status and take a screenshot before acting on it.".to_owned());
    }
    if action.is_input() && !permissions.accessibility {
        return Err("tern may not send clicks and keys. Ask the user to allow tern in System Settings > Privacy & Security > Accessibility.".to_owned());
    }
    if !action.is_input() && !permissions.screen_recording {
        return Err("tern may not record the screen, so it cannot take a picture of the window. Ask the user to allow tern in System Settings > Privacy & Security > Screen Recording.".to_owned());
    }
    Ok(window)
}

/// The steps that do `action` on a window `size` points wide and tall, or
/// why it cannot be done.
pub fn plan(action: &MacAppAction, size: (f64, f64)) -> Result<Plan, String> {
    if let Some(why) = action.check(size.0, size.1) {
        return Err(why);
    }
    let steps = match action {
        MacAppAction::Screenshot => return Ok(Plan::Screenshot),
        MacAppAction::Click {
            x,
            y,
            button,
            clicks,
            modifiers,
        } => {
            let (at, held) = ((*x, *y), Held::from(modifiers));
            let mut steps = vec![Step::Pointer {
                kind: Pointer::Move,
                at,
                clicks: 1,
                held,
            }];
            // A double click is two presses, the second counted as the
            // second click, as the window server stamps a real one.
            for click in 1..=*clicks {
                for kind in [Pointer::Down(*button), Pointer::Up(*button)] {
                    steps.push(Step::Pointer {
                        kind,
                        at,
                        clicks: click,
                        held,
                    });
                }
            }
            steps
        }
        MacAppAction::Drag {
            from_x,
            from_y,
            to_x,
            to_y,
            modifiers,
        } => {
            let held = Held::from(modifiers);
            let (from, to) = ((*from_x, *from_y), (*to_x, *to_y));
            let pointer = |kind, at| Step::Pointer {
                kind,
                at,
                clicks: 1,
                held,
            };
            let mut steps = vec![
                pointer(Pointer::Move, from),
                pointer(Pointer::Down(MouseButton::Left), from),
            ];
            steps.extend((1..=DRAG_MOVES).map(|step| {
                let along = f64::from(step) / f64::from(DRAG_MOVES);
                let at = (
                    from.0 + (to.0 - from.0) * along,
                    from.1 + (to.1 - from.1) * along,
                );
                pointer(Pointer::Drag(MouseButton::Left), at)
            }));
            steps.push(pointer(Pointer::Up(MouseButton::Left), to));
            steps
        }
        MacAppAction::Scroll {
            x,
            y,
            delta_x,
            delta_y,
        } => vec![Step::Scroll {
            at: (*x, *y),
            // The request says where to look, right and down; the wheel
            // moves the content the other way.
            delta: (-delta_x, -delta_y),
        }],
        MacAppAction::TypeText { text } => text
            .chars()
            .map(|character| match character {
                // Return and Tab as keys, so a field takes them as the
                // keys they are rather than as characters.
                '\n' => key("enter", Held::default()),
                '\t' => key("tab", Held::default()),
                character => {
                    let (code, text) = typed_key(character);
                    Ok(Step::Key {
                        code,
                        text: Some(text),
                        held: Held::default(),
                    })
                }
            })
            .collect::<Result<_, _>>()?,
        MacAppAction::PressKey {
            key: name,
            modifiers,
        } => {
            vec![key(&name.to_lowercase(), Held::from(modifiers))?]
        }
    };
    Ok(Plan::Input(steps))
}

fn key(name: &str, held: Held) -> Result<Step, String> {
    let code = key_code(name).ok_or_else(|| {
        format!("There is no key named {name:?}. Pass a letter, digit or symbol, or enter, escape, tab, space, backspace, delete, left, right, up, down, home, end, pageup, pagedown, or f1 to f12.")
    })?;
    Ok(Step::Key {
        code,
        text: None,
        held,
    })
}

/// The key that types `character` and the text it sends: the key with that
/// character on it when there is one, so an app that reads key codes sees
/// the usual key, with the character itself whatever the keyboard layout.
pub fn typed_key(character: char) -> (u16, String) {
    let text = character.to_string();
    let code = key_code(&text.to_lowercase()).unwrap_or_default();
    (code, text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mac_app::windows::Frame;

    const SIZE: (f64, f64) = (800., 600.);
    const ALLOWED: Permissions = Permissions {
        screen_recording: true,
        accessibility: true,
    };

    fn window(id: u32) -> AppWindow {
        AppWindow {
            id,
            pid: 7,
            app: "Notes".into(),
            title: "Untitled".into(),
            layer: 0,
            on_screen: true,
            frame: Frame {
                x: 100.,
                y: 50.,
                width: 800.,
                height: 600.,
            },
        }
    }

    fn input(action: MacAppAction) -> Vec<Step> {
        match plan(&action, SIZE) {
            Ok(Plan::Input(steps)) => steps,
            other => panic!("expected input, got {other:?}"),
        }
    }

    #[test]
    fn a_request_acts_only_on_the_window_the_tab_mirrors_now() {
        let mirrored = window(9);
        let click = MacAppAction::PressKey {
            key: "a".into(),
            modifiers: Vec::new(),
        };
        assert!(window_for(9, Some(&mirrored), ALLOWED, &click).is_ok());
        assert!(window_for(9, None, ALLOWED, &click).is_err());
        assert!(window_for(8, Some(&mirrored), ALLOWED, &click).is_err());
        let no_input = Permissions {
            accessibility: false,
            ..ALLOWED
        };
        assert!(window_for(9, Some(&mirrored), no_input, &click).is_err());
        assert!(window_for(9, Some(&mirrored), no_input, &MacAppAction::Screenshot).is_ok());
        let no_pictures = Permissions {
            screen_recording: false,
            ..ALLOWED
        };
        assert!(window_for(9, Some(&mirrored), no_pictures, &MacAppAction::Screenshot).is_err());
    }

    #[test]
    fn a_window_that_shrank_refuses_a_point_it_no_longer_has() {
        let click = MacAppAction::Click {
            x: 700.,
            y: 10.,
            button: MouseButton::Left,
            clicks: 1,
            modifiers: Vec::new(),
        };
        assert!(plan(&click, SIZE).is_ok());
        assert!(plan(&click, (600., 600.)).is_err());
    }

    #[test]
    fn a_double_click_counts_its_second_press() {
        let steps = input(MacAppAction::Click {
            x: 10.,
            y: 20.,
            button: MouseButton::Right,
            clicks: 2,
            modifiers: vec![KeyModifier::Command],
        });
        let held = Held {
            command: true,
            ..Held::default()
        };
        let pointer = |kind, clicks| Step::Pointer {
            kind,
            at: (10., 20.),
            clicks,
            held,
        };
        let right = MouseButton::Right;
        assert_eq!(
            steps,
            vec![
                pointer(Pointer::Move, 1),
                pointer(Pointer::Down(right), 1),
                pointer(Pointer::Up(right), 1),
                pointer(Pointer::Down(right), 2),
                pointer(Pointer::Up(right), 2),
            ]
        );
    }

    #[test]
    fn a_drag_travels_to_its_end_before_letting_go() {
        let steps = input(MacAppAction::Drag {
            from_x: 0.,
            from_y: 0.,
            to_x: 80.,
            to_y: 40.,
            modifiers: Vec::new(),
        });
        assert_eq!(steps.len(), 2 + DRAG_MOVES as usize + 1);
        assert!(matches!(
            steps[1],
            Step::Pointer {
                kind: Pointer::Down(MouseButton::Left),
                at: (0., 0.),
                ..
            }
        ));
        assert!(matches!(
            steps[2],
            Step::Pointer {
                kind: Pointer::Drag(MouseButton::Left),
                at: (10., 5.),
                ..
            }
        ));
        assert!(matches!(
            steps.last(),
            Some(Step::Pointer {
                kind: Pointer::Up(MouseButton::Left),
                at: (80., 40.),
                ..
            })
        ));
    }

    #[test]
    fn scrolling_down_moves_the_content_up() {
        let steps = input(MacAppAction::Scroll {
            x: 5.,
            y: 5.,
            delta_x: 0.,
            delta_y: 120.,
        });
        assert_eq!(
            steps,
            vec![Step::Scroll {
                at: (5., 5.),
                delta: (-0., -120.),
            }]
        );
    }

    #[test]
    fn typed_text_sends_each_character_with_return_and_tab_as_keys() {
        let steps = input(MacAppAction::TypeText {
            text: "a한\n\t".into(),
        });
        let typed = |code, text: &str| Step::Key {
            code,
            text: Some(text.into()),
            held: Held::default(),
        };
        let pressed = |code| Step::Key {
            code,
            text: None,
            held: Held::default(),
        };
        assert_eq!(
            steps,
            vec![typed(0, "a"), typed(0, "한"), pressed(36), pressed(48)]
        );
        // An upper-case letter goes on its key, with its own text.
        assert_eq!(typed_key('S'), (1, "S".into()));
    }

    #[test]
    fn a_pressed_key_must_be_one_tern_knows() {
        let save = input(MacAppAction::PressKey {
            key: "S".into(),
            modifiers: vec![KeyModifier::Command, KeyModifier::Shift],
        });
        assert_eq!(
            save,
            vec![Step::Key {
                code: 1,
                text: None,
                held: Held {
                    command: true,
                    shift: true,
                    ..Held::default()
                },
            }]
        );
        let unknown = MacAppAction::PressKey {
            key: "hyper".into(),
            modifiers: Vec::new(),
        };
        assert!(plan(&unknown, SIZE).is_err_and(|why| why.contains("hyper")));
    }

    #[test]
    fn the_tab_shares_the_window_with_what_macos_allows() {
        let shared = shared(
            &window(9),
            Permissions {
                screen_recording: true,
                accessibility: false,
            },
        );
        assert_eq!(
            (shared.window_id, shared.width, shared.height),
            (9, 800., 600.)
        );
        assert!(shared.screen_recording && !shared.accessibility);
    }
}
