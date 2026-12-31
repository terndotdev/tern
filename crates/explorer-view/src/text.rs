//! Files' text, in English and Korean: the Files tab and its menus.
//! `docs/l10n.md` governs how it reads.

use gpui_kit::App;
use tern_l10n::{Locale, by_platform};

/// Files' text in the language the window shows.
pub fn t(cx: &App) -> &'static Text {
    tern_ui::text::pick(cx, &EN, &KO)
}

/// Files' text in `locale`.
pub fn text(locale: Locale) -> &'static Text {
    tern_l10n::pick(locale, &EN, &KO)
}

pub struct Text {
    /// The tab's name.
    pub files: &'static str,

    // The header.
    pub search_files: &'static str,
    pub refresh_files: &'static str,
    pub refreshing: &'static str,
    pub expand_all: &'static str,
    pub collapse_all: &'static str,

    // The lines under the header.
    pub loading_files: &'static str,
    pub no_matching_files: &'static str,
    pub more_matches: &'static str,
    pub retry: fn(&str) -> String,
    /// The project's folder is not there, by its path.
    pub folder_missing: fn(&str) -> String,
    pub change_folder: &'static str,
    pub dismiss: &'static str,
    pub folder_empty: &'static str,
    /// A folder's row while it is first listed.
    pub loading: &'static str,
    pub no_folder: &'static str,
    pub no_folder_hint: &'static str,

    // A row's menu.
    pub open: &'static str,
    pub expand_folder: &'static str,
    pub collapse_folder: &'static str,
    pub open_with_default_app: &'static str,
    pub open_in_browser: &'static str,
    pub reveal_in_finder: &'static str,
    pub copy_path: &'static str,
    pub copy_relative_path: &'static str,
    pub copy_mention: &'static str,
    pub add_to_chat: &'static str,

    // The crumbs over a file.
    pub show_explorer: &'static str,
    pub hide_explorer: &'static str,
    pub browse_folder: fn(&str) -> String,
}

static EN: Text = Text {
    files: "Files",

    search_files: "Search files",
    refresh_files: "Refresh file list",
    refreshing: "Refreshing…",
    expand_all: "Expand all folders",
    collapse_all: "Collapse all folders",

    loading_files: "Loading files…",
    no_matching_files: "No matching files.",
    more_matches: "More matches available. Refine your search.",
    retry: |error| format!("{error} Click to retry."),
    folder_missing: |folder| {
        format!("The project's folder is not at {folder}.\nIf you moved it, pick where it is now.")
    },
    change_folder: "Change Folder",
    dismiss: "Dismiss",
    folder_empty: "This folder is empty.",
    loading: "Loading…",
    no_folder: "No folder to show",
    no_folder_hint: "Open a thread to see the files of its folder.",

    open: "Open",
    expand_folder: "Expand Folder",
    collapse_folder: "Collapse Folder",
    open_with_default_app: "Open with Default App",
    open_in_browser: "Open in Browser",
    reveal_in_finder: by_platform(
        "Reveal in Finder",
        "Show in File Explorer",
        "Show in File Manager",
    ),
    copy_path: "Copy Path",
    copy_relative_path: "Copy Relative Path",
    copy_mention: "Copy Mention",
    add_to_chat: "Add to Chat",

    show_explorer: "Show file explorer",
    hide_explorer: "Hide file explorer",
    browse_folder: |folder| format!("Browse {folder}"),
};

static KO: Text = Text {
    files: "파일",

    search_files: "파일 검색",
    refresh_files: "파일 목록 새로고침",
    refreshing: "새로고침 중…",
    expand_all: "모든 폴더 펼치기",
    collapse_all: "모든 폴더 접기",

    loading_files: "파일을 불러오는 중…",
    no_matching_files: "일치하는 파일이 없어요.",
    more_matches: "일치하는 파일이 더 있어요. 검색어를 더 구체적으로 입력하세요.",
    retry: |error| format!("{error} 클릭하면 다시 시도해요."),
    folder_missing: |folder| {
        format!("프로젝트 폴더가 없어요: {folder}\n폴더를 옮겼다면 새 위치를 선택해 주세요.")
    },
    change_folder: "폴더 변경",
    dismiss: "닫기",
    folder_empty: "이 폴더는 비어 있어요.",
    loading: "불러오는 중…",
    no_folder: "보여 줄 폴더가 없어요",
    no_folder_hint: "스레드를 열면 그 폴더의 파일이 보여요.",

    open: "열기",
    expand_folder: "폴더 펼치기",
    collapse_folder: "폴더 접기",
    open_with_default_app: "기본 앱으로 열기",
    open_in_browser: "브라우저 탭에서 열기",
    reveal_in_finder: by_platform(
        "Finder에서 보기",
        "파일 탐색기에서 보기",
        "파일 관리자에서 보기",
    ),
    copy_path: "경로 복사",
    copy_relative_path: "상대 경로 복사",
    copy_mention: "멘션 복사",
    add_to_chat: "입력창에 추가",

    show_explorer: "파일 탐색기 보기",
    hide_explorer: "파일 탐색기 숨기기",
    browse_folder: |folder| format!("{folder} 둘러보기"),
};
