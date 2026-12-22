//! The panel's text, in English and Korean. `docs/l10n.md` governs how it
//! reads.

use gpui_kit::App;
use tern_l10n::Locale;

/// The panel's text in the language the window shows.
pub fn t(cx: &App) -> &'static Text {
    tern_ui::text::pick(cx, &EN, &KO)
}

/// The panel's text in `locale`.
pub fn text(locale: Locale) -> &'static Text {
    tern_l10n::pick(locale, &EN, &KO)
}

pub struct Text {
    /// The launcher's title in the empty panel.
    pub open_a_surface: &'static str,
    /// The names of the surfaces the panel names itself.
    pub surface_files: &'static str,
    pub surface_diff: &'static str,
    pub surface_pull_request: &'static str,
    pub surface_emulator: &'static str,
    pub surface_subagent: &'static str,
    /// Why a surface cannot open here.
    pub surface_needs_thread: &'static str,
    pub surface_needs_project: &'static str,
    pub surface_needs_git: &'static str,
    pub surface_needs_pull_request: &'static str,
    pub surface_needs_this_mac: &'static str,
    pub surface_not_in_side_chat: &'static str,
    /// A tab's close button.
    pub close: &'static str,
    /// The shortcut that closes the tab that shows.
    pub close_tab: &'static str,
    /// The "+" after the panel's tabs.
    pub add_panel_tool: &'static str,
    /// The top bar's button that brings the panel back or puts it away.
    pub show_right_panel: &'static str,
    pub hide_right_panel: &'static str,
}

static EN: Text = Text {
    open_a_surface: "Open a surface",
    surface_files: "Files",
    surface_diff: "Diff",
    surface_pull_request: "Pull request",
    surface_emulator: "Emulator",
    surface_subagent: "New subagent",
    surface_needs_thread: "Available from a thread.",
    surface_needs_project: "Available when a project is open.",
    surface_needs_git: "Available for Git repositories.",
    surface_needs_pull_request: "No pull request on this branch yet.",
    surface_needs_this_mac: "Available for a server on this Mac.",
    surface_not_in_side_chat: "Not available in a side chat.",
    close: "Close",
    close_tab: "Close Tab",
    add_panel_tool: "Add to panel",
    show_right_panel: "Show Panel",
    hide_right_panel: "Hide Panel",
};

static KO: Text = Text {
    open_a_surface: "화면 열기",
    surface_files: "파일",
    surface_diff: "변경 사항",
    surface_pull_request: "풀 리퀘스트",
    surface_emulator: "에뮬레이터",
    surface_subagent: "새 서브에이전트",
    surface_needs_thread: "스레드에서 쓸 수 있어요.",
    surface_needs_project: "프로젝트를 열면 쓸 수 있어요.",
    surface_needs_git: "Git 저장소에서 쓸 수 있어요.",
    surface_needs_pull_request: "이 브랜치에는 아직 풀 리퀘스트가 없어요.",
    surface_needs_this_mac: "이 Mac에서 실행 중인 서버에서 쓸 수 있어요.",
    surface_not_in_side_chat: "사이드 채팅에서는 쓸 수 없어요.",
    close: "닫기",
    close_tab: "탭 닫기",
    add_panel_tool: "패널에 추가",
    show_right_panel: "패널 펼치기",
    hide_right_panel: "패널 접기",
};
