//! The keyboard shortcuts section's text, in English and Korean.

use gpui_kit::App;
use tern_ui::text::pick;

pub struct Text {
    /// The placeholder of the search over the shortcuts.
    pub search: &'static str,
    pub reset_all: &'static str,
    pub no_shortcuts_found: fn(&str) -> String,
    /// The tooltip of a changed shortcut's button back to tern's.
    pub reset: &'static str,
    /// Beside a command whose shortcut the user changed.
    pub modified: &'static str,
    /// In place of the keys of a command with no shortcut.
    pub none: &'static str,
    /// In place of the keys while the new ones are recorded.
    pub press_keys: &'static str,
    pub recording_help: &'static str,
    pub needs_modifier: &'static str,
    pub unknown_key: &'static str,
    /// The keys pressed, and the commands that have them already.
    pub taken: fn(&str, &str) -> String,
    /// The other commands with the same keys, from a hand-edited file.
    pub also_used: fn(&str) -> String,
    pub replace: &'static str,
    pub cancel: &'static str,
}

/// The section's text in the language the window shows.
pub fn text(cx: &App) -> &'static Text {
    pick(cx, &EN, &KO)
}

static EN: Text = Text {
    search: "Search commands or keys",
    reset_all: "Reset All",
    no_shortcuts_found: |query| format!("No shortcuts found for “{query}”"),
    reset: "Reset to Default",
    modified: "Modified",
    none: "None",
    press_keys: "Press keys…",
    recording_help: "Press the new shortcut. Esc cancels.",
    needs_modifier: if cfg!(windows) {
        "Hold Ctrl, Alt, or Win with the key."
    } else if cfg!(target_os = "linux") {
        "Hold Ctrl, Alt, or Super with the key."
    } else {
        "Hold ⌘, ⌃ or ⌥ with the key."
    },
    unknown_key: "That key can't be a shortcut.",
    taken: |keys, commands| format!("{keys} is already used for {commands}."),
    also_used: |commands| format!("Also used for {commands}"),
    replace: "Replace",
    cancel: "Cancel",
};

static KO: Text = Text {
    search: "명령이나 키로 검색",
    reset_all: "모두 되돌리기",
    no_shortcuts_found: |query| format!("“{query}”에 해당하는 단축키가 없어요"),
    reset: "기본값으로 되돌리기",
    modified: "변경됨",
    none: "없음",
    press_keys: "키를 누르세요…",
    recording_help: "새 단축키를 누르세요. Esc를 누르면 취소돼요.",
    needs_modifier: if cfg!(windows) {
        "Ctrl, Alt, Win 중 하나와 함께 누르세요."
    } else if cfg!(target_os = "linux") {
        "Ctrl, Alt, Super 중 하나와 함께 누르세요."
    } else {
        "⌘, ⌃, ⌥ 중 하나와 함께 누르세요."
    },
    unknown_key: "이 키는 단축키로 쓸 수 없어요.",
    taken: |keys, commands| format!("{keys} 키는 이미 “{commands}”에 지정돼 있어요."),
    also_used: |commands| format!("“{commands}”에도 지정돼 있어요"),
    replace: "바꾸기",
    cancel: "취소",
};
