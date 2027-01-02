//! The text of the views the app still draws, in English and Korean: the
//! menu bar, the settings page and its shortcuts, the status bar and the
//! dialogs. Each feature's own text is in its view crate's `text.rs`.
//!
//! Each language is one [`Strings`] table, so a string missing from either
//! does not compile. A lookup reads a `&'static str` and copies nothing.
//! Text from the server or the agent is shown as it came.

use gpui_kit::App;
use tern_l10n::{Locale, by_platform, mac_or};

use tern_ui::text::locale;

/// tern's text in the language it shows now.
pub fn t(cx: &App) -> &'static Strings {
    strings(locale(cx))
}

pub fn strings(locale: Locale) -> &'static Strings {
    tern_l10n::pick(locale, &EN, &KO)
}

pub struct Strings {
    pub window_failed: &'static str,
    pub backend_failed: &'static str,
    // The menu bar.
    pub app_menu: &'static str,
    pub menu_quit: &'static str,
    pub menu_file: &'static str,
    pub menu_new_thread: &'static str,
    pub menu_new_thread_without_project: &'static str,
    pub menu_add_server: &'static str,
    pub menu_edit: &'static str,
    pub menu_view: &'static str,
    pub menu_appearance: &'static str,
    pub appearance_system: &'static str,
    pub appearance_light: &'static str,
    pub appearance_dark: &'static str,
    pub menu_language: &'static str,
    pub language_system: &'static str,
    pub menu_open_files: &'static str,
    pub open_in_tern: &'static str,
    pub open_with_their_app: &'static str,
    pub open_in_finder: &'static str,
    pub open_in_browser: &'static str,
    pub menu_open_html_files: &'static str,
    pub menu_open_links: &'static str,
    pub open_in_default_browser: &'static str,
    pub thread_panel: &'static str,
    pub toggle_thread_panel: &'static str,
    pub menu_go: &'static str,
    pub menu_thread: &'static str,
    pub choose_model: &'static str,
    pub choose_permissions: &'static str,

    // The top bar.
    pub add_project_prompt: &'static str,

    // The connection's status.
    pub connecting: &'static str,

    // The sidebar.
    pub new_thread: &'static str,
    pub not_connected: &'static str,
    pub connected: &'static str,
    pub loading_threads: &'static str,
    pub disconnected_retrying: fn(&str) -> String,
    pub no_model_to_start_with: &'static str,
    pub no_machine_to_reference: &'static str,

    // The main area.
    pub what_to_work_on: &'static str,
    /// Under it, on a server without projects: with and without the way to
    /// start without one.
    pub add_a_project: &'static str,
    pub add_a_project_or_not: &'static str,
    pub start_without_project: &'static str,
    /// The same, under a new thread's project.
    pub or_start_without_project: &'static str,
    pub could_not_start_without_project: fn(&str) -> String,
    pub could_not_turn_into_project: fn(&str) -> String,
    pub server_needs_projects: &'static str,
    pub no_threads_yet: &'static str,
    pub select_a_thread: &'static str,

    // The settings page.
    pub menu_settings: &'static str,
    pub settings_title: &'static str,
    pub back_to_app: &'static str,
    pub settings_search: &'static str,
    pub no_settings_found: fn(&str) -> String,
    pub group_general: &'static str,
    pub group_server: &'static str,
    pub group_help: &'static str,
    pub section_appearance: &'static str,
    pub section_appearance_help: &'static str,
    pub section_chat: &'static str,
    pub section_chat_help: &'static str,
    pub section_files: &'static str,
    pub section_files_help: &'static str,
    pub section_power: &'static str,
    pub section_power_help: &'static str,
    pub setting_sleep: &'static str,
    pub setting_sleep_help: &'static str,
    pub setting_sleep_keywords: &'static str,
    pub sleep_off: &'static str,
    pub sleep_plugged_in: &'static str,
    pub sleep_always: &'static str,
    pub sleep_unsupported: &'static str,
    pub section_ai: &'static str,
    pub section_ai_help: &'static str,
    pub section_labs: &'static str,
    pub section_labs_help: &'static str,
    pub section_shortcuts: &'static str,
    pub section_shortcuts_help: &'static str,
    pub setting_theme: &'static str,
    pub setting_theme_help: &'static str,
    pub setting_theme_keywords: &'static str,
    pub setting_language: &'static str,
    pub setting_language_help: &'static str,
    pub setting_language_keywords: &'static str,
    pub setting_text_size: &'static str,
    pub setting_text_size_help: &'static str,
    pub setting_text_size_keywords: &'static str,
    pub text_size_choice: fn(u8, bool) -> String,
    pub open_settings: &'static str,
    pub shortcut_group_general: &'static str,
    pub shortcut_group_threads: &'static str,
    pub shortcut_group_view: &'static str,

    // The Integrations and Local server sections.
    pub section_integrations: &'static str,
    pub section_integrations_help: &'static str,
    pub section_source_control_help: &'static str,
    pub section_local_server: &'static str,
    pub section_local_server_help: &'static str,
}

pub static EN: Strings = Strings {
    window_failed: "Could not open the main window. Close other apps and restart tern.",
    backend_failed: "Could not start a server connection. Close other apps and restart tern.",
    menu_quit: "Quit tern",
    app_menu: "Application menu",
    menu_file: "File",
    menu_new_thread: "New Thread",
    menu_new_thread_without_project: "New Thread Without a Project",
    menu_add_server: "Add Server…",
    menu_edit: "Edit",
    menu_view: "View",
    menu_appearance: "Appearance",
    appearance_system: "System",
    appearance_light: "Light",
    appearance_dark: "Dark",
    menu_language: "Language",
    language_system: "System",
    menu_open_files: "Open Files",
    open_in_tern: "In tern",
    open_with_their_app: "With Their App",
    open_in_finder: by_platform("In Finder", "In File Explorer", "In File Manager"),
    open_in_browser: "In Browser",
    menu_open_html_files: "Open HTML Files",
    menu_open_links: "Open Links",
    open_in_default_browser: "In Default Browser",
    thread_panel: "Thread Panel",
    toggle_thread_panel: "Toggle Thread Panel",
    menu_go: "Go",
    menu_thread: "Thread",
    choose_model: "Choose Model",
    choose_permissions: "Choose Permissions",

    add_project_prompt: "Add",

    connecting: "Connecting…",

    new_thread: "New thread",
    not_connected: "Not connected",
    connected: "Connected",
    loading_threads: "Loading threads…",
    disconnected_retrying: |reason| format!("Disconnected, retrying. {reason}"),
    no_model_to_start_with: "no thread on this server names a model to start with yet",
    no_machine_to_reference: "This server did not say which machine it is, so the thread cannot be referenced from another project.",

    what_to_work_on: "What should we work on?",
    add_a_project: "Add a project to start your first thread.",
    add_a_project_or_not: "Add a project, or start without one.",
    start_without_project: "Start without a project",
    or_start_without_project: "or start without a project",
    could_not_start_without_project: |reason| {
        format!("Could not start without a project: {reason}")
    },
    could_not_turn_into_project: |reason| format!("Could not turn into a project: {reason}"),
    server_needs_projects: "This server's tern is too old to start threads without a project. Update tern there and try again.",
    no_threads_yet: "This server has no threads yet. Press + beside a project to start one.",
    select_a_thread: "Select a thread.",

    menu_settings: "Settings…",
    settings_title: "Settings",
    back_to_app: "Back to App",
    settings_search: "Search settings",
    no_settings_found: |query| format!("No settings found for “{query}”"),
    group_general: "General",
    group_server: "Server",
    group_help: "Help",
    section_appearance: "Appearance",
    section_appearance_help: "Theme, language, chat width and text size",
    section_chat: "Chat",
    section_chat_help: "Writing messages in the composer and how they show",
    section_files: "Files and links",
    section_files_help: "Where files and web links open",
    section_power: "Power",
    section_power_help: "Power settings for the connected server",
    setting_sleep: "Prevent sleep while agents are working",
    setting_sleep_help: "The screen can still turn off and lock. The server can sleep while agents wait for your reply.",
    setting_sleep_keywords: "power battery charging plugged in awake suspend idle",
    sleep_off: "Off",
    sleep_plugged_in: "Only when plugged in",
    sleep_always: "Always",
    sleep_unsupported: "Update the server to use this setting.",
    section_ai: "AI",
    section_ai_help: mac_or(
        "Prompt suggestions, skills, follow-ups, agents that don't respond and the Mac app tab for agents",
        "Prompt suggestions, skills, follow-ups and agents that don't respond",
    ),
    section_labs: "Labs",
    section_labs_help: "Features that are still taking shape",
    section_shortcuts: "Keyboard shortcuts",
    section_shortcuts_help: "Click a shortcut, then press the new keys",
    setting_theme: "Theme",
    setting_theme_help: "Light or dark, or as your system is set.",
    setting_theme_keywords: "appearance mode color dark light",
    setting_language: "Language",
    setting_language_help: "The language of tern's own text.",
    setting_language_keywords: "locale english korean",
    setting_text_size: "Text size",
    setting_text_size_help: "The size of tern's text. Spacing and the chat width grow with it.",
    setting_text_size_keywords: "font zoom scale",
    text_size_choice: |pixels, default| {
        if default {
            format!("{pixels} px (default)")
        } else {
            format!("{pixels} px")
        }
    },
    open_settings: "Open Settings",
    shortcut_group_general: "General",
    shortcut_group_threads: "Threads",
    shortcut_group_view: "View",

    section_integrations: "Integrations",
    section_integrations_help: "Tools tern runs, such as Git and Docker",
    section_source_control_help: "Choose how the Pull Requests and Issues pages open. Manage GitHub credentials and how tern writes commits and pull requests on this server.",
    section_local_server: "Local server",
    section_local_server_help: mac_or(
        "The server tern runs on this Mac",
        "The server tern runs on this computer",
    ),
};

pub static KO: Strings = Strings {
    window_failed: "기본 창을 열지 못했어요. 다른 앱을 닫고 tern을 다시 여세요.",
    backend_failed: "서버 연결을 시작하지 못했어요. 다른 앱을 닫고 tern을 다시 여세요.",
    menu_quit: "tern 종료",
    app_menu: "앱 메뉴",
    menu_file: "파일",
    menu_new_thread: "새 스레드",
    menu_new_thread_without_project: "프로젝트 없는 새 스레드",
    menu_add_server: "서버 추가…",
    menu_edit: "편집",
    menu_view: "보기",
    menu_appearance: "모양",
    appearance_system: "시스템 설정",
    appearance_light: "라이트",
    appearance_dark: "다크",
    menu_language: "언어",
    language_system: "시스템 설정",
    menu_open_files: "파일 열기",
    open_in_tern: "tern에서",
    open_with_their_app: "기본 앱으로",
    open_in_finder: by_platform("Finder에서", "파일 탐색기에서", "파일 관리자에서"),
    open_in_browser: "브라우저에서",
    menu_open_html_files: "HTML 파일 열기",
    menu_open_links: "링크 열기",
    open_in_default_browser: "기본 브라우저에서",
    thread_panel: "스레드 패널",
    toggle_thread_panel: "스레드 패널 보기/숨기기",
    menu_go: "이동",
    menu_thread: "스레드",
    choose_model: "모델 선택",
    choose_permissions: "권한 선택",

    add_project_prompt: "추가",

    connecting: "연결 중…",

    new_thread: "새 스레드",
    not_connected: "연결 안 됨",
    connected: "연결됨",
    loading_threads: "스레드 불러오는 중…",
    disconnected_retrying: |reason| format!("연결이 끊겨 다시 연결하는 중이에요. {reason}"),
    no_model_to_start_with: "이 서버에 모델이 정해진 스레드가 아직 없어서 새 스레드를 시작할 수 없어요",
    no_machine_to_reference: "이 서버가 어떤 컴퓨터인지 알 수 없어서 다른 프로젝트에서 이 스레드를 참조할 수 없어요.",

    what_to_work_on: "무슨 작업을 할까요?",
    add_a_project: "프로젝트를 추가하면 첫 스레드를 시작할 수 있어요.",
    add_a_project_or_not: "프로젝트를 추가하거나 프로젝트 없이 시작하세요.",
    start_without_project: "프로젝트 없이 시작",
    or_start_without_project: "또는 프로젝트 없이 시작",
    could_not_start_without_project: |reason| format!("프로젝트 없이 시작하지 못했어요: {reason}"),
    could_not_turn_into_project: |reason| format!("프로젝트로 만들지 못했어요: {reason}"),
    server_needs_projects: "이 서버의 tern은 오래되어 프로젝트 없이 시작할 수 없어요. 서버의 tern을 업데이트하고 다시 시도하세요.",
    no_threads_yet: "이 서버에는 아직 스레드가 없어요. 프로젝트 옆의 +를 눌러 시작하세요.",
    select_a_thread: "스레드를 선택하세요.",

    menu_settings: "설정…",
    settings_title: "설정",
    back_to_app: "앱으로 돌아가기",
    settings_search: "설정 검색",
    no_settings_found: |query| format!("“{query}”에 해당하는 설정이 없어요"),
    group_general: "일반",
    group_server: "서버",
    group_help: "도움말",
    section_appearance: "모양",
    section_appearance_help: "테마, 언어, 대화 너비, 글자 크기",
    section_chat: "채팅",
    section_chat_help: "입력창에서 메시지 작성과 메시지 표시",
    section_files: "파일과 링크",
    section_files_help: "파일과 웹 링크를 여는 곳",
    section_power: "전원",
    section_power_help: "연결한 서버의 전원 설정",
    setting_sleep: "에이전트 작업 중 절전 방지",
    setting_sleep_help: "화면은 평소처럼 꺼지거나 잠겨요. 에이전트가 답변을 기다릴 때는 서버가 절전 모드로 전환될 수 있어요.",
    setting_sleep_keywords: "전원 배터리 충전 연결 절전 잠자기 sleep",
    sleep_off: "끔",
    sleep_plugged_in: "전원 연결 시에만",
    sleep_always: "항상",
    sleep_unsupported: "서버를 업데이트하면 이 설정을 사용할 수 있어요.",
    section_ai: "AI",
    section_ai_help: mac_or(
        "다음 프롬프트 제안, 스킬, 실행 중에 보낸 메시지, 무응답 표시, 에이전트의 Mac 앱 조작",
        "다음 프롬프트 제안, 스킬, 실행 중에 보낸 메시지, 무응답 표시",
    ),
    section_labs: "실험실",
    section_labs_help: "아직 다듬고 있는 기능이에요",
    section_shortcuts: "키보드 단축키",
    section_shortcuts_help: "단축키를 클릭하고 새 키를 누르세요",
    setting_theme: "테마",
    setting_theme_help: "라이트나 다크를 고르거나 시스템 설정을 따라요.",
    setting_theme_keywords: "모양 모드 색 다크 라이트 theme",
    setting_language: "언어",
    setting_language_help: "메뉴와 화면에 표시할 언어를 정해요.",
    setting_language_keywords: "한국어 영어 language",
    setting_text_size: "글자 크기",
    setting_text_size_help: "글자를 키우면 여백과 대화 너비도 같이 커져요.",
    setting_text_size_keywords: "폰트 글꼴 확대 font",
    text_size_choice: |pixels, default| {
        if default {
            format!("{pixels}px (기본)")
        } else {
            format!("{pixels}px")
        }
    },
    open_settings: "설정 열기",
    shortcut_group_general: "일반",
    shortcut_group_threads: "스레드",
    shortcut_group_view: "보기",

    section_integrations: "연동",
    section_integrations_help: "Git, Docker 같은 외부 도구",
    section_source_control_help: "풀 리퀘스트와 이슈 페이지를 여는 방식을 정해요. 이 서버에서 GitHub에 연결하고 커밋 메시지와 풀 리퀘스트의 작성 방식을 설정해요.",
    section_local_server: "로컬 서버",
    section_local_server_help: mac_or(
        "tern이 이 Mac에서 실행하는 서버",
        "tern이 이 컴퓨터에서 실행하는 서버",
    ),
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_name_only_the_system_tern_runs_on() {
        for (t, computer) in [
            (&EN, mac_or("this Mac", "this computer")),
            (&KO, mac_or("이 Mac", "이 컴퓨터")),
        ] {
            assert!(t.section_local_server_help.contains(computer));
            // Only macOS has the Mac app tab.
            assert_eq!(t.section_ai_help.contains("Mac"), cfg!(target_os = "macos"));
            assert!(!t.setting_theme_help.contains("macOS"));
        }
    }
}
