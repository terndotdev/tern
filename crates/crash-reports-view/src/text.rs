//! What the notice and the dialog of a crash report say. The report itself is
//! in English (`tern_crash_reports::Report::details`).

use gpui_kit::App;
use tern_l10n::mac_or;

pub struct Text {
    pub title: &'static str,
    pub view: &'static str,
    pub dismiss: &'static str,
    pub failed: &'static str,
    pub stopped: &'static str,
    pub low_memory: &'static str,
    pub restarted: &'static str,
    /// Where the reports are kept, given the folder.
    pub kept_in: fn(&str) -> String,
    /// What opening an issue does with the report.
    pub paste: &'static str,
    /// The notice as the browser opens the issue: what tern did, and what is
    /// left to do there.
    pub copied: &'static str,
    pub paste_into_issue: &'static str,
    pub newer: &'static str,
    pub older: &'static str,
    pub copy: &'static str,
    pub open_issue: &'static str,
}

pub static EN: Text = Text {
    title: "tern quit unexpectedly",
    view: "View the report",
    dismiss: "Dismiss",
    failed: "It ran into an error.",
    stopped: "It may have been forced to quit, or the system may have closed it.",
    low_memory: "Memory was running low, so the system may have closed it.",
    restarted: "The computer restarted or lost power while tern was open.",
    kept_in: |folder| {
        format!(
            "Reports stay on this computer, in `{folder}`. They leave out your conversations, sign-ins and home folder."
        )
    },
    paste: mac_or(
        "Opening a GitHub issue copies the full report. Paste it there with ⌘V to help find the cause.",
        "Opening a GitHub issue copies the full report. Paste it there with Ctrl+V to help find the cause.",
    ),
    copied: "Copied the full report",
    paste_into_issue: mac_or(
        "Paste it into the issue with ⌘V.",
        "Paste it into the issue with Ctrl+V.",
    ),
    newer: "Newer report",
    older: "Older report",
    copy: "Copy report",
    open_issue: "Open GitHub issue",
};

pub static KO: Text = Text {
    title: "tern이 예기치 않게 종료됐어요",
    view: "보고서 보기",
    dismiss: "닫기",
    failed: "오류가 발생했어요.",
    stopped: "강제로 종료했거나 시스템이 종료했을 수 있어요.",
    low_memory: "메모리가 부족해서 시스템이 종료했을 수 있어요.",
    restarted: "tern을 사용하는 중에 컴퓨터가 다시 시작됐거나 전원이 꺼졌어요.",
    kept_in: |folder| {
        format!(
            "보고서는 이 컴퓨터의 `{folder}` 폴더에만 저장돼요. 대화 내용, 로그인 정보, 홈 폴더 경로는 들어 있지 않아요."
        )
    },
    paste: mac_or(
        "GitHub 이슈를 열면 전체 보고서가 복사돼요. 이슈에 ⌘V로 붙여 넣으면 원인을 찾는 데 도움이 돼요.",
        "GitHub 이슈를 열면 전체 보고서가 복사돼요. 이슈에 Ctrl+V로 붙여 넣으면 원인을 찾는 데 도움이 돼요.",
    ),
    copied: "전체 보고서를 복사했어요",
    paste_into_issue: mac_or(
        "이슈에 ⌘V로 붙여 넣으세요.",
        "이슈에 Ctrl+V로 붙여 넣으세요.",
    ),
    newer: "다음 보고서",
    older: "이전 보고서",
    copy: "보고서 복사",
    open_issue: "GitHub 이슈 열기",
};

pub fn t(cx: &App) -> &'static Text {
    tern_ui::text::pick(cx, &EN, &KO)
}
