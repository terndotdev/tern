//! The work board's text, in English and Korean. `docs/l10n.md` governs how
//! it reads.

use gpui_kit::App;
use tern_l10n::Locale;
use tern_work_board::work::WorkState;

/// The board's text in the language the window shows.
pub fn t(cx: &App) -> &'static Text {
    tern_ui::text::pick(cx, &EN, &KO)
}

/// The board's text in `locale`.
pub fn text(locale: Locale) -> &'static Text {
    tern_l10n::pick(locale, &EN, &KO)
}

pub struct Text {
    pub title: &'static str,
    pub threads: &'static str,
    pub queue: &'static str,
    /// The heading over queued items with no slot, among others that have one.
    pub no_slot: &'static str,
    pub needs_input: &'static str,
    pub failed: &'static str,
    pub usage_limit: &'static str,
    pub waiting_for_review: &'static str,
    pub working: &'static str,
    pub waiting_on_ci: &'static str,
    pub waiting_to_merge: &'static str,
    pub done: &'static str,
    pub checks_pending: &'static str,
    pub checks_passing: &'static str,
    pub checks_failing: &'static str,
    pub no_checks: &'static str,
    pub merged: &'static str,
    pub closed: &'static str,
    pub queue_unreadable: &'static str,
    pub queue_newer: fn(u64) -> String,
    pub kind_server: &'static str,
    pub kind_ui: &'static str,
    pub kind_bug: &'static str,
    pub kind_docs: &'static str,
}

impl Text {
    /// What `state` reads as.
    pub fn state(&self, state: WorkState) -> &'static str {
        match state {
            WorkState::NeedsInput => self.needs_input,
            WorkState::Failed => self.failed,
            WorkState::UsageLimit => self.usage_limit,
            WorkState::WaitingForReview => self.waiting_for_review,
            WorkState::Working => self.working,
            WorkState::WaitingOnCi => self.waiting_on_ci,
            WorkState::WaitingToMerge => self.waiting_to_merge,
            WorkState::Done => self.done,
        }
    }

    /// A queued item's kind as the board shows it: the kinds tern knows in
    /// the window's language, others as written.
    pub fn kind<'a>(&self, kind: &'a str) -> &'a str {
        match kind.to_ascii_lowercase().as_str() {
            "server" => self.kind_server,
            "ui" => self.kind_ui,
            "bug" => self.kind_bug,
            "docs" => self.kind_docs,
            _ => kind,
        }
    }
}

static EN: Text = Text {
    title: "Work board",
    threads: "Threads",
    queue: "Queue",
    no_slot: "Other",
    needs_input: "Needs input",
    failed: "Failed",
    usage_limit: "Usage limit hit",
    waiting_for_review: "Waiting for review",
    working: "Working",
    waiting_on_ci: "Waiting on CI",
    waiting_to_merge: "Waiting to merge",
    done: "Done",
    checks_pending: "Checks running",
    checks_passing: "Checks passed",
    checks_failing: "Checks failed",
    no_checks: "No checks",
    merged: "Merged",
    closed: "Closed",
    queue_unreadable: "Can't read queue.json.",
    queue_newer: |version| format!("queue.json is version {version}. Update tern to read it."),
    kind_server: "Server",
    kind_ui: "UI",
    kind_bug: "Bug",
    kind_docs: "Docs",
};

static KO: Text = Text {
    title: "작업 현황",
    threads: "스레드",
    queue: "대기열",
    no_slot: "기타",
    needs_input: "입력 필요",
    failed: "실패",
    usage_limit: "한도 도달",
    waiting_for_review: "리뷰 대기",
    working: "작업 중",
    waiting_on_ci: "CI 대기",
    waiting_to_merge: "병합 대기",
    done: "완료",
    checks_pending: "체크 진행 중",
    checks_passing: "체크 통과",
    checks_failing: "체크 실패",
    no_checks: "체크 없음",
    merged: "병합됨",
    closed: "닫힘",
    queue_unreadable: "queue.json을 읽을 수 없어요.",
    queue_newer: |version| {
        format!("queue.json이 버전 {version}이에요. tern을 업데이트하면 읽을 수 있어요.")
    },
    kind_server: "서버",
    kind_ui: "UI",
    kind_bug: "버그",
    kind_docs: "문서",
};
