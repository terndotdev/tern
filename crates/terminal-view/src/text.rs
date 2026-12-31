//! The terminal views' text, in English and Korean. `docs/l10n.md` governs
//! how it reads.

use gpui_kit::App;
use tern_l10n::Locale;

/// The terminal views' text in the language the window shows.
pub fn t(cx: &App) -> &'static Text {
    tern_ui::text::pick(cx, &EN, &KO)
}

/// The terminal views' text in `locale`.
pub fn text(locale: Locale) -> &'static Text {
    tern_l10n::pick(locale, &EN, &KO)
}

/// The terminal drawer under the conversation, its commands and its screen.
pub struct Text {
    pub terminal: &'static str,
    pub toggle_terminal: &'static str,
    pub hide_terminal: &'static str,
    pub new_terminal: &'static str,
    pub close_terminal: &'static str,
    pub next_terminal: &'static str,
    pub previous_terminal: &'static str,
    pub clear_terminal: &'static str,
    pub terminal_n: fn(u32) -> String,
    pub terminal_failed: &'static str,
    /// The project's folder is not there, by its path.
    pub folder_missing: fn(&str) -> String,
    pub change_folder: &'static str,
    pub find_in_terminal: &'static str,
    pub move_to_panel: &'static str,
    pub move_to_drawer: &'static str,
    pub terminal_to_tools: &'static str,
    pub terminal_to_drawer: &'static str,
    pub shortcut_group_terminal: &'static str,
}

static EN: Text = Text {
    terminal: "Terminal",
    toggle_terminal: "Toggle Terminal",
    hide_terminal: "Hide Terminal",
    new_terminal: "New Terminal",
    close_terminal: "Close Terminal",
    next_terminal: "Next Terminal",
    previous_terminal: "Previous Terminal",
    clear_terminal: "Clear Terminal",
    terminal_n: |n| format!("Terminal {n}"),
    terminal_failed: "The terminal could not start",
    folder_missing: |folder| {
        format!("The project's folder is not at {folder}.\nIf you moved it, pick where it is now.")
    },
    change_folder: "Change Folder",
    find_in_terminal: "Find in terminal",
    move_to_panel: "Move to Right Panel",
    move_to_drawer: "Move to Bottom",
    terminal_to_tools: "Move to Tool Panel",
    terminal_to_drawer: "Move to Terminal Drawer",
    shortcut_group_terminal: "Terminal",
};

static KO: Text = Text {
    terminal: "터미널",
    toggle_terminal: "터미널 보기/숨기기",
    hide_terminal: "터미널 숨기기",
    new_terminal: "새 터미널",
    close_terminal: "터미널 닫기",
    next_terminal: "다음 터미널",
    previous_terminal: "이전 터미널",
    clear_terminal: "터미널 지우기",
    terminal_n: |n| format!("터미널 {n}"),
    terminal_failed: "터미널을 시작하지 못했어요",
    folder_missing: |folder| {
        format!("프로젝트 폴더가 없어요: {folder}\n폴더를 옮겼다면 새 위치를 선택해 주세요.")
    },
    change_folder: "폴더 변경",
    find_in_terminal: "터미널에서 찾기",
    move_to_panel: "오른쪽 패널로 옮기기",
    move_to_drawer: "아래로 옮기기",
    terminal_to_tools: "도구 패널로 옮기기",
    terminal_to_drawer: "터미널 창으로 옮기기",
    shortcut_group_terminal: "터미널",
};
