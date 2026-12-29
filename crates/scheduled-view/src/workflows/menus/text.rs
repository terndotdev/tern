//! What the right-click menus say beside the words of the buttons they share, in
//! English and Korean. `docs/l10n.md` governs how it reads.

use gpui_kit::App;
use tern_l10n::by_platform;

/// The text in the language the window shows.
pub(super) fn t(cx: &App) -> &'static Text {
    tern_ui::text::pick(cx, &EN, &KO)
}

pub(super) struct Text {
    pub open: &'static str,
    pub open_thread: &'static str,
    pub show_in_run: &'static str,
    /// The menu of what there is to copy, and what it has.
    pub copy: &'static str,
    pub title: &'static str,
    pub run_id: &'static str,
    /// The address of what a run is about, by its kind.
    pub subject_link: fn(&str) -> &'static str,
    pub thread_link: &'static str,
    pub thread_id: &'static str,
    pub folder_path: &'static str,
    pub copy_name: &'static str,
    pub reveal: &'static str,
    /// The library, where definitions are approved and deleted.
    pub manage: &'static str,
    pub turn_on: &'static str,
    pub turn_off: &'static str,
    pub pin: &'static str,
    pub unpin: &'static str,
    pub mute: &'static str,
    /// These ask first.
    pub rename: &'static str,
    pub cancel_run: &'static str,
    pub delete: &'static str,
}

static EN: Text = Text {
    open: "Open",
    open_thread: "Open Thread",
    show_in_run: "Show in Run",
    copy: "Copy",
    title: "Title",
    run_id: "Run ID",
    subject_link: |kind| match kind {
        "issue" => "Issue Link",
        "pull_request" => "Pull Request Link",
        _ => "Link",
    },
    thread_link: "Thread Link",
    thread_id: "Thread ID",
    folder_path: "Folder Path",
    copy_name: "Copy Name",
    reveal: by_platform(
        "Reveal in Finder",
        "Show in File Explorer",
        "Show in File Manager",
    ),
    manage: "Manage",
    turn_on: "Turn On",
    turn_off: "Turn Off",
    pin: "Pin",
    unpin: "Unpin",
    mute: "Mute Notifications",
    rename: "Rename…",
    cancel_run: "Cancel Run…",
    delete: "Delete…",
};

static KO: Text = Text {
    open: "열기",
    open_thread: "스레드 열기",
    show_in_run: "워크플로우에서 보기",
    copy: "복사",
    title: "제목",
    run_id: "워크플로우 ID",
    subject_link: |kind| match kind {
        "issue" => "이슈 링크",
        "pull_request" => "풀 리퀘스트 링크",
        _ => "링크",
    },
    thread_link: "스레드 링크",
    thread_id: "스레드 ID",
    folder_path: "폴더 경로",
    copy_name: "이름 복사",
    reveal: by_platform(
        "Finder에서 보기",
        "파일 탐색기에서 보기",
        "파일 관리자에서 보기",
    ),
    manage: "관리",
    turn_on: "켜기",
    turn_off: "끄기",
    pin: "고정",
    unpin: "고정 해제",
    mute: "알림 끄기",
    rename: "이름 변경…",
    cancel_run: "워크플로우 끝내기…",
    delete: "삭제…",
};
