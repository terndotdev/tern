//! Keyboard shortcuts: tern's defaults with the user's changes over them.
//!
//! A shortcut is written as GPUI writes one, the modifiers and then the key
//! joined by `-` (`cmd-shift-f`), and shown as the desktop shows one. The
//! commands and their defaults live with the app's actions. This module
//! merges them with what the user changed, finds the commands a shortcut
//! would collide with, and reads and writes the changes in the settings.

use std::collections::BTreeMap;

use serde_json::{Map, Value};

/// One keystroke: the modifiers held and the key pressed.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Keys {
    pub cmd: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    /// The Fn key, held with a key that is not a function key itself.
    pub function: bool,
    /// The key, as GPUI names it: a lowercase character, or a name such as
    /// `enter`, `escape`, `up` or `f5`.
    pub key: String,
}

/// The keys with names, other than the function keys.
const NAMED_KEYS: [&str; 15] = [
    "enter",
    "escape",
    "tab",
    "space",
    "backspace",
    "delete",
    "insert",
    "up",
    "down",
    "left",
    "right",
    "home",
    "end",
    "pageup",
    "pagedown",
];

/// `key` as GPUI names it, when it is a key a shortcut can use.
fn key_name(key: &str) -> Option<String> {
    let key = key.to_lowercase();
    let key = match key.as_str() {
        "esc" => "escape".to_owned(),
        "return" => "enter".to_owned(),
        _ => key,
    };
    let mut chars = key.chars();
    let single = match (chars.next(), chars.next()) {
        (Some(only), None) => Some(only),
        _ => None,
    };
    let known = match single {
        Some(only) => only.is_ascii_graphic(),
        None => NAMED_KEYS.contains(&key.as_str()) || function_key(&key),
    };
    known.then_some(key)
}

/// Whether `key` is one of F1 to F20.
fn function_key(key: &str) -> bool {
    key.strip_prefix('f')
        .and_then(|number| number.parse::<u8>().ok())
        .is_some_and(|number| (1..=20).contains(&number) && !key.starts_with("f0"))
}

impl Keys {
    /// The keystroke `text` names, written as GPUI writes one: modifiers in
    /// any order, then the key, joined by `-`. `None` when it names a
    /// modifier tern does not know, a key it cannot bind, or more than one
    /// keystroke.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        if text.is_empty() || text.contains(char::is_whitespace) {
            return None;
        }
        // The minus key ends the text with a second `-`.
        let (modifiers, key) = if let Some(modifiers) = text.strip_suffix("--") {
            (modifiers, "-")
        } else if text == "-" {
            ("", "-")
        } else {
            text.rsplit_once('-').unwrap_or(("", text))
        };
        let mut keys = Keys {
            cmd: false,
            ctrl: false,
            alt: false,
            shift: false,
            function: false,
            key: key_name(key)?,
        };
        if !modifiers.is_empty() {
            for modifier in modifiers.split('-') {
                let held = match modifier.to_lowercase().as_str() {
                    "cmd" | "command" | "super" => &mut keys.cmd,
                    "ctrl" | "control" => &mut keys.ctrl,
                    "alt" | "option" => &mut keys.alt,
                    "shift" => &mut keys.shift,
                    "fn" => &mut keys.function,
                    _ => return None,
                };
                *held = true;
            }
        }
        Some(keys)
    }

    /// What a search for a shortcut names, written loosely: `cmd+shift+f`,
    /// `shift cmd f` and `⇧⌘F` all find `cmd-shift-f`.
    pub fn from_query(query: &str) -> Option<Self> {
        let mut text = String::new();
        for c in query.trim().chars() {
            match c {
                '⌘' => text.push_str("cmd-"),
                '⌃' => text.push_str("ctrl-"),
                '⌥' => text.push_str("alt-"),
                '⇧' => text.push_str("shift-"),
                '+' => text.push('-'),
                c if c.is_whitespace() => text.push('-'),
                c => text.push(c),
            }
        }
        // `⌘ K` and `cmd + k` leave doubled joins behind.
        while text.contains("--") && !text.ends_with("--") {
            text = text.replacen("--", "-", 1);
        }
        Self::parse(&text)
    }

    /// The keystroke written as tern saves it and GPUI reads it:
    /// `cmd-ctrl-alt-shift-fn-key`.
    pub fn unparse(&self) -> String {
        let mut text = String::new();
        for (held, name) in [
            (self.cmd, "cmd-"),
            (self.ctrl, "ctrl-"),
            (self.alt, "alt-"),
            (self.shift, "shift-"),
            (self.function, "fn-"),
        ] {
            if held {
                text.push_str(name);
            }
        }
        text.push_str(&self.key);
        text
    }

    /// The keystroke as this desktop shows it. On macOS the modifiers are in
    /// order ⌃⌥⇧⌘, then the key, as `⇧⌘F`. Escape reads `Esc`, since its
    /// symbol looks like a reset arrow beside the list's reset buttons.
    pub fn symbols(&self) -> String {
        if cfg!(target_os = "linux") {
            let mut text = String::new();
            for (held, name) in [
                (self.ctrl, "Ctrl+"),
                (self.alt, "Alt+"),
                (self.shift, "Shift+"),
                (self.cmd, "Super+"),
                (self.function, "Fn+"),
            ] {
                if held {
                    text.push_str(name);
                }
            }
            match self.key.as_str() {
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
            return text;
        }
        let mut text = String::new();
        if self.function {
            text.push_str("fn");
        }
        for (held, symbol) in [
            (self.ctrl, '⌃'),
            (self.alt, '⌥'),
            (self.shift, '⇧'),
            (self.cmd, '⌘'),
        ] {
            if held {
                text.push(symbol);
            }
        }
        let key = match self.key.as_str() {
            "enter" => "⏎",
            "escape" => "Esc",
            "tab" => "⇥",
            "backspace" => "⌫",
            "delete" => "⌦",
            "up" => "↑",
            "down" => "↓",
            "left" => "←",
            "right" => "→",
            "space" => "Space",
            "insert" => "Insert",
            "home" => "Home",
            "end" => "End",
            "pageup" => "Page Up",
            "pagedown" => "Page Down",
            key => {
                text.push_str(&key.to_uppercase());
                return text;
            }
        };
        text.push_str(key);
        text
    }

    /// Whether the user can give a command this keystroke: one held with
    /// Command/Super, Ctrl or Alt, or a function key.
    pub fn is_assignable(&self) -> bool {
        self.cmd || self.ctrl || self.alt || function_key(&self.key)
    }
}

/// A command tern binds a shortcut to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Command {
    /// What the settings file calls it, as upstream names its commands, such
    /// as `sidebar.toggle`.
    pub id: &'static str,
    /// The shortcut tern gives it, written as [`Keys::parse`] reads one.
    pub default: Option<&'static str>,
    /// The GPUI key context it works in, or `None` for anywhere.
    pub context: Option<&'static str>,
}

impl Command {
    pub fn default_keys(&self) -> Option<Keys> {
        self.default.and_then(Keys::parse)
    }
}

/// Key contexts that keep the keys they bind over a command that works
/// anywhere, as a text field keeps its own. GPUI gives the key to the
/// binding in the deeper context.
const KEEPS_ITS_KEYS: [&str; 1] = [tern_terminal_view::CONTEXT];

/// Whether two commands that work in these key contexts can be reached by
/// the same keystroke: both in the same place, or one anywhere and the other
/// in a place that does not keep its keys.
fn overlaps(left: Option<&str>, right: Option<&str>) -> bool {
    match (left, right) {
        (Some(left), Some(right)) => left == right,
        (None, Some(context)) | (Some(context), None) => !KEEPS_ITS_KEYS.contains(&context),
        (None, None) => true,
    }
}

/// A command with the shortcut it has now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Binding {
    pub command: Command,
    /// `None` while it has no shortcut.
    pub keys: Option<Keys>,
    /// Whether the user changed it from tern's default.
    pub changed: bool,
}

/// The shortcuts the user changed, by command id: the keys they chose, or
/// `None` for a command they took the shortcut from. A command that is as
/// tern made it has no entry.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Overrides(BTreeMap<String, Option<Keys>>);

impl Overrides {
    /// The changes saved in `value`, an object of command ids to shortcuts,
    /// or `null` for none. An entry for a command tern does not have, or
    /// with keys it cannot read, is left out, so that command keeps its
    /// default.
    pub fn read(value: Option<&Value>, commands: &[Command]) -> Self {
        let mut overrides = Overrides::default();
        let Some(Value::Object(entries)) = value else {
            return overrides;
        };
        for (id, keys) in entries {
            let Some(command) = commands.iter().find(|command| command.id == id) else {
                continue;
            };
            let keys = match keys {
                Value::Null => None,
                Value::String(text) => match Keys::parse(text) {
                    Some(keys) => Some(keys),
                    None => continue,
                },
                _ => continue,
            };
            // A saved, explicit shortcut can equal the new default after a
            // platform change. Keep it explicit so it still wins conflicts.
            overrides.0.insert(command.id.to_owned(), keys);
        }
        overrides
    }

    /// The changes as the settings file keeps them.
    pub fn write(&self) -> Value {
        Value::Object(
            self.0
                .iter()
                .map(|(id, keys)| {
                    let keys = keys
                        .as_ref()
                        .map_or(Value::Null, |keys| Value::String(keys.unparse()));
                    (id.clone(), keys)
                })
                .collect::<Map<_, _>>(),
        )
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Records that `command` has `keys` now, forgetting the change when it
    /// is tern's default.
    fn set(&mut self, command: &Command, keys: Option<Keys>) {
        if keys == command.default_keys() {
            self.0.remove(command.id);
        } else {
            self.0.insert(command.id.to_owned(), keys);
        }
    }

    /// Gives the command `id` the shortcut `keys`, or none. When another
    /// command already has it, this changes nothing and fails with those
    /// commands, unless `replace` takes the shortcut from them.
    pub fn assign(
        &mut self,
        commands: &[Command],
        id: &str,
        keys: Option<Keys>,
        replace: bool,
    ) -> Result<(), Vec<&'static str>> {
        let Some(command) = commands.iter().find(|command| command.id == id) else {
            return Ok(());
        };
        if let Some(keys) = &keys {
            let taken = conflicts(&resolve(commands, self), id, keys);
            if !taken.is_empty() {
                if !replace {
                    return Err(taken);
                }
                for other in commands.iter().filter(|other| taken.contains(&other.id)) {
                    self.set(other, None);
                }
            }
        }
        self.set(command, keys);
        Ok(())
    }

    /// Gives the command `id` its default shortcut back, as
    /// [`Overrides::assign`] gives one.
    pub fn reset(
        &mut self,
        commands: &[Command],
        id: &str,
        replace: bool,
    ) -> Result<(), Vec<&'static str>> {
        let default = commands
            .iter()
            .find(|command| command.id == id)
            .and_then(Command::default_keys);
        self.assign(commands, id, default, replace)
    }

    /// Gives every command its default shortcut back.
    pub fn reset_all(&mut self) {
        self.0.clear();
    }
}

/// Every command with the shortcut it has now: the user's where they changed
/// it, else tern's default when a saved override leaves it available.
pub fn resolve(commands: &[Command], overrides: &Overrides) -> Vec<Binding> {
    commands
        .iter()
        .map(|command| match overrides.0.get(command.id) {
            Some(keys) => Binding {
                command: *command,
                keys: keys.clone(),
                changed: true,
            },
            None => Binding {
                command: *command,
                keys: command.default_keys().filter(|keys| {
                    !commands.iter().any(|other| {
                        command.id != other.id
                            && overlaps(command.context, other.context)
                            && overrides.0.get(other.id).and_then(Option::as_ref) == Some(keys)
                    })
                }),
                changed: false,
            },
        })
        .collect()
}

/// The other commands that `keys` would also run where the command `id`
/// works, in the order of `bindings`.
pub fn conflicts(bindings: &[Binding], id: &str, keys: &Keys) -> Vec<&'static str> {
    let context = bindings
        .iter()
        .find(|binding| binding.command.id == id)
        .and_then(|binding| binding.command.context);
    bindings
        .iter()
        .filter(|binding| {
            binding.command.id != id
                && binding.keys.as_ref() == Some(keys)
                && overlaps(binding.command.context, context)
        })
        .map(|binding| binding.command.id)
        .collect()
}

/// Whether a search for `query` finds the command shown as `label`: every
/// word of it in the label or the id, or the query naming its shortcut, in
/// part as written or shown (`cmd-k`, `⌘K`) or whole in any spelling
/// (`cmd+k`).
pub fn matches(query: &str, label: &str, binding: &Binding) -> bool {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return true;
    }
    let texts = [label.to_lowercase(), binding.command.id.to_lowercase()];
    if query
        .split_whitespace()
        .all(|word| texts.iter().any(|text| text.contains(word)))
    {
        return true;
    }
    let Some(keys) = &binding.keys else {
        return false;
    };
    keys.unparse().contains(&query)
        || keys.symbols().to_lowercase().contains(&query)
        || Keys::from_query(&query).as_ref() == Some(keys)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const COMMANDS: [Command; 6] = [
        Command {
            id: "sidebar.toggle",
            default: Some("cmd-b"),
            context: None,
        },
        Command {
            id: "commandPalette.toggle",
            default: Some("cmd-k"),
            context: None,
        },
        Command {
            id: "thread.undo",
            default: Some("cmd-z"),
            context: Some("Workspace"),
        },
        Command {
            id: "settings.close",
            default: Some("escape"),
            context: Some("Settings"),
        },
        Command {
            id: "docker.toggle",
            default: None,
            context: None,
        },
        Command {
            id: "terminal.clear",
            default: Some("cmd-k"),
            context: Some(tern_terminal_view::CONTEXT),
        },
    ];

    fn keys(text: &str) -> Keys {
        Keys::parse(text).unwrap()
    }

    fn shortcut_of(overrides: &Overrides, id: &str) -> Option<String> {
        resolve(&COMMANDS, overrides)
            .into_iter()
            .find(|binding| binding.command.id == id)
            .and_then(|binding| binding.keys)
            .map(|keys| keys.unparse())
    }

    #[test]
    fn shortcuts_read_and_write_as_gpui_writes_them() {
        let find = keys("cmd-shift-f");
        assert!(find.cmd && find.shift && !find.ctrl && !find.alt);
        assert_eq!(find.key, "f");
        assert_eq!(find.unparse(), "cmd-shift-f");
        // Any order and case reads the same, and writes the one way.
        assert_eq!(keys("Shift-CMD-F"), find);
        assert_eq!(
            keys("ctrl-alt-shift-cmd-fn-x").unparse(),
            "cmd-ctrl-alt-shift-fn-x"
        );
        assert_eq!(keys("cmd-[").key, "[");
        assert_eq!(keys("cmd-,").key, ",");
        assert_eq!(keys("cmd--").key, "-");
        assert_eq!(keys("cmd--").unparse(), "cmd--");
        assert_eq!(keys("cmd-esc").key, "escape");
        assert_eq!(keys("cmd-return").key, "enter");
        assert_eq!(keys("f5").key, "f5");
    }

    #[test]
    fn unknown_or_several_keystrokes_do_not_read() {
        for text in [
            "",
            "   ",
            "cmd-",
            "hyper-k",
            "cmd-shift",
            "cmd-k cmd-s",
            "cmd-ㅋ",
            "cmd-f21",
            "cmd-f0",
            "cmd-nope",
        ] {
            assert_eq!(Keys::parse(text), None, "{text:?}");
        }
    }

    #[cfg(not(target_os = "linux"))]
    #[test]
    fn shortcuts_show_as_macos_shows_them() {
        assert_eq!(keys("cmd-shift-f").symbols(), "⇧⌘F");
        assert_eq!(keys("ctrl-alt-shift-cmd-k").symbols(), "⌃⌥⇧⌘K");
        assert_eq!(keys("cmd-,").symbols(), "⌘,");
        assert_eq!(keys("cmd-shift-[").symbols(), "⇧⌘[");
        assert_eq!(keys("cmd-shift-enter").symbols(), "⇧⌘⏎");
        assert_eq!(keys("escape").symbols(), "Esc");
        assert_eq!(keys("alt-up").symbols(), "⌥↑");
        assert_eq!(keys("cmd-pagedown").symbols(), "⌘Page Down");
        assert_eq!(keys("fn-cmd-f").symbols(), "fn⌘F");
        assert_eq!(keys("f12").symbols(), "F12");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn shortcuts_use_linux_names_without_changing_the_saved_keys() {
        assert_eq!(keys("ctrl-shift-f").symbols(), "Ctrl+Shift+F");
        assert_eq!(keys("ctrl-enter").symbols(), "Ctrl+Enter");
        assert_eq!(keys("ctrl-pagedown").symbols(), "Ctrl+Page Down");
        assert_eq!(keys("cmd-p").symbols(), "Super+P");
        assert_eq!(keys("super-p").unparse(), "cmd-p");
        assert_eq!(Keys::from_query("Ctrl+Shift+F"), Some(keys("ctrl-shift-f")));
    }

    #[test]
    fn a_search_names_a_shortcut_in_any_spelling() {
        let find = Some(keys("cmd-shift-f"));
        assert_eq!(Keys::from_query("cmd+shift+f"), find);
        assert_eq!(Keys::from_query("shift cmd f"), find);
        assert_eq!(Keys::from_query("⇧⌘F"), find);
        assert_eq!(Keys::from_query("⌘ ⇧ f"), find);
        assert_eq!(Keys::from_query("cmd + shift + f"), find);
        assert_eq!(Keys::from_query("⌘-"), Some(keys("cmd--")));
        assert_eq!(Keys::from_query("sidebar"), None);
    }

    #[test]
    fn only_shortcuts_that_leave_typing_alone_are_assignable() {
        assert!(keys("cmd-k").is_assignable());
        assert!(keys("ctrl-tab").is_assignable());
        assert!(keys("alt-up").is_assignable());
        assert!(keys("f5").is_assignable());
        assert!(!keys("k").is_assignable());
        assert!(!keys("shift-k").is_assignable());
        assert!(!keys("escape").is_assignable());
        assert!(!keys("enter").is_assignable());
    }

    #[test]
    fn changes_go_over_the_defaults() {
        let mut overrides = Overrides::default();
        let bindings = resolve(&COMMANDS, &overrides);
        assert!(bindings.iter().all(|binding| !binding.changed));
        assert_eq!(
            shortcut_of(&overrides, "sidebar.toggle").as_deref(),
            Some("cmd-b")
        );
        assert_eq!(shortcut_of(&overrides, "docker.toggle"), None);

        overrides
            .assign(
                &COMMANDS,
                "sidebar.toggle",
                Some(keys("cmd-shift-b")),
                false,
            )
            .unwrap();
        overrides
            .assign(&COMMANDS, "docker.toggle", Some(keys("cmd-shift-d")), false)
            .unwrap();
        overrides
            .assign(&COMMANDS, "commandPalette.toggle", None, false)
            .unwrap();
        let bindings = resolve(&COMMANDS, &overrides);
        let changed: Vec<_> = bindings
            .iter()
            .filter(|binding| binding.changed)
            .map(|binding| binding.command.id)
            .collect();
        assert_eq!(
            changed,
            ["sidebar.toggle", "commandPalette.toggle", "docker.toggle"]
        );
        assert_eq!(
            shortcut_of(&overrides, "sidebar.toggle").as_deref(),
            Some("cmd-shift-b")
        );
        assert_eq!(
            shortcut_of(&overrides, "docker.toggle").as_deref(),
            Some("cmd-shift-d")
        );
        assert_eq!(shortcut_of(&overrides, "commandPalette.toggle"), None);
        assert_eq!(
            shortcut_of(&overrides, "thread.undo").as_deref(),
            Some("cmd-z")
        );
    }

    #[test]
    fn choosing_the_default_again_forgets_the_change() {
        let mut overrides = Overrides::default();
        overrides
            .assign(
                &COMMANDS,
                "sidebar.toggle",
                Some(keys("cmd-shift-b")),
                false,
            )
            .unwrap();
        overrides
            .assign(&COMMANDS, "sidebar.toggle", Some(keys("cmd-b")), false)
            .unwrap();
        assert!(overrides.is_empty());
        // No shortcut is the default of a command that has none.
        overrides
            .assign(&COMMANDS, "docker.toggle", None, false)
            .unwrap();
        assert!(overrides.is_empty());
    }

    #[test]
    fn a_shortcut_in_use_conflicts_where_both_commands_work() {
        let bindings = resolve(&COMMANDS, &Overrides::default());
        assert_eq!(
            conflicts(&bindings, "docker.toggle", &keys("cmd-k")),
            ["commandPalette.toggle"]
        );
        // A command never conflicts with itself.
        assert!(conflicts(&bindings, "commandPalette.toggle", &keys("cmd-k")).is_empty());
        assert!(conflicts(&bindings, "docker.toggle", &keys("cmd-shift-k")).is_empty());
        // One that works anywhere meets one that works in a context.
        assert_eq!(
            conflicts(&bindings, "docker.toggle", &keys("cmd-z")),
            ["thread.undo"]
        );
        // Two that work in different contexts never meet.
        let mut overrides = Overrides::default();
        let error = overrides.assign(&COMMANDS, "thread.undo", Some(keys("escape")), false);
        assert_eq!(error, Ok(()));
    }

    #[test]
    fn a_focused_terminal_keeps_its_keys_from_one_that_works_anywhere() {
        let bindings = resolve(&COMMANDS, &Overrides::default());
        assert!(conflicts(&bindings, "terminal.clear", &keys("cmd-k")).is_empty());
        assert!(conflicts(&bindings, "commandPalette.toggle", &keys("cmd-k")).is_empty());
        // Another command that works anywhere still meets the palette.
        assert_eq!(
            conflicts(&bindings, "docker.toggle", &keys("cmd-k")),
            ["commandPalette.toggle"]
        );
    }

    #[test]
    fn a_conflict_changes_nothing_unless_replaced() {
        let mut overrides = Overrides::default();
        let taken = overrides.assign(&COMMANDS, "docker.toggle", Some(keys("cmd-k")), false);
        assert_eq!(taken, Err(vec!["commandPalette.toggle"]));
        assert!(overrides.is_empty());

        overrides
            .assign(&COMMANDS, "docker.toggle", Some(keys("cmd-k")), true)
            .unwrap();
        assert_eq!(
            shortcut_of(&overrides, "docker.toggle").as_deref(),
            Some("cmd-k")
        );
        assert_eq!(shortcut_of(&overrides, "commandPalette.toggle"), None);
        let bindings = resolve(&COMMANDS, &overrides);
        assert!(bindings.iter().all(|binding| {
            binding
                .keys
                .as_ref()
                .is_none_or(|keys| conflicts(&bindings, binding.command.id, keys).is_empty())
        }));
    }

    #[test]
    fn resetting_gives_the_default_back() {
        let mut overrides = Overrides::default();
        overrides
            .assign(
                &COMMANDS,
                "sidebar.toggle",
                Some(keys("cmd-shift-b")),
                false,
            )
            .unwrap();
        overrides
            .assign(&COMMANDS, "docker.toggle", Some(keys("cmd-k")), true)
            .unwrap();
        overrides.reset(&COMMANDS, "sidebar.toggle", false).unwrap();
        assert_eq!(
            shortcut_of(&overrides, "sidebar.toggle").as_deref(),
            Some("cmd-b")
        );

        // The palette's default is with Docker now, so it asks first.
        let taken = overrides.reset(&COMMANDS, "commandPalette.toggle", false);
        assert_eq!(taken, Err(vec!["docker.toggle"]));
        overrides
            .reset(&COMMANDS, "commandPalette.toggle", true)
            .unwrap();
        assert_eq!(
            shortcut_of(&overrides, "commandPalette.toggle").as_deref(),
            Some("cmd-k")
        );
        assert_eq!(shortcut_of(&overrides, "docker.toggle"), None);
        assert!(overrides.is_empty());

        overrides
            .assign(&COMMANDS, "sidebar.toggle", None, false)
            .unwrap();
        overrides
            .assign(&COMMANDS, "thread.undo", Some(keys("cmd-shift-z")), false)
            .unwrap();
        overrides.reset_all();
        assert!(overrides.is_empty());
        assert_eq!(
            resolve(&COMMANDS, &overrides),
            resolve(&COMMANDS, &Overrides::default())
        );
    }

    #[test]
    fn changes_save_and_read_back() {
        let mut overrides = Overrides::default();
        overrides
            .assign(
                &COMMANDS,
                "sidebar.toggle",
                Some(keys("shift-cmd-b")),
                false,
            )
            .unwrap();
        overrides
            .assign(&COMMANDS, "commandPalette.toggle", None, false)
            .unwrap();
        let saved = overrides.write();
        assert_eq!(
            saved,
            json!({"commandPalette.toggle": null, "sidebar.toggle": "cmd-shift-b"})
        );
        assert_eq!(Overrides::read(Some(&saved), &COMMANDS), overrides);
        assert_eq!(Overrides::default().write(), json!({}));
    }

    #[test]
    fn a_saved_entry_tern_cannot_use_keeps_the_default() {
        let saved = json!({
            "sidebar.toggle": "cmd-hyper-b",
            "commandPalette.toggle": 7,
            "thread.undo": "cmd-z",
            "docker.toggle": null,
            "gone.command": "cmd-g",
            "settings.close": "cmd-.",
        });
        let overrides = Overrides::read(Some(&saved), &COMMANDS);
        assert_eq!(
            overrides.write(),
            json!({"settings.close": "cmd-.", "thread.undo": "cmd-z", "docker.toggle": null})
        );
        assert_eq!(
            shortcut_of(&overrides, "sidebar.toggle").as_deref(),
            Some("cmd-b")
        );
        assert_eq!(
            shortcut_of(&overrides, "commandPalette.toggle").as_deref(),
            Some("cmd-k")
        );
        for value in [json!("cmd-b"), json!([1]), Value::Null] {
            assert!(Overrides::read(Some(&value), &COMMANDS).is_empty());
        }
        assert!(Overrides::read(None, &COMMANDS).is_empty());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn new_linux_defaults_yield_to_saved_shortcuts() {
        let commands = crate::keymap::commands();
        let defaults = resolve(commands, &Overrides::default());
        let shortcut = |bindings: &[Binding], id: &str| {
            bindings
                .iter()
                .find(|binding| binding.command.id == id)
                .and_then(|binding| binding.keys.as_ref())
                .map(Keys::unparse)
        };
        assert_eq!(
            shortcut(&defaults, "commandPalette.toggle"),
            Some("ctrl-k".into())
        );

        let saved = json!({
            "sidebar.toggle": "ctrl-k",
            "settings.open": "cmd-,",
            "chat.new": null,
        });
        let mut overrides = Overrides::read(Some(&saved), commands);
        assert_eq!(overrides.write(), saved);
        let bindings = resolve(commands, &overrides);
        assert_eq!(shortcut(&bindings, "sidebar.toggle"), Some("ctrl-k".into()));
        assert_eq!(shortcut(&bindings, "commandPalette.toggle"), None);
        assert_eq!(shortcut(&bindings, "settings.open"), Some("cmd-,".into()));
        assert_eq!(shortcut(&bindings, "chat.new"), None);

        overrides.reset(commands, "sidebar.toggle", false).unwrap();
        let bindings = resolve(commands, &overrides);
        assert_eq!(
            shortcut(&bindings, "commandPalette.toggle"),
            Some("ctrl-k".into())
        );
    }

    #[test]
    fn a_search_finds_commands_by_name_or_by_keys() {
        let bindings = resolve(&COMMANDS, &Overrides::default());
        let palette = &bindings[1];
        let docker = &bindings[4];
        assert!(matches("", "Command Palette", palette));
        assert!(matches("palette", "Command Palette", palette));
        assert!(matches("command PAL", "Command Palette", palette));
        assert!(matches("commandPalette", "Command Palette", palette));
        assert!(matches("명령", "명령 팔레트", palette));
        assert!(matches("cmd-k", "Command Palette", palette));
        let display = if cfg!(target_os = "linux") {
            "Super+K"
        } else {
            "⌘K"
        };
        assert!(matches(display, "Command Palette", palette));
        assert!(matches("cmd+k", "Command Palette", palette));
        let modifier = if cfg!(target_os = "linux") {
            "Super"
        } else {
            "⌘"
        };
        assert!(matches(modifier, "Command Palette", palette));
        assert!(!matches("cmd+j", "Command Palette", palette));
        assert!(!matches("sidebar", "Command Palette", palette));
        // A command with no shortcut is found by its name only.
        assert!(matches("docker", "Toggle Docker", docker));
        assert!(!matches("⌘", "Toggle Docker", docker));
    }
}
