//! What the notice and the dialog of a crash report say. The report itself is
//! in English (`tern_crash_reports::Report::details`).

use gpui_kit::App;

pub struct Text {
    pub title: &'static str,
    pub view: &'static str,
    pub dismiss: &'static str,
    pub panicked: &'static str,
    pub stopped: &'static str,
    pub low_memory: &'static str,
    pub restarted: &'static str,
    /// Where the reports are kept, given the folder.
    pub kept_in: fn(&str) -> String,
    pub paste: &'static str,
    pub newer: &'static str,
    pub older: &'static str,
    pub copy: &'static str,
    pub open_issue: &'static str,
    pub close: &'static str,
}

pub static EN: Text = Text {
    title: "tern quit unexpectedly",
    view: "View the report",
    dismiss: "Dismiss",
    panicked: "It ran into an error.",
    stopped: "It may have been forced to quit, or the system may have closed it.",
    low_memory: "Memory was running low, so the system may have closed it.",
    restarted: "The computer restarted or lost power while tern was open.",
    kept_in: |folder| {
        format!(
            "Reports stay on this computer, in `{folder}`. They leave out your conversations, sign-ins and home folder."
        )
    },
    paste: "To help find the cause, copy the report and paste it into a GitHub issue.",
    newer: "Newer report",
    older: "Older report",
    copy: "Copy report",
    open_issue: "Open GitHub issue",
    close: "Close",
};

pub static KO: Text = Text {
    title: "tern이 예기치 않게 종료됐어요",
    view: "보고서 보기",
    dismiss: "닫기",
    panicked: "오류가 발생했어요.",
    stopped: "강제로 종료했거나 시스템이 종료했을 수 있어요.",
    low_memory: "메모리가 부족해서 시스템이 종료했을 수 있어요.",
    restarted: "tern을 사용하는 중에 컴퓨터가 다시 시작됐거나 전원이 꺼졌어요.",
    kept_in: |folder| {
        format!(
            "보고서는 이 컴퓨터의 `{folder}` 폴더에만 저장돼요. 대화 내용, 로그인 정보, 홈 폴더 경로는 들어 있지 않아요."
        )
    },
    paste: "보고서를 복사해서 GitHub 이슈에 붙여 넣으면 원인을 찾는 데 도움이 돼요.",
    newer: "다음 보고서",
    older: "이전 보고서",
    copy: "보고서 복사",
    open_issue: "GitHub 이슈 열기",
    close: "닫기",
};

pub fn t(cx: &App) -> &'static Text {
    tern_ui::text::pick(cx, &EN, &KO)
}
