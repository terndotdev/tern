//! The text of the views the app still draws, in English and Korean: the
//! menu bar, the settings page and its shortcuts, the status bar and the
//! dialogs. Each feature's own text is in its view crate's `text.rs`.
//!
//! Each language is one [`Strings`] table, so a string missing from either
//! does not compile. A lookup reads a `&'static str` and copies nothing.
//! Text from the server or the agent is shown as it came.

use gpui_kit::App;
use tern_l10n::Locale;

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
    pub menu_quit: &'static str,
    pub menu_file: &'static str,
    pub menu_new_thread: &'static str,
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
    pub add_a_project: &'static str,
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
    pub section_ai: &'static str,
    pub section_ai_help: &'static str,
    pub section_usage_limits: &'static str,
    pub section_usage_limits_help: &'static str,
    pub section_shortcuts: &'static str,
    pub section_shortcuts_help: &'static str,
    pub setting_theme: &'static str,
    pub setting_theme_help: &'static str,
    pub setting_theme_keywords: &'static str,
    pub setting_language: &'static str,
    pub setting_language_help: &'static str,
    pub setting_language_keywords: &'static str,
    pub setting_chat_width: &'static str,
    pub setting_chat_width_help: &'static str,
    pub setting_chat_width_keywords: &'static str,
    pub setting_continue_markdown_lists: &'static str,
    pub setting_continue_markdown_lists_help: &'static str,
    pub setting_continue_markdown_lists_keywords: &'static str,
    pub setting_chat_diagrams: &'static str,
    pub setting_chat_diagrams_help: &'static str,
    pub setting_chat_diagrams_keywords: &'static str,
    pub chat_width_comfortable: &'static str,
    pub chat_width_wide: &'static str,
    pub chat_width_full: &'static str,
    pub setting_text_size: &'static str,
    pub setting_text_size_help: &'static str,
    pub setting_text_size_keywords: &'static str,
    pub text_size_choice: fn(u8, bool) -> String,
    pub setting_open_files: &'static str,
    pub setting_open_files_help: &'static str,
    pub setting_open_files_keywords: &'static str,
    pub setting_open_links: &'static str,
    pub setting_open_links_help: &'static str,
    pub setting_open_links_keywords: &'static str,
    pub setting_auto_save: &'static str,
    pub setting_auto_save_help: &'static str,
    pub setting_auto_save_keywords: &'static str,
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
    pub section_performance: &'static str,
    pub section_performance_help: &'static str,
    pub performance_memory: &'static str,
    pub performance_cpu: &'static str,
    pub performance_agents: &'static str,
    pub performance_terminals: &'static str,
    pub performance_machine: &'static str,
    pub performance_server: &'static str,
    pub performance_unavailable: &'static str,
    pub performance_old: &'static str,
    pub performance_disconnected: &'static str,
    pub performance_no_pressure: &'static str,
    pub setting_auto_resume_limited: &'static str,
    pub setting_auto_resume_limited_help: &'static str,
    pub setting_auto_resume_limited_keywords: &'static str,
    pub setting_snooze_limited: &'static str,
    pub setting_snooze_limited_help: &'static str,
    pub setting_snooze_limited_keywords: &'static str,
    /// Under a server setting until the server sends its settings.
    pub setting_server_unknown: &'static str,
}

pub static EN: Strings = Strings {
    window_failed: "Could not open the main window. Close other apps and restart tern.",
    backend_failed: "Could not start a server connection. Close other apps and restart tern.",
    menu_quit: "Quit tern",
    menu_file: "File",
    menu_new_thread: "New Thread",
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
    open_in_finder: if cfg!(target_os = "macos") {
        "In Finder"
    } else if cfg!(target_os = "windows") {
        "In File Explorer"
    } else {
        "In File Manager"
    },
    open_in_browser: "In Browser",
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

    add_a_project: "Add a project to start a thread in it.",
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
    section_ai: "AI",
    section_ai_help: "Prompt suggestions, skills, follow-ups and the Mac app tab for agents",
    section_usage_limits: "Usage limits",
    section_usage_limits_help: "Choose what threads do when they reach a limit",
    section_shortcuts: "Keyboard shortcuts",
    section_shortcuts_help: "Click a shortcut, then press the new keys",
    setting_theme: "Theme",
    setting_theme_help: "Light or dark, or as macOS is set.",
    setting_theme_keywords: "appearance mode color dark light",
    setting_language: "Language",
    setting_language_help: "The language of tern's own text.",
    setting_language_keywords: "locale english korean",
    setting_chat_width: "Chat width",
    setting_chat_width_help: "How wide messages and the composer can grow on large windows.",
    setting_chat_width_keywords: "column narrow wide full",
    setting_continue_markdown_lists: "Continue Markdown lists",
    setting_continue_markdown_lists_help: "Start the next numbered, bulleted or task item when you add a line at the end of a list item.",
    setting_continue_markdown_lists_keywords: "list numbering bullet checkbox newline shift enter",
    setting_chat_diagrams: "Show Mermaid diagrams",
    setting_chat_diagrams_help: "Show `mermaid` code blocks in messages as diagrams. Each block's button switches between the diagram and its code.",
    setting_chat_diagrams_keywords: "mermaid diagram chart flowchart sequence code block preview render",
    chat_width_comfortable: "Comfortable",
    chat_width_wide: "Wide",
    chat_width_full: "Full",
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
    setting_open_files: "Open files",
    setting_open_files_help: "Where files named in the conversation open.",
    setting_open_files_keywords: if cfg!(target_os = "macos") {
        "viewer finder browser app"
    } else if cfg!(target_os = "windows") {
        "viewer file explorer browser app"
    } else {
        "viewer file manager browser app"
    },
    setting_open_links: "Open links",
    setting_open_links_help: "Where web links open in conversations and on the Issues and Pull Requests pages. In tern, they open in a browser tab in the panel. Shift-click a link to open just that link the other way.",
    setting_open_links_keywords: "web url http https link browser default preview panel tab shift",
    setting_auto_save: "Auto save",
    setting_auto_save_help: "Saves a file you edit in the panel once you stop typing. When off, ‘Save Changes’ saves it, and closing it asks first.",
    setting_auto_save_keywords: "autosave save file edit editor unsaved changes",
    open_settings: "Open Settings",
    shortcut_group_general: "General",
    shortcut_group_threads: "Threads",
    shortcut_group_view: "View",

    section_integrations: "Integrations",
    section_integrations_help: "Tools tern runs, such as Git and Docker",
    section_source_control_help: "Choose how the Pull Requests and Issues pages open. Manage GitHub credentials and how tern writes commits and pull requests on this server.",
    section_local_server: "Local server",
    section_local_server_help: "The server tern runs on this Mac",
    section_performance: "Performance",
    section_performance_help: "Live CPU and memory use",
    performance_memory: "Memory",
    performance_cpu: "CPU",
    performance_agents: "Agents",
    performance_terminals: "Terminals",
    performance_machine: "Machine",
    performance_server: "Connected server",
    performance_unavailable: "Could not read this server’s resource usage.",
    performance_old: "This server is too old to report its CPU and memory use.",
    performance_disconnected: "Connect to a server to see its usage.",
    performance_no_pressure: "This server’s platform does not report resource pressure.",
    setting_auto_resume_limited: "Resume after usage limits",
    setting_auto_resume_limited_help: "Automatically resume threads when their usage limits reset. You can cancel auto-resume in each thread.",
    setting_auto_resume_limited_keywords: "usage quota rate limit reset recover continue",
    setting_snooze_limited: "Snooze until limits reset",
    setting_snooze_limited_help: "Snooze threads until their usage limits reset. Enable auto-resume to continue the agent after the reset.",
    setting_snooze_limited_keywords: "usage quota rate limit reset wake recover continue",
    setting_server_unknown: "Shown once the server sends its settings.",
};

pub static KO: Strings = Strings {
    window_failed: "기본 창을 열지 못했어요. 다른 앱을 닫고 tern을 다시 여세요.",
    backend_failed: "서버 연결을 시작하지 못했어요. 다른 앱을 닫고 tern을 다시 여세요.",
    menu_quit: "tern 종료",
    menu_file: "파일",
    menu_new_thread: "새 스레드",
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
    open_in_finder: if cfg!(target_os = "macos") {
        "Finder에서"
    } else if cfg!(target_os = "windows") {
        "파일 탐색기에서"
    } else {
        "파일 관리자에서"
    },
    open_in_browser: "브라우저에서",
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

    add_a_project: "프로젝트를 추가하면 스레드를 시작할 수 있어요.",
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
    section_ai: "AI",
    section_ai_help: "다음 프롬프트 제안, 스킬, 실행 중에 보낸 메시지, 에이전트의 Mac 앱 조작",
    section_usage_limits: "사용량 한도",
    section_usage_limits_help: "한도에 도달한 스레드의 동작을 설정해요",
    section_shortcuts: "키보드 단축키",
    section_shortcuts_help: "단축키를 클릭하고 새 키를 누르세요",
    setting_theme: "테마",
    setting_theme_help: "라이트나 다크를 고르거나 macOS 설정을 따라요.",
    setting_theme_keywords: "모양 모드 색 다크 라이트 theme",
    setting_language: "언어",
    setting_language_help: "메뉴와 화면에 표시할 언어를 정해요.",
    setting_language_keywords: "한국어 영어 language",
    setting_chat_width: "대화 너비",
    setting_chat_width_help: "창이 넓을 때 대화와 입력창을 어디까지 넓힐지 정해요.",
    setting_chat_width_keywords: "너비 넓게 좁게 width",
    setting_continue_markdown_lists: "마크다운 목록 이어 쓰기",
    setting_continue_markdown_lists_help: "입력창에서 목록 항목 끝에 줄을 바꾸면 다음 번호나 글머리 기호, 체크박스가 들어가요.",
    setting_continue_markdown_lists_keywords: "번호 매기기 글머리 기호 할 일 체크박스 줄바꿈 markdown list newline shift enter",
    setting_chat_diagrams: "Mermaid 다이어그램 표시",
    setting_chat_diagrams_help: "메시지의 `mermaid` 코드 블록을 다이어그램으로 표시해요. 블록마다 있는 버튼으로 다이어그램과 코드를 바꿔 볼 수 있어요.",
    setting_chat_diagrams_keywords: "머메이드 다이어그램 도표 순서도 시퀀스 코드 블록 미리 보기 mermaid diagram flowchart",
    chat_width_comfortable: "기본",
    chat_width_wide: "넓게",
    chat_width_full: "최대",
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
    setting_open_files: "파일 열기",
    setting_open_files_help: "대화 속 파일 링크를 누르면 열 곳을 정해요.",
    setting_open_files_keywords: if cfg!(target_os = "macos") {
        "뷰어 Finder 브라우저 앱"
    } else if cfg!(target_os = "windows") {
        "뷰어 파일 탐색기 브라우저 앱"
    } else {
        "뷰어 파일 관리자 브라우저 앱"
    },
    setting_open_links: "링크 열기",
    setting_open_links_help: "대화와 이슈, 풀 리퀘스트 페이지에서 웹 링크를 어디에 열지 정해요. tern에서 열면 패널의 브라우저 탭에 열려요. Shift 키를 누른 채 링크를 클릭하면 그 링크만 반대쪽에서 열려요.",
    setting_open_links_keywords: "웹 URL 주소 링크 브라우저 기본 브라우저 미리 보기 패널 탭 web url link browser shift",
    setting_auto_save: "자동 저장",
    setting_auto_save_help: "패널에서 편집한 파일을 입력이 멈추면 저장해요. 끄면 ‘변경 사항 저장’으로 직접 저장하고 저장하지 않은 파일은 닫기 전에 물어봐요.",
    setting_auto_save_keywords: "자동저장 저장 파일 편집 편집기 변경 사항 autosave save",
    open_settings: "설정 열기",
    shortcut_group_general: "일반",
    shortcut_group_threads: "스레드",
    shortcut_group_view: "보기",

    section_integrations: "연동",
    section_integrations_help: "Git, Docker 같은 외부 도구",
    section_source_control_help: "풀 리퀘스트와 이슈 페이지를 여는 방식을 정해요. 이 서버에서 GitHub에 연결하고 커밋 메시지와 풀 리퀘스트의 작성 방식을 설정해요.",
    section_local_server: "로컬 서버",
    section_local_server_help: "tern이 이 Mac에서 실행하는 서버",
    section_performance: "성능",
    section_performance_help: "실시간 CPU 및 메모리 사용량",
    performance_memory: "메모리",
    performance_cpu: "CPU",
    performance_agents: "에이전트",
    performance_terminals: "터미널",
    performance_machine: "컴퓨터 전체",
    performance_server: "연결된 서버",
    performance_unavailable: "서버의 리소스 사용량을 가져오지 못했어요.",
    performance_old: "이전 버전의 서버는 CPU와 메모리 사용량을 제공하지 않아요.",
    performance_disconnected: "서버에 연결하면 해당 서버의 사용량을 볼 수 있어요.",
    performance_no_pressure: "이 서버의 운영체제에서는 리소스 부족 상태를 확인할 수 없어요.",
    setting_auto_resume_limited: "사용량 한도 후 재개",
    setting_auto_resume_limited_help: "사용량 한도가 초기화되면 스레드를 자동으로 다시 실행해요. 스레드마다 자동 재개를 취소할 수 있어요.",
    setting_auto_resume_limited_keywords: "usage quota rate limit 사용량 한도 초기화 재개 계속",
    setting_snooze_limited: "한도가 초기화될 때까지 미루기",
    setting_snooze_limited_help: "사용량 한도가 초기화될 때까지 스레드를 미뤄요. 초기화 뒤 에이전트가 이어서 하게 하려면 자동 재개를 켜세요.",
    setting_snooze_limited_keywords: "usage quota rate limit 사용량 한도 초기화 미루기 재개",
    setting_server_unknown: "서버에서 설정을 받으면 표시돼요.",
};
