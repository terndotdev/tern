//! Search's text, in English and Korean: the command palette, the file
//! picker, the Search tab, and the search commands in the menu bar, the key
//! map and the palette. `docs/l10n.md` governs how it reads.

use gpui_kit::App;
use tern_l10n::Locale;

/// Search's text in the language the window shows.
pub fn t(cx: &App) -> &'static Text {
    tern_ui::text::pick(cx, &EN, &KO)
}

/// Search's text in `locale`.
pub fn text(locale: Locale) -> &'static Text {
    tern_l10n::pick(locale, &EN, &KO)
}

pub struct Text {
    // The menu bar, the key map and the palette: the search commands.
    pub menu_command_palette: &'static str,
    pub menu_go_to_file: &'static str,
    pub menu_find_in_project: &'static str,
    /// The file picker's shortcut that shows the highlighted file in Finder.
    pub reveal_picked_file: &'static str,

    // The command palette.
    pub palette_placeholder: &'static str,
    pub palette_actions: &'static str,
    pub palette_recent_threads: &'static str,
    pub palette_threads: &'static str,
    pub palette_projects: &'static str,
    pub palette_no_results: &'static str,
    pub current_thread: &'static str,

    // The file picker. The composer's `@` menu shows its empty states too,
    // and other menus show "Reveal in Finder".
    pub file_picker_placeholder: &'static str,
    pub searching_files: &'static str,
    pub no_matching_files: &'static str,
    pub no_files: &'static str,
    pub open_a_thread_for_files: &'static str,
    pub open_file: &'static str,
    pub reveal_in_finder: &'static str,

    // The Search tab, which searches the text of the thread's files.
    pub search: &'static str,
    pub search_files_placeholder: &'static str,
    pub match_case: &'static str,
    pub match_whole_word: &'static str,
    pub use_regex: &'static str,
    pub search_files: &'static str,
    pub search_files_hint: &'static str,
    pub search_no_folder: &'static str,
    pub search_no_folder_hint: &'static str,
    pub searching: &'static str,
    pub search_indexing: &'static str,
    pub search_no_results: &'static str,
    /// Lines found, files they are in, and whether there were more.
    pub search_counts: fn(usize, usize, bool) -> String,
    pub search_showing_first: fn(usize) -> String,
    pub search_too_long: fn(usize) -> String,
    pub search_invalid_regex: fn(&str) -> String,
    pub search_failed: fn(&str) -> String,

    // A found line's menu. The conversation, the Changes tab and the file
    // panel show these words too.
    pub link_open_in_tern: &'static str,
    pub copy_path: &'static str,
    pub copy_relative_path: &'static str,
    pub copy_path_with_line: &'static str,
}

static EN: Text = Text {
    // The menu bar, the key map and the palette: the search commands.
    menu_command_palette: "Command Palette…",
    menu_go_to_file: "Go to File…",
    menu_find_in_project: "Find in Project",
    reveal_picked_file: if cfg!(target_os = "macos") {
        "Reveal Picked File in Finder"
    } else if cfg!(target_os = "windows") {
        "Show Picked File in File Explorer"
    } else {
        "Show Picked File in File Manager"
    },

    // The command palette.
    palette_placeholder: "Search commands, projects, and threads…",
    palette_actions: "Actions",
    palette_recent_threads: "Recent threads",
    palette_threads: "Threads",
    palette_projects: "Projects",
    palette_no_results: "No matching results.",
    current_thread: "Current thread",

    // The file picker.
    file_picker_placeholder: "Search files…",
    searching_files: "Searching files…",
    no_matching_files: "No matching files.",
    no_files: "No files found.",
    open_a_thread_for_files: "Open a thread to search its project's files.",
    open_file: "Open",
    reveal_in_finder: if cfg!(target_os = "macos") {
        "Reveal in Finder"
    } else if cfg!(target_os = "windows") {
        "Show in File Explorer"
    } else {
        "Show in File Manager"
    },

    // The Search tab, which searches the text of the thread's files.
    search: "Search",
    search_files_placeholder: "Search in files",
    match_case: "Match case",
    match_whole_word: "Match whole word",
    use_regex: "Use regular expression",
    search_files: "Search the thread's files",
    search_files_hint: "Matching lines show here as you type.",
    search_no_folder: "No folder to search",
    search_no_folder_hint: "Open a thread to search the files of its folder.",
    searching: "Searching…",
    search_indexing: "Reading the project's files for the first time. Searching again shortly…",
    search_no_results: "No matching lines",
    search_counts: |lines, files, more| {
        let lines = match (lines, more) {
            (lines, true) => format!("{lines}+ results"),
            (1, false) => "1 result".to_owned(),
            (lines, false) => format!("{lines} results"),
        };
        match files {
            1 => format!("{lines} in 1 file"),
            files => format!("{lines} in {files} files"),
        }
    },
    search_showing_first: |count| {
        format!("Showing the first {count}. Narrow the search to see the rest.")
    },
    search_too_long: |count| format!("Search is limited to {count} characters."),
    search_invalid_regex: |error| {
        format!("Not a valid regular expression, so it was searched as text: {error}")
    },
    search_failed: |error| format!("Could not search: {error}"),

    // A found line's menu.
    link_open_in_tern: "Open in tern",
    copy_path: "Copy Path",
    copy_relative_path: "Copy Relative Path",
    copy_path_with_line: "Copy Path with Line",
};

static KO: Text = Text {
    // The menu bar, the key map and the palette: the search commands.
    menu_command_palette: "명령 팔레트…",
    menu_go_to_file: "파일로 이동…",
    menu_find_in_project: "프로젝트에서 찾기",
    reveal_picked_file: if cfg!(target_os = "macos") {
        "고른 파일을 Finder에서 보기"
    } else if cfg!(target_os = "windows") {
        "고른 파일을 파일 탐색기에서 보기"
    } else {
        "고른 파일을 파일 관리자에서 보기"
    },

    // The command palette.
    palette_placeholder: "명령, 프로젝트, 스레드 검색…",
    palette_actions: "명령",
    palette_recent_threads: "최근 스레드",
    palette_threads: "스레드",
    palette_projects: "프로젝트",
    palette_no_results: "일치하는 결과가 없어요.",
    current_thread: "현재 스레드",

    // The file picker.
    file_picker_placeholder: "파일 검색…",
    searching_files: "파일을 찾는 중…",
    no_matching_files: "일치하는 파일이 없어요.",
    no_files: "파일이 없어요.",
    open_a_thread_for_files: "스레드를 열면 그 프로젝트의 파일을 찾을 수 있어요.",
    open_file: "열기",
    reveal_in_finder: if cfg!(target_os = "macos") {
        "Finder에서 보기"
    } else if cfg!(target_os = "windows") {
        "파일 탐색기에서 보기"
    } else {
        "파일 관리자에서 보기"
    },

    // The Search tab, which searches the text of the thread's files.
    search: "검색",
    search_files_placeholder: "파일 내용 검색",
    match_case: "대소문자 구분",
    match_whole_word: "단어 단위로 찾기",
    use_regex: "정규식 사용",
    search_files: "스레드 파일 검색",
    search_files_hint: "입력하는 대로 일치하는 줄이 여기에 보여요.",
    search_no_folder: "검색할 폴더가 없어요",
    search_no_folder_hint: "스레드를 열면 그 폴더의 파일을 검색할 수 있어요.",
    searching: "검색 중…",
    search_indexing: "프로젝트 파일을 처음 읽는 중이에요. 잠시 후 다시 검색해요…",
    search_no_results: "일치하는 줄이 없어요",
    search_counts: |lines, files, more| {
        let more = if more { " 이상" } else { "" };
        format!("파일 {files}개, 결과 {lines}개{more}")
    },
    search_showing_first: |count| {
        format!("처음 {count}개만 보여요. 검색어를 좁히면 나머지도 볼 수 있어요.")
    },
    search_too_long: |count| format!("검색어는 {count}자까지 입력할 수 있어요."),
    search_invalid_regex: |error| {
        format!("정규식이 올바르지 않아 일반 텍스트로 검색했어요: {error}")
    },
    search_failed: |error| format!("검색하지 못했어요: {error}"),

    // A found line's menu.
    link_open_in_tern: "tern에서 열기",
    copy_path: "경로 복사",
    copy_relative_path: "상대 경로 복사",
    copy_path_with_line: "줄 번호와 함께 경로 복사",
};
