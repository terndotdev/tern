//! What the page says of the threads agents started, in English and Korean.

use gpui_kit::App;
use tern_l10n::Locale;
use tern_protocol::coordination::{
    CoordinationAskKind, CoordinationIssue, CoordinationOrigin, CoordinationWait,
};
use tern_protocol::issue_list::IssueStateCategory;
use tern_protocol::pull_request::{ChecksState, PullRequestState, ThreadPullRequestLink};

/// The text in the language the window shows.
pub(in crate::workflows) fn t(cx: &App) -> &'static Text {
    match tern_ui::text::locale(cx) {
        Locale::English => &EN,
        Locale::Korean => &KO,
    }
}

pub(in crate::workflows) struct Text {
    /// The page's own `no_runs_hint`, where threads show in the list too.
    pub no_runs_hint: &'static str,
    /// While none of the list is open.
    pub pick: &'static str,
    pub unread: &'static str,
    pub stale_unread: fn(&str) -> String,
    pub(super) coordinator: &'static str,
    pub(super) subagent: &'static str,
    pub(super) thread: &'static str,
    /// How many workers there are, and how many of them work now.
    pub(super) workers: fn(usize, usize) -> String,
    /// The above under their name.
    pub(super) workers_at_work: fn(usize, usize) -> String,
    pub(super) requests_waiting: fn(usize) -> String,
    pub(super) requests: &'static str,
    pub(super) ask: fn(CoordinationAskKind) -> &'static str,
    pub(super) answer: &'static str,
    /// The above for one thread, as a screen reader says it.
    pub(super) answer_in: fn(&str) -> String,
    pub(super) threads: &'static str,
    /// How many finished workers are left out.
    pub(super) older: fn(u32) -> String,
    pub(super) waits_on: fn(CoordinationWait) -> Option<&'static str>,
    pub(super) project: &'static str,
    pub(super) branch: &'static str,
    pub(super) worktree: &'static str,
    pull_request: &'static str,
    issue: &'static str,
    open: &'static str,
    draft: &'static str,
    closed: &'static str,
    merged: &'static str,
    checks: fn(ChecksState) -> Option<&'static str>,
}

impl Text {
    /// What a thread is to the one that started it.
    pub(super) fn role(&self, origin: Option<CoordinationOrigin>) -> &'static str {
        match origin {
            None => self.coordinator,
            Some(CoordinationOrigin::Delegated) => self.subagent,
            Some(CoordinationOrigin::Launched | CoordinationOrigin::Unknown) => self.thread,
        }
    }

    /// A pull request with where it stands, as far as the server read it.
    pub(super) fn pull_request(&self, link: &ThreadPullRequestLink) -> String {
        let name = format!("{} #{}", self.pull_request, link.number);
        let Some(snapshot) = &link.snapshot else {
            return name;
        };
        let state = match snapshot.state {
            PullRequestState::Merged => self.merged,
            PullRequestState::Closed => self.closed,
            _ if snapshot.is_draft => self.draft,
            PullRequestState::Open | PullRequestState::Unknown => self.open,
        };
        match super::open_checks(link).and_then(self.checks) {
            Some(checks) => format!("{name}: {state}. {checks}"),
            None => format!("{name}: {state}"),
        }
    }

    /// An issue with where it stands, as far as the server read it.
    pub(super) fn issue(&self, issue: &CoordinationIssue) -> String {
        let name = format!("{} {}", self.issue, issue.display_key);
        match &issue.state {
            Some(state) => match state.category {
                IssueStateCategory::Open => format!("{name}: {}", self.open),
                IssueStateCategory::Closed => format!("{name}: {}", self.closed),
            },
            None => name,
        }
    }
}

static EN: Text = Text {
    no_runs_hint: "A workflow runs agents step by step and asks you when it needs a decision. Runs show here, and so do threads that an agent starts.",
    pick: "Pick a run or a coordinator to see its steps or threads",
    unread: "Couldn't load the threads agents started",
    stale_unread: |reason| format!("Couldn't update the threads agents started. {reason}"),
    coordinator: "Coordinator",
    subagent: "Subagent",
    thread: "Thread",
    workers: |count, at_work| match (count, at_work) {
        (1, 0) => "1 worker".into(),
        (1, _) => "1 worker working".into(),
        (count, 0) => format!("{count} workers"),
        (count, at_work) => format!("{at_work} of {count} workers working"),
    },
    workers_at_work: |count, at_work| match at_work {
        0 => count.to_string(),
        at_work => format!("{at_work} of {count} working"),
    },
    requests_waiting: |count| match count {
        1 => "1 request waiting".into(),
        count => format!("{count} requests waiting"),
    },
    requests: "Requests",
    ask: |kind| match kind {
        CoordinationAskKind::Approval => "Approval",
        CoordinationAskKind::Question => "Question",
        CoordinationAskKind::Secret => "Secret",
        CoordinationAskKind::Unknown => "Request",
    },
    answer: "Answer in thread",
    answer_in: |thread| format!("Answer in thread {thread}"),
    threads: "Threads",
    older: |count| match count {
        1 => "1 more worker is done and isn't shown.".into(),
        count => format!("{count} more workers are done and aren't shown."),
    },
    waits_on: |wait| match wait {
        CoordinationWait::Threads => Some("Other threads"),
        CoordinationWait::PullRequest => Some("Pull request"),
        CoordinationWait::Background => Some("Background task"),
        CoordinationWait::UsageLimit => Some("Usage limit"),
        // Its state says so.
        CoordinationWait::Queue | CoordinationWait::Unknown => None,
    },
    project: "Project",
    branch: "Branch",
    worktree: "Worktree",
    pull_request: "Pull request",
    issue: "Issue",
    open: "Open",
    draft: "Draft",
    closed: "Closed",
    merged: "Merged",
    checks: |checks| match checks {
        ChecksState::Passing => Some("Checks passed"),
        ChecksState::Failing => Some("Checks failed"),
        ChecksState::Pending => Some("Checks running"),
        ChecksState::Unknown => None,
    },
};

static KO: Text = Text {
    no_runs_hint: "워크플로우는 일을 단계별로 진행하고 결정이 필요할 때 물어봐요. 에이전트가 시작한 스레드도 여기에 보여요.",
    pick: "워크플로우나 코디네이터를 고르면 단계나 스레드가 보여요",
    unread: "에이전트가 시작한 스레드를 불러오지 못했어요",
    stale_unread: |reason| format!("에이전트가 시작한 스레드를 새로 불러오지 못했어요. {reason}"),
    coordinator: "코디네이터",
    subagent: "서브에이전트",
    thread: "스레드",
    workers: |count, at_work| match at_work {
        0 => format!("워커 {count}개"),
        at_work => format!("워커 {count}개 중 {at_work}개 작업 중"),
    },
    workers_at_work: |count, at_work| match at_work {
        0 => format!("{count}개"),
        at_work => format!("{count}개 중 {at_work}개 작업 중"),
    },
    requests_waiting: |count| format!("요청 {count}개 대기 중"),
    requests: "요청",
    ask: |kind| match kind {
        CoordinationAskKind::Approval => "승인 요청",
        CoordinationAskKind::Question => "질문",
        CoordinationAskKind::Secret => "비밀 값 요청",
        CoordinationAskKind::Unknown => "요청",
    },
    answer: "스레드에서 답하기",
    answer_in: |thread| format!("{thread} 스레드에서 답하기"),
    threads: "스레드",
    older: |count| format!("작업이 끝난 워커 {count}개는 표시하지 않았어요."),
    waits_on: |wait| match wait {
        CoordinationWait::Threads => Some("다른 스레드"),
        CoordinationWait::PullRequest => Some("풀 리퀘스트"),
        CoordinationWait::Background => Some("백그라운드 작업"),
        CoordinationWait::UsageLimit => Some("사용량 한도"),
        CoordinationWait::Queue | CoordinationWait::Unknown => None,
    },
    project: "프로젝트",
    branch: "브랜치",
    worktree: "워크트리",
    pull_request: "풀 리퀘스트",
    issue: "이슈",
    open: "열림",
    draft: "초안",
    closed: "닫힘",
    merged: "병합됨",
    checks: |checks| match checks {
        ChecksState::Passing => Some("검사 통과"),
        ChecksState::Failing => Some("검사 실패"),
        ChecksState::Pending => Some("검사 진행 중"),
        ChecksState::Unknown => None,
    },
};
