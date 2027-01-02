//! The sidebar's text, in English and Korean: its list, cards and footer,
//! its settings, a thread's menu, the dialogs that rename and remove threads
//! and projects, the archive, and the sidebar's commands in the menu bar, the
//! key map and the palette. The desktop and the web client both read it here,
//! and `docs/l10n.md` governs how it reads.

use jiff::Timestamp;
use tern_core::timestamps::{Ago, Elapsed};
use tern_l10n::{Locale, by_platform};

use crate::hover_card::Branch;
use crate::shown::When;
use crate::status::Status;
use crate::undo::Action;

/// The sidebar's text in `locale`.
pub fn text(locale: Locale) -> &'static Text {
    tern_l10n::pick(locale, &EN, &KO)
}

pub struct Text {
    // The menu bar, the key map and the palette: the sidebar's commands.
    pub menu_find_thread: &'static str,
    pub undo_thread_action: &'static str,
    pub toggle_sidebar: &'static str,
    pub previous_thread: &'static str,
    pub next_thread: &'static str,
    pub pin_or_unpin: &'static str,
    pub settle_or_unsettle: &'static str,
    pub regenerate_title: &'static str,
    /// The shortcut that renames what is selected: a thread in the sidebar, or
    /// the open workflow run.
    pub rename_selected: &'static str,
    /// The shortcut that opens the thread listed at this place.
    pub jump_to_thread_n: fn(usize) -> String,
    pub close_archive: &'static str,

    // The sidebar.
    pub search_placeholder: &'static str,
    /// The buttons over the sidebar, as a screen reader names them, and the one of
    /// the threads.
    pub sidebar_tabs: &'static str,
    pub threads: &'static str,
    /// How many workflow runs go on, after the name of the workflows' button.
    pub runs_need_review: fn(usize) -> String,
    pub runs_running: fn(usize) -> String,
    pub no_archived_threads: &'static str,
    pub loading_archive: &'static str,
    pub retry_archive: &'static str,
    pub no_thread_matches: &'static str,
    /// The buttons beside the search, and a project group's.
    pub add_project: &'static str,
    pub new_thread: &'static str,
    /// A server's menu, over its threads, and the footer's button.
    pub remove_server: &'static str,
    pub archived_threads: &'static str,
    // The footer: the servers' line, the pages, and the way back from one,
    // as upstream's.
    pub add_server: &'static str,
    pub dismiss: &'static str,
    pub settings: &'static str,
    pub pull_requests: &'static str,
    pub issues: &'static str,
    pub workflows: &'static str,
    pub usage: &'static str,
    pub back: &'static str,
    pub pressure_memory: &'static str,
    pub pressure_cpu: &'static str,
    pub pressure_both: &'static str,
    pub pressure_help: &'static str,
    pub pinned: &'static str,
    pub snoozed: &'static str,
    pub settled: &'static str,
    pub in_messages: &'static str,
    /// A thread's status in the time's place on its sidebar card.
    pub status_setting_up: &'static str,
    pub status_working: &'static str,
    pub status_waiting: &'static str,
    pub status_approval: &'static str,
    pub status_input: &'static str,
    pub status_limited: &'static str,
    pub status_failed: &'static str,
    pub status_done: &'static str,
    /// How long work has gone on, beside the working status.
    pub elapsed: fn(Elapsed) -> String,
    /// How long ago a thread was active.
    pub ago: fn(Ago) -> String,
    /// The project menu's grouping of one project.
    pub grouping: &'static str,
    pub grouping_global: fn(&str) -> String,

    // The sidebar's settings.
    pub section_sidebar: &'static str,
    pub section_sidebar_help: &'static str,
    pub setting_working_shelf: &'static str,
    pub setting_working_shelf_help: &'static str,
    pub setting_working_shelf_keywords: &'static str,
    pub setting_grouping: &'static str,
    pub setting_grouping_help: &'static str,
    pub setting_grouping_keywords: &'static str,
    pub grouping_repository: &'static str,
    pub grouping_repository_path: &'static str,
    pub grouping_separate: &'static str,
    pub setting_project_order: &'static str,
    pub setting_project_order_help: &'static str,
    pub setting_project_order_keywords: &'static str,
    pub setting_thread_order: &'static str,
    pub setting_thread_order_help: &'static str,
    pub setting_thread_order_keywords: &'static str,
    /// Its label, what it does, and words it is also found by.
    pub setting_settle_after: [&'static str; 3],
    /// What it counts, for one and for more.
    pub days: [&'static str; 2],
    pub order_last_message: &'static str,
    pub order_manual: &'static str,
    pub order_created: &'static str,
    /// The row layout's items, where settings place them.
    pub row_item_title: &'static str,
    pub row_item_project_icon: &'static str,
    pub row_item_project_name: &'static str,
    pub row_item_environment: &'static str,
    pub row_item_branch: &'static str,
    pub row_item_pull_request: &'static str,
    pub row_item_provider: &'static str,
    pub row_item_time: &'static str,
    pub setting_row_item_help: &'static str,
    pub setting_row_item_keywords: &'static str,
    pub setting_row_reset: &'static str,
    pub setting_row_reset_help: &'static str,
    pub row_reset: &'static str,
    pub row_line_top: &'static str,
    pub row_line_middle: &'static str,
    pub row_line_bottom: &'static str,
    pub row_line_hidden: &'static str,

    // A title's regeneration, and the undo notice.
    pub title_kept: &'static str,
    pub title_failed: fn(Option<&str>) -> String,
    /// What the undo notice says was done, to how many threads.
    pub undo_notice: fn(Action, usize) -> String,
    pub undo_with_shortcut: fn(Option<&str>) -> String,

    // A thread's menu, and the archive's.
    pub pin: &'static str,
    pub unpin: &'static str,
    pub move_up: &'static str,
    pub move_down: &'static str,
    pub settle: &'static str,
    pub unsettle: &'static str,
    pub wake: &'static str,
    pub snooze: &'static str,
    pub turn_into_project: &'static str,
    pub move_to_project: &'static str,
    pub mark_read: &'static str,
    pub mark_unread: &'static str,
    pub mute_notifications: &'static str,
    /// The Copy submenu of a thread's menu, and what it copies.
    pub copy: &'static str,
    pub copy_title: &'static str,
    pub copy_thread_link: &'static str,
    pub copy_thread_id: &'static str,
    pub copy_session_id: &'static str,
    pub copy_folder_path: &'static str,
    pub reveal_in_finder: &'static str,
    /// Renames a thread or a project.
    pub rename: &'static str,
    pub change_folder: &'static str,
    pub archive: &'static str,
    pub restore: &'static str,
    pub delete_ellipsis: &'static str,

    /// The menu of several picked threads.
    pub threads_selected: fn(usize) -> String,
    pub mark_read_count: fn(usize) -> String,
    pub mark_unread_count: fn(usize) -> String,
    pub settle_count: fn(usize) -> String,
    pub archive_count: fn(usize) -> String,
    pub clear_selection: &'static str,

    // A project's menu.
    pub new_thread_defaults: &'static str,
    pub copy_path: &'static str,
    pub remove_ellipsis: &'static str,

    // The dialogs that rename and remove threads and projects.
    pub rename_thread: &'static str,
    pub rename_project: &'static str,
    pub remove_project_title: &'static str,
    pub remove_project_body: fn(&str) -> String,
    pub delete_thread_title: &'static str,
    pub delete_thread_body: fn(&str) -> String,
    pub save: &'static str,
    pub remove: &'static str,
    pub delete: &'static str,
    pub cancel: &'static str,

    // A thread's hover card.
    pub branch_checking: &'static str,
    pub branch_detached: &'static str,
    pub branch_unavailable: &'static str,
    pub branch_recorded: fn(&str) -> String,
    pub branch_expected: fn(&str) -> String,
    /// The agents that ran the thread before, listed.
    pub hover_handed_off_from: fn(&str) -> String,
    pub hover_terminals: fn(usize) -> String,
    pub hover_usage_limit: &'static str,
    pub hover_error: &'static str,
    /// The pull requests past those a card lists.
    pub hover_more: fn(usize) -> String,
}

impl When {
    /// What the place of the time on a card says at `now`: the status, or how long ago the
    /// thread was active.
    pub fn words(self, now: Timestamp, t: &Text) -> String {
        let says = match self {
            Self::Active(at) => return (t.ago)(at.map_or(Ago::Now, |at| Ago::between(at, now))),
            Self::Status(Status::Working(Some(since))) => {
                let elapsed = (t.elapsed)(Elapsed::between(since, now));
                return format!("{} {elapsed}", t.status_working);
            }
            Self::Status(Status::Working(None)) => t.status_working,
            Self::Status(Status::SettingUp) => t.status_setting_up,
            Self::Status(Status::Waiting) => t.status_waiting,
            Self::Status(Status::Approval) => t.status_approval,
            Self::Status(Status::Input) => t.status_input,
            Self::Status(Status::Limited) => t.status_limited,
            Self::Status(Status::Failed) => t.status_failed,
            Self::Status(Status::Done) => t.status_done,
        };
        says.to_owned()
    }
}

impl<N: AsRef<str>> Branch<N> {
    /// What names it: its own name, or words for one that is not known for certain.
    pub fn words(&self, t: &Text) -> String {
        match self {
            Self::CheckedOut(branch) => branch.as_ref().to_owned(),
            Self::Detached => t.branch_detached.to_owned(),
            Self::Reading => t.branch_checking.to_owned(),
            Self::Unavailable => t.branch_unavailable.to_owned(),
            Self::Recorded(branch) => (t.branch_recorded)(branch.as_ref()),
        }
    }
}

static EN: Text = Text {
    menu_find_thread: "Find Thread",
    undo_thread_action: "Undo Thread Action",
    toggle_sidebar: "Toggle Sidebar",
    previous_thread: "Previous Thread",
    next_thread: "Next Thread",
    pin_or_unpin: "Pin or Unpin",
    settle_or_unsettle: "Settle or Unsettle",
    regenerate_title: "Regenerate Title",
    rename_selected: "Rename",
    jump_to_thread_n: |n| format!("Open Thread {n} in the List"),
    close_archive: "Close Archived Threads",

    search_placeholder: "Search",
    sidebar_tabs: "What the sidebar lists",
    threads: "Threads",
    runs_need_review: |count| match count {
        1 => "1 needs review".into(),
        count => format!("{count} need review"),
    },
    runs_running: |count| format!("{count} running"),
    no_archived_threads: "No archived threads.",
    loading_archive: "Loading archived threads…",
    retry_archive: "Try again",
    no_thread_matches: "No thread matches.",
    add_project: "Add project",
    new_thread: "New thread",
    remove_server: "Remove server…",
    archived_threads: "Archived threads",
    add_server: "Add server",
    dismiss: "Dismiss",
    settings: "Settings",
    pull_requests: "Pull requests",
    issues: "Issues",
    workflows: "Workflows",
    usage: "Usage",
    back: "Back",
    pressure_memory: "High memory pressure",
    pressure_cpu: "High CPU pressure",
    pressure_both: "High memory and CPU pressure",
    pressure_help: "Stopping a heavy thread can help.",
    pinned: "Pinned",
    snoozed: "Snoozed",
    settled: "Settled",
    in_messages: "In messages",
    status_setting_up: "Setting up",
    status_working: "Working",
    status_waiting: "Waiting",
    status_approval: "Approval",
    status_input: "Input",
    status_limited: "Limited",
    status_failed: "Failed",
    status_done: "Done",
    elapsed: |elapsed| match elapsed {
        Elapsed::Seconds(seconds) => format!("{seconds}s"),
        Elapsed::Minutes(minutes) => format!("{minutes}m"),
        Elapsed::HoursMinutes(hours, minutes) => format!("{hours}h {minutes}m"),
    },
    ago: |ago| match ago {
        Ago::Now => "now".into(),
        Ago::Minutes(minutes) => format!("{minutes}m"),
        Ago::Hours(hours) => format!("{hours}h"),
        Ago::Days(days) => format!("{days}d"),
    },
    grouping: "Grouping",
    grouping_global: |mode| format!("Default ({mode})"),

    section_sidebar: "Sidebar",
    section_sidebar_help: "Thread cards, groups and their order",
    setting_working_shelf: "Working shelf",
    setting_working_shelf_help: "Show threads at work as cards at the top. They return to their group when they need you.",
    setting_working_shelf_keywords: "working running shelf cards",
    setting_grouping: "Project grouping",
    setting_grouping_help: "Which projects share a group. A project's menu can set its own.",
    setting_grouping_keywords: "group repository worktree folder",
    grouping_repository: "By repository",
    grouping_repository_path: "By repository path",
    grouping_separate: "Keep separate",
    setting_project_order: "Project order",
    setting_project_order_help: "How the project groups are ordered.",
    setting_project_order_keywords: "sort projects groups",
    setting_thread_order: "Thread order",
    setting_thread_order_help: "Drag threads within a group to switch to manual order.",
    setting_thread_order_keywords: "sort threads manual drag",
    setting_settle_after: [
        "Settle threads with no activity",
        "Settles a thread and closes its terminals after this long. More days leave a longer list. Fewer settle many at once. Up to 90, 7 by default.",
        "settled automatic auto inactive idle days clean up terminal",
    ],
    days: ["day", "days"],
    order_last_message: "Last user message",
    order_created: "Created at",
    order_manual: "Manual",
    row_item_title: "Thread title",
    row_item_project_icon: "Project icon",
    row_item_project_name: "Project name",
    row_item_environment: "Machine",
    row_item_branch: "Branch",
    row_item_pull_request: "Pull request",
    row_item_provider: "Provider",
    row_item_time: "Time and status",
    setting_row_item_help: "Which line of a thread card shows it.",
    setting_row_item_keywords: "sidebar thread rows card layout line",
    setting_row_reset: "Card layout",
    setting_row_reset_help: "Puts every item back on its usual line and in its usual order.",
    row_reset: "Reset",
    row_line_top: "Top",
    row_line_middle: "Middle",
    row_line_bottom: "Bottom",
    row_line_hidden: "Hidden",

    title_kept: "Title kept: the current one already fits.",
    title_failed: |reason| {
        format!(
            "Could not regenerate the title: {}",
            reason.unwrap_or("Title generation failed.")
        )
    },
    undo_notice: |action, count| {
        let done = match action {
            Action::Settled => "Settled",
            Action::Snoozed => "Snoozed",
            Action::Unpinned => "Unpinned",
            Action::Archived => "Archived",
        };
        let threads = if count == 1 { "thread" } else { "threads" };
        format!("{done} {count} {threads}")
    },
    undo_with_shortcut: |shortcut| match shortcut {
        Some(shortcut) => format!("Undo ({shortcut})"),
        None => "Undo".into(),
    },

    pin: "Pin",
    unpin: "Unpin",
    move_up: "Move Up",
    move_down: "Move Down",
    settle: "Settle",
    unsettle: "Unsettle",
    wake: "Wake",
    snooze: "Snooze",
    turn_into_project: "Turn into Project",
    move_to_project: "Move to Project",
    mark_read: "Mark as read",
    mark_unread: "Mark as unread",
    mute_notifications: "Mute Notifications",
    copy: "Copy",
    copy_title: "Title",
    copy_thread_link: "Thread Link",
    copy_thread_id: "Thread ID",
    copy_session_id: "Provider Session ID",
    copy_folder_path: "Folder Path",
    reveal_in_finder: by_platform(
        "Reveal in Finder",
        "Show in File Explorer",
        "Show in File Manager",
    ),
    rename: "Rename",
    change_folder: "Change Folder",
    archive: "Archive",
    restore: "Restore",
    delete_ellipsis: "Delete…",

    threads_selected: |count| format!("{count} threads selected"),
    mark_read_count: |count| format!("Mark {count} as Read"),
    mark_unread_count: |count| format!("Mark {count} as Unread"),
    settle_count: |count| format!("Settle {count}"),
    archive_count: |count| format!("Archive {count}"),
    clear_selection: "Clear Selection",

    new_thread_defaults: "New Thread Defaults…",
    copy_path: "Copy Path",
    remove_ellipsis: "Remove…",

    rename_thread: "Rename thread",
    rename_project: "Rename project",
    remove_project_title: "Remove project?",
    remove_project_body: |title| {
        format!(
            "“{title}” and its threads will be removed from the server. Its folder stays on disk."
        )
    },
    delete_thread_title: "Delete thread?",
    delete_thread_body: |title| {
        format!("“{title}” and its history will be deleted. This cannot be undone.")
    },
    save: "Save",
    remove: "Remove",
    delete: "Delete",
    cancel: "Cancel",

    branch_checking: "Checking branch…",
    branch_detached: "Detached HEAD",
    branch_unavailable: "Branch unavailable",
    branch_recorded: |branch| format!("Recorded as {branch}"),
    branch_expected: |branch| format!("Thread expects {branch}"),
    hover_handed_off_from: |names| format!("Handed off from {names}"),
    hover_terminals: |count| {
        if count == 1 {
            "1 terminal process running".to_owned()
        } else {
            format!("{count} terminal processes running")
        }
    },
    hover_usage_limit: "Usage limit reached",
    hover_error: "Error occurred",
    hover_more: |count| format!("+{count} more"),
};

static KO: Text = Text {
    menu_find_thread: "스레드 찾기",
    undo_thread_action: "스레드 작업 실행 취소",
    toggle_sidebar: "사이드바 보기/숨기기",
    previous_thread: "이전 스레드",
    next_thread: "다음 스레드",
    pin_or_unpin: "고정 또는 고정 해제",
    settle_or_unsettle: "완료 표시 또는 해제",
    regenerate_title: "제목 다시 만들기",
    rename_selected: "이름 변경",
    jump_to_thread_n: |n| format!("목록의 {n}번째 스레드 열기"),
    close_archive: "보관된 스레드 닫기",

    search_placeholder: "검색",
    sidebar_tabs: "사이드바에 보여 줄 목록",
    threads: "스레드",
    runs_need_review: |count| format!("확인 필요 {count}개"),
    runs_running: |count| format!("진행 중 {count}개"),
    no_archived_threads: "보관된 스레드가 없어요.",
    loading_archive: "보관된 스레드를 불러오는 중…",
    retry_archive: "다시 시도",
    no_thread_matches: "일치하는 스레드가 없어요.",
    add_project: "프로젝트 추가",
    new_thread: "새 스레드",
    remove_server: "서버 제거…",
    archived_threads: "보관된 스레드",
    add_server: "서버 추가",
    dismiss: "닫기",
    settings: "설정",
    pull_requests: "풀 리퀘스트",
    issues: "이슈",
    workflows: "워크플로우",
    usage: "사용량",
    back: "뒤로",
    pressure_memory: "메모리가 부족해요",
    pressure_cpu: "CPU가 과부하 상태예요",
    pressure_both: "메모리가 부족하고 CPU가 과부하 상태예요",
    pressure_help: "사용량이 많은 스레드를 중지하면 부담을 줄일 수 있어요.",
    pinned: "고정됨",
    snoozed: "미뤄 둠",
    settled: "완료됨",
    in_messages: "메시지에서 찾음",
    status_setting_up: "준비 중",
    status_working: "작업 중",
    status_waiting: "대기 중",
    status_approval: "승인 대기",
    status_input: "입력 대기",
    status_limited: "한도 도달",
    status_failed: "실패",
    status_done: "완료",
    elapsed: |elapsed| match elapsed {
        Elapsed::Seconds(seconds) => format!("{seconds}초"),
        Elapsed::Minutes(minutes) => format!("{minutes}분"),
        Elapsed::HoursMinutes(hours, minutes) => format!("{hours}시간 {minutes}분"),
    },
    ago: |ago| match ago {
        Ago::Now => "지금".into(),
        Ago::Minutes(minutes) => format!("{minutes}분"),
        Ago::Hours(hours) => format!("{hours}시간"),
        Ago::Days(days) => format!("{days}일"),
    },
    grouping: "묶는 방식",
    grouping_global: |mode| format!("기본값 ({mode})"),

    section_sidebar: "사이드바",
    section_sidebar_help: "스레드 카드와 그룹, 정렬",
    setting_working_shelf: "작업 중인 스레드 맨 위에 표시",
    setting_working_shelf_help: "카드로 모아 두고 확인할 일이 생기면 원래 그룹으로 돌려보내요.",
    setting_working_shelf_keywords: "작업 실행 맨 위 카드 working shelf",
    setting_grouping: "프로젝트 묶기",
    setting_grouping_help: "어떤 프로젝트를 한 그룹으로 묶을지 정해요. 프로젝트 메뉴에서 따로 정할 수도 있어요.",
    setting_grouping_keywords: "그룹 저장소 워크트리 폴더 group",
    grouping_repository: "저장소별",
    grouping_repository_path: "저장소 경로별",
    grouping_separate: "묶지 않음",
    setting_project_order: "프로젝트 순서",
    setting_project_order_help: "프로젝트 그룹을 정렬하는 기준이에요.",
    setting_project_order_keywords: "정렬 프로젝트 그룹 sort",
    setting_thread_order: "스레드 순서",
    setting_thread_order_help: "그룹 안에서 스레드를 끌어 옮기면 직접 정렬로 바뀌어요.",
    setting_thread_order_keywords: "정렬 스레드 직접 드래그 sort",
    setting_settle_after: [
        "활동이 없는 스레드 완료하기",
        "이만큼 쉰 스레드를 ‘완료됨’으로 옮기고 터미널을 닫아요. 늘리면 목록에 쌓이고 줄이면 한꺼번에 완료돼요. 최대 90일, 기본값은 7일이에요.",
        "완료 완료됨 자동 정리 기간 날짜 일 터미널 settle auto inactive days",
    ],
    days: ["일", "일"],
    order_last_message: "마지막 사용자 메시지",
    order_created: "만든 시각",
    order_manual: "직접 정렬",
    row_item_title: "스레드 제목",
    row_item_project_icon: "프로젝트 아이콘",
    row_item_project_name: "프로젝트 이름",
    row_item_environment: "컴퓨터",
    row_item_branch: "브랜치",
    row_item_pull_request: "풀 리퀘스트",
    row_item_provider: "에이전트",
    row_item_time: "시간과 상태",
    setting_row_item_help: "스레드 카드의 어느 줄에 보일지 정해요.",
    setting_row_item_keywords: "사이드바 스레드 행 카드 줄 레이아웃",
    setting_row_reset: "카드 배치",
    setting_row_reset_help: "모든 항목을 원래 줄과 순서로 되돌려요.",
    row_reset: "초기화",
    row_line_top: "위",
    row_line_middle: "가운데",
    row_line_bottom: "아래",
    row_line_hidden: "숨김",

    title_kept: "지금 제목이 잘 맞아서 그대로 뒀어요.",
    title_failed: |reason| match reason {
        Some(reason) => format!("제목을 다시 만들지 못했어요: {reason}"),
        None => "제목을 다시 만들지 못했어요.".to_owned(),
    },
    undo_notice: |action, count| {
        let done = match action {
            Action::Settled => "완료로 표시했어요",
            Action::Snoozed => "미뤘어요",
            Action::Unpinned => "고정 해제했어요",
            Action::Archived => "보관했어요",
        };
        format!("스레드 {count}개를 {done}")
    },
    undo_with_shortcut: |shortcut| match shortcut {
        Some(shortcut) => format!("실행 취소 ({shortcut})"),
        None => "실행 취소".into(),
    },

    pin: "고정",
    unpin: "고정 해제",
    move_up: "위로 이동",
    move_down: "아래로 이동",
    settle: "완료로 표시",
    unsettle: "완료 해제",
    wake: "미루기 해제",
    snooze: "미루기",
    turn_into_project: "프로젝트로 만들기",
    move_to_project: "프로젝트로 이동",
    mark_read: "읽음으로 표시",
    mark_unread: "읽지 않음으로 표시",
    mute_notifications: "알림 끄기",
    copy: "복사",
    copy_title: "제목",
    copy_thread_link: "스레드 링크",
    copy_thread_id: "스레드 ID",
    copy_session_id: "에이전트 세션 ID",
    copy_folder_path: "폴더 경로",
    reveal_in_finder: by_platform(
        "Finder에서 보기",
        "파일 탐색기에서 보기",
        "파일 관리자에서 보기",
    ),
    rename: "이름 변경",
    change_folder: "폴더 변경",
    archive: "보관",
    restore: "복원",
    delete_ellipsis: "삭제…",

    threads_selected: |count| format!("스레드 {count}개 선택됨"),
    mark_read_count: |count| format!("{count}개 읽음으로 표시"),
    mark_unread_count: |count| format!("{count}개 읽지 않음으로 표시"),
    settle_count: |count| format!("{count}개 완료로 표시"),
    archive_count: |count| format!("{count}개 보관"),
    clear_selection: "선택 해제",

    new_thread_defaults: "새 스레드 기본값…",
    copy_path: "경로 복사",
    remove_ellipsis: "제거…",

    rename_thread: "스레드 이름 변경",
    rename_project: "프로젝트 이름 변경",
    remove_project_title: "프로젝트를 제거할까요?",
    remove_project_body: |title| {
        format!("“{title}” 프로젝트와 스레드가 서버에서 제거돼요. 폴더는 디스크에 그대로 남아요.")
    },
    delete_thread_title: "스레드를 삭제할까요?",
    delete_thread_body: |title| {
        format!("“{title}” 스레드와 대화 기록이 삭제돼요. 되돌릴 수 없어요.")
    },
    save: "저장",
    remove: "제거",
    delete: "삭제",
    cancel: "취소",

    branch_checking: "브랜치 확인 중…",
    branch_detached: "Detached HEAD",
    branch_unavailable: "브랜치를 확인할 수 없어요",
    branch_recorded: |branch| format!("원래 브랜치 {branch}"),
    branch_expected: |branch| format!("스레드 브랜치 {branch}"),
    hover_handed_off_from: |names| format!("{names}에서 넘겨받음"),
    hover_terminals: |count| format!("터미널 프로세스 {count}개 실행 중"),
    hover_usage_limit: "한도 도달",
    hover_error: "오류 발생",
    hover_more: |count| format!("+{count}개 더"),
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_card_that_stays_the_same_says_another_time_as_that_passes() {
        let t = text(Locale::English);
        let at = |time: &str| format!("2026-12-01T12:{time}Z").parse().unwrap();
        let active = When::Active(Some(at("00:00")));
        assert_eq!(active.words(at("05:00"), t), "5m");
        assert_eq!(active.words(at("06:00"), t), "6m");
        let working = When::Status(Status::Working(Some(at("00:00"))));
        assert_ne!(working.words(at("00:05"), t), working.words(at("00:06"), t));
        let done = When::Status(Status::Done);
        assert_eq!(done.words(at("05:00"), t), t.status_done);
    }
}
