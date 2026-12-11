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
    pub issues: &'static str,
    /// The heading over the issues with no milestone.
    pub no_milestone: &'static str,
    pub all: &'static str,
    pub mine: &'static str,
    pub refresh: &'static str,
    pub settle: &'static str,
    pub settle_done: &'static str,
    pub open_pull_request: &'static str,
    pub start_thread: &'static str,
    pub open_on_github: &'static str,
    pub no_issues: &'static str,
    pub no_issues_mine: &'static str,
    pub truncated: &'static str,
    pub signed_out: &'static str,
    pub not_found: &'static str,
    pub rate_limited: &'static str,
    pub read_failed: &'static str,
    pub assignees: &'static str,
    /// What a new thread started from an issue's row holds in its composer:
    /// the issue's number, title and link.
    pub resolve_prompt: fn(u64, &str, &str) -> String,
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
}

static EN: Text = Text {
    title: "Work board",
    threads: "Threads",
    issues: "Issues",
    no_milestone: "No milestone",
    all: "All",
    mine: "Mine",
    refresh: "Refresh",
    settle: "Settle",
    settle_done: "Settle done",
    open_pull_request: "Open pull request",
    start_thread: "Start thread",
    open_on_github: "Open on GitHub",
    no_issues: "No open issues.",
    no_issues_mine: "No open issues assigned to you.",
    truncated: "Showing the 500 oldest open issues.",
    signed_out: "Sign in to GitHub to see issues: run gh auth login.",
    not_found: "GitHub can't find this repository, or this account can't see it.",
    rate_limited: "GitHub's rate limit is spent. The board tries again in five minutes.",
    read_failed: "Couldn't read issues.",
    assignees: "Assignees",
    resolve_prompt: |number, title, url| {
        format!("Resolve GitHub issue #{number}: {title}\n\n{url}")
    },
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
};

static KO: Text = Text {
    title: "작업 현황",
    threads: "스레드",
    issues: "이슈",
    no_milestone: "마일스톤 없음",
    all: "전체",
    mine: "내 이슈",
    refresh: "새로고침",
    settle: "완료로 표시",
    settle_done: "완료 정리",
    open_pull_request: "PR 열기",
    start_thread: "스레드 시작",
    open_on_github: "GitHub에서 열기",
    no_issues: "열린 이슈가 없어요.",
    no_issues_mine: "나에게 할당된 열린 이슈가 없어요.",
    truncated: "가장 오래된 열린 이슈 500개만 보여요.",
    signed_out: "이슈를 보려면 GitHub에 로그인하세요. gh auth login을 실행하면 돼요.",
    not_found: "GitHub에서 이 저장소를 찾을 수 없거나, 이 계정으로는 볼 수 없어요.",
    rate_limited: "GitHub 요청 한도를 다 썼어요. 5분 뒤에 다시 읽어요.",
    read_failed: "이슈를 읽지 못했어요.",
    assignees: "담당자",
    resolve_prompt: |number, title, url| {
        format!("GitHub 이슈 #{number}을 해결해 주세요: {title}\n\n{url}")
    },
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
};
