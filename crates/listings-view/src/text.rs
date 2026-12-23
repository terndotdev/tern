//! The Pull Requests and Issues pages' text, in English and Korean. How it
//! reads is in `docs/l10n.md`.

use gpui_kit::App;
use tern_l10n::Locale;
use tern_listings::issues::Due;
use tern_listings::pulls::{Group, Sort};
use tern_protocol::issue_list::{IssueInvolvement, IssueListSort, IssueListState};
use tern_protocol::pull_request::PullRequestState;
use tern_protocol::pull_request_list::{PullRequestInvolvement, PullRequestListState};

pub fn t(cx: &App) -> &'static Text {
    tern_ui::text::pick(cx, &EN, &KO)
}

pub fn text(locale: Locale) -> &'static Text {
    tern_l10n::pick(locale, &EN, &KO)
}

pub struct Text {
    pub pull_requests: &'static str,
    pub issues: &'static str,
    pub back_to_threads: &'static str,
    pub open_pull_requests: &'static str,
    pub open_issues: &'static str,
    pub project_gone: &'static str,
    pub search_pull_requests: &'static str,
    pub search_issues: &'static str,
    pub refresh_pull_requests: &'static str,
    pub refresh_issues: &'static str,
    pub sort: &'static str,
    pub filters: &'static str,
    pub view: &'static str,
    pub grouped: &'static str,
    pub list: &'static str,
    pub state: &'static str,
    pub involvement: &'static str,
    pub project: &'static str,
    pub all_projects: &'static str,
    /// The project menu's choice the setting opens a page on.
    pub current_project: &'static str,
    pub setting_open_on: &'static str,
    pub setting_open_on_help: &'static str,
    pub setting_open_on_keywords: &'static str,
    pub labels: &'static str,
    pub no_labels_listed: &'static str,
    pub all: &'static str,
    pub open: &'static str,
    pub closed: &'static str,
    pub merged: &'static str,
    pub draft: &'static str,
    pub reviewing: &'static str,
    pub authored: &'static str,
    pub assigned: &'static str,
    pub mentioned: &'static str,
    pub recently_updated: &'static str,
    pub newest_created: &'static str,
    pub merge_readiness: &'static str,
    pub blocked_on_me: &'static str,
    pub newest_shown: &'static str,
    pub oldest_shown: &'static str,
    pub largest_shown: &'static str,
    pub smallest_shown: &'static str,
    pub review_requested: &'static str,
    pub others: &'static str,
    pub no_pull_requests: &'static str,
    pub no_pull_requests_hint: &'static str,
    pub pull_requests_unread: &'static str,
    pub unread_projects_hint: &'static str,
    pub no_issues: &'static str,
    pub no_issues_hint: &'static str,
    pub issues_unread: &'static str,
    pub nothing_under_filters: &'static str,
    pub pull_requests_widen_hint: &'static str,
    pub issues_widen_hint: &'static str,
    pub nothing_matches: fn(&str) -> String,
    pub pull_requests_search_hint: &'static str,
    pub issues_search_hint: &'static str,
    pub clear_search: &'static str,
    pub refresh_hint: &'static str,
    pub no_projects: &'static str,
    pub no_projects_pull_requests_hint: &'static str,
    pub no_projects_issues_hint: &'static str,
    pub unsupported: &'static str,
    pub unsupported_hint: &'static str,
    pub offline: &'static str,
    pub loading_pull_requests: &'static str,
    pub loading_issues: &'static str,
    /// The button that ends either list while the server has more.
    pub load_more: &'static str,
    /// The spinner's accessible label while more is read; it shows no text.
    pub loading_more: &'static str,
    pub showing_last: fn(&str) -> String,
    pub open_on_github: &'static str,
    /// A link's menu.
    pub link_open_in_tern: &'static str,
    pub link_open_in_browser: &'static str,
    pub close_detail: &'static str,
    pub loading_detail: &'static str,
    pub no_description: &'static str,
    pub threads: &'static str,
    pub no_threads: &'static str,
    pub start_thread: &'static str,
    /// Heads a pull request's threads while it is not merged.
    pub threads_working: &'static str,
    /// Heads a merged pull request's threads.
    pub threads_worked: &'static str,
    pub no_linked_threads: &'static str,
    pub reviewers: &'static str,
    pub checks: &'static str,
    pub no_checks: &'static str,
    pub comments: &'static str,
    pub closing_pull_requests: &'static str,
    pub conflicts: &'static str,
    pub approved: &'static str,
    pub changes_requested: &'static str,
    pub review_required: &'static str,
    /// A linked thread's agent, on a row: it runs, waits on the user, hit a
    /// usage limit, or its run failed. "Agent failed" so it is not read as
    /// the checks' failure beside it.
    pub agent_working: &'static str,
    pub agent_needs_input: &'static str,
    pub agent_usage_limit: &'static str,
    pub agent_failed: &'static str,
    pub files_changed: fn(u64) -> String,
    pub comment_count: fn(u64) -> String,
    pub more_comments: fn(u64) -> String,
    pub opened_by: fn(&str) -> String,
    /// When a milestone is due, its year only when it is not this year's.
    pub due: fn(Due) -> String,
    pub resolve_prompt: fn(&str, &str, &str) -> String,
    pub minutes_ago: fn(i64) -> String,
    pub hours_ago: fn(i64) -> String,
    pub days_ago: fn(i64) -> String,
    pub just_now: &'static str,
}

impl Text {
    /// The heading of a pull request's threads: in the past once it is
    /// merged, in the present in any other state.
    pub fn pull_threads(&self, state: PullRequestState) -> &'static str {
        match state {
            PullRequestState::Merged => self.threads_worked,
            _ => self.threads_working,
        }
    }

    pub fn pull_state(&self, state: PullRequestListState) -> &'static str {
        match state {
            PullRequestListState::All => self.all,
            PullRequestListState::Open => self.open,
            PullRequestListState::Closed => self.closed,
            PullRequestListState::Merged => self.merged,
        }
    }

    pub fn pull_involvement(&self, involvement: PullRequestInvolvement) -> &'static str {
        match involvement {
            PullRequestInvolvement::All => self.all,
            PullRequestInvolvement::Reviewing => self.reviewing,
            PullRequestInvolvement::Authored => self.authored,
        }
    }

    pub fn issue_state(&self, state: IssueListState) -> &'static str {
        match state {
            IssueListState::All => self.all,
            IssueListState::Open => self.open,
            IssueListState::Closed => self.closed,
        }
    }

    pub fn issue_involvement(&self, involvement: IssueInvolvement) -> &'static str {
        match involvement {
            IssueInvolvement::All => self.all,
            IssueInvolvement::Assigned => self.assigned,
            IssueInvolvement::Authored => self.authored,
            IssueInvolvement::Mentioned => self.mentioned,
        }
    }

    pub fn pull_sort(&self, sort: Sort) -> &'static str {
        match sort {
            Sort::Ready => self.merge_readiness,
            Sort::Blocked => self.blocked_on_me,
            Sort::Updated => self.recently_updated,
            Sort::Newest => self.newest_shown,
            Sort::Oldest => self.oldest_shown,
            Sort::Largest => self.largest_shown,
            Sort::Smallest => self.smallest_shown,
        }
    }

    pub fn issue_sort(&self, sort: IssueListSort) -> &'static str {
        match sort {
            IssueListSort::Updated => self.recently_updated,
            IssueListSort::Created => self.newest_created,
        }
    }

    pub fn group(&self, group: Group) -> Option<&'static str> {
        match group {
            Group::Authored => Some(self.authored),
            Group::ReviewRequested => Some(self.review_requested),
            Group::Others => Some(self.others),
            Group::All => None,
        }
    }
}

static EN: Text = Text {
    pull_requests: "Pull requests",
    issues: "Issues",
    back_to_threads: "Back to threads",
    open_pull_requests: "Open pull requests",
    open_issues: "Open issues",
    project_gone: "That project is no longer in this workspace",
    search_pull_requests: "Search pull requests, or filter with label:bug",
    search_issues: "Search issues, or filter with label:bug",
    refresh_pull_requests: "Refresh pull requests",
    refresh_issues: "Refresh issues",
    sort: "Sort",
    filters: "Filters",
    view: "View",
    grouped: "Grouped",
    list: "List",
    state: "State",
    involvement: "Involvement",
    project: "Project",
    all_projects: "All projects",
    current_project: "Current project",
    setting_open_on: "Pull Requests and Issues pages",
    setting_open_on_help: "The project the pages show when they open. ‘Current project’ shows the open thread's project. The page's project menu can still change it.",
    setting_open_on_keywords: "pull request issue pr page project current all open github filter",
    labels: "Labels",
    no_labels_listed: "No labels on the rows shown",
    all: "All",
    open: "Open",
    closed: "Closed",
    merged: "Merged",
    draft: "Draft",
    reviewing: "Reviewing",
    authored: "Authored",
    assigned: "Assigned",
    mentioned: "Mentioned",
    recently_updated: "Recently updated",
    newest_created: "Newest",
    merge_readiness: "Merge readiness",
    blocked_on_me: "Blocked on me",
    newest_shown: "Newest shown",
    oldest_shown: "Oldest shown",
    largest_shown: "Largest shown",
    smallest_shown: "Smallest shown",
    review_requested: "Review requested",
    others: "Others",
    no_pull_requests: "No pull requests",
    no_pull_requests_hint: "Pull requests from your projects appear here. Use Refresh in the toolbar to check for new ones.",
    pull_requests_unread: "Couldn't read pull requests",
    unread_projects_hint: "Resolve the problems above, then use Refresh in the toolbar.",
    no_issues: "No issues",
    no_issues_hint: "Issues from your projects appear here. Use Refresh in the toolbar to check for new ones.",
    issues_unread: "Couldn't read issues",
    nothing_under_filters: "Nothing under these filters",
    pull_requests_widen_hint: "Widen the state, involvement or project filter to see more.",
    issues_widen_hint: "Widen the state, involvement or project filter, or take a label out of the search.",
    nothing_matches: |query| format!("Nothing matches “{query}”"),
    pull_requests_search_hint: "The hosts were searched for it. Try fewer words, or search by number, author or branch.",
    issues_search_hint: "The hosts were searched for it. Try fewer words, or another label.",
    clear_search: "Clear search",
    refresh_hint: "Use Refresh in the toolbar to try again.",
    no_projects: "No projects in this workspace",
    no_projects_pull_requests_hint: "Add a project, and the pull requests from its repository appear here.",
    no_projects_issues_hint: "Add a project, and the issues from its repository appear here.",
    unsupported: "This server can't list them",
    unsupported_hint: "Update the server or connect to a tern server that supports this list.",
    offline: "Connect to a server to see them.",
    loading_pull_requests: "Loading pull requests",
    loading_issues: "Loading issues",
    load_more: "Load more",
    loading_more: "Loading more",
    showing_last: |error| {
        format!("{error} Showing the last results. Use Refresh in the toolbar to try again.")
    },
    open_on_github: "Open on GitHub",
    link_open_in_tern: "Open in tern",
    link_open_in_browser: "Open in Browser",
    close_detail: "Close",
    loading_detail: "Loading",
    no_description: "No description provided.",
    threads: "Threads",
    no_threads: "No thread works on it yet.",
    start_thread: "Start thread",
    threads_working: "Threads working on it",
    threads_worked: "Threads that worked on it",
    no_linked_threads: "No linked threads",
    reviewers: "Reviewers",
    checks: "Checks",
    no_checks: "No checks reported",
    comments: "Comments",
    closing_pull_requests: "Pull requests that close it",
    conflicts: "Conflicts",
    approved: "Approved",
    changes_requested: "Changes requested",
    review_required: "Review required",
    agent_working: "Working",
    agent_needs_input: "Needs input",
    agent_usage_limit: "Usage limit hit",
    agent_failed: "Agent failed",
    files_changed: |count| {
        if count == 1 {
            "1 file".to_owned()
        } else {
            format!("{count} files")
        }
    },
    comment_count: |count| {
        if count == 1 {
            "1 comment".to_owned()
        } else {
            format!("{count} comments")
        }
    },
    more_comments: |count| format!("{count} earlier comments on GitHub"),
    opened_by: |login| format!("opened by {login}"),
    due: |due| {
        let (month, day) = (due.date.month(), due.date.day());
        if due.this_year {
            format!("Due {month}/{day}")
        } else {
            format!("Due {month}/{day}/{}", due.date.year())
        }
    },
    resolve_prompt: |key, title, url| format!("Resolve GitHub issue {key}: {title}\n\n{url}"),
    minutes_ago: |count| format!("{count}m ago"),
    hours_ago: |count| format!("{count}h ago"),
    days_ago: |count| format!("{count}d ago"),
    just_now: "just now",
};

static KO: Text = Text {
    pull_requests: "풀 리퀘스트",
    issues: "이슈",
    back_to_threads: "스레드로 돌아가기",
    open_pull_requests: "풀 리퀘스트 열기",
    open_issues: "이슈 열기",
    project_gone: "이 프로젝트는 이제 작업 공간에 없어요",
    search_pull_requests: "풀 리퀘스트 검색, label:bug로 거르기",
    search_issues: "이슈 검색, label:bug로 거르기",
    refresh_pull_requests: "풀 리퀘스트 새로고침",
    refresh_issues: "이슈 새로고침",
    sort: "정렬",
    filters: "필터",
    view: "보기",
    grouped: "묶어 보기",
    list: "목록",
    state: "상태",
    involvement: "관여",
    project: "프로젝트",
    all_projects: "모든 프로젝트",
    current_project: "현재 프로젝트",
    setting_open_on: "풀 리퀘스트와 이슈 페이지",
    setting_open_on_help: "페이지를 열 때 보여 줄 프로젝트예요. ‘현재 프로젝트’는 열린 스레드의 프로젝트를 보여요. 연 뒤에도 페이지의 프로젝트 메뉴에서 바꿀 수 있어요.",
    setting_open_on_keywords: "풀 리퀘스트 이슈 페이지 프로젝트 현재 모든 열기 깃허브 pull request issue pr page project current all github",
    labels: "라벨",
    no_labels_listed: "보이는 항목에 라벨이 없어요",
    all: "전체",
    open: "열림",
    closed: "닫힘",
    merged: "병합됨",
    draft: "초안",
    reviewing: "리뷰 중",
    authored: "내가 작성",
    assigned: "나에게 할당",
    mentioned: "나를 언급",
    recently_updated: "최근 업데이트순",
    newest_created: "최신순",
    merge_readiness: "병합 준비순",
    blocked_on_me: "내 차례 먼저",
    newest_shown: "최신순",
    oldest_shown: "오래된순",
    largest_shown: "큰 변경순",
    smallest_shown: "작은 변경순",
    review_requested: "리뷰 요청됨",
    others: "그 외",
    no_pull_requests: "풀 리퀘스트가 없어요",
    no_pull_requests_hint: "프로젝트의 풀 리퀘스트가 여기에 보여요.\n새 항목을 보려면 도구 모음에서 새로고침하세요.",
    pull_requests_unread: "풀 리퀘스트를 읽지 못했어요",
    unread_projects_hint: "위에 표시된 문제를 해결한 뒤 도구 모음에서 새로고침해 주세요.",
    no_issues: "이슈가 없어요",
    no_issues_hint: "프로젝트의 이슈가 여기에 보여요.\n새 항목을 보려면 도구 모음에서 새로고침하세요.",
    issues_unread: "이슈를 읽지 못했어요",
    nothing_under_filters: "이 필터에 맞는 항목이 없어요",
    pull_requests_widen_hint: "상태, 관여, 프로젝트 필터를 넓히면 더 보여요.",
    issues_widen_hint: "필터 조건을 줄이거나 검색에서 라벨을 빼 보세요.",
    nothing_matches: |query| format!("“{query}”와 일치하는 항목이 없어요"),
    pull_requests_search_hint: "검색어를 줄이거나 번호, 작성자 또는 브랜치로 검색해 보세요.",
    issues_search_hint: "검색어를 줄이거나 다른 라벨로 검색해 보세요.",
    clear_search: "검색 지우기",
    refresh_hint: "도구 모음에서 새로고침해 주세요.",
    no_projects: "이 작업 공간에 프로젝트가 없어요",
    no_projects_pull_requests_hint: "프로젝트를 추가하면 저장소의 풀 리퀘스트가 여기에 보여요.",
    no_projects_issues_hint: "프로젝트를 추가하면 저장소의 이슈가 여기에 보여요.",
    unsupported: "이 서버는 목록을 보여 줄 수 없어요",
    unsupported_hint: "서버를 업데이트하거나 이 목록을 지원하는 tern 서버에 연결해 주세요.",
    offline: "서버에 연결하면 보여요.",
    loading_pull_requests: "풀 리퀘스트를 불러오는 중",
    loading_issues: "이슈를 불러오는 중",
    load_more: "더 불러오기",
    loading_more: "더 불러오는 중",
    showing_last: |error| {
        format!(
            "{error} 마지막으로 불러온 목록을 보여 줘요. 다시 시도하려면 도구 모음에서 새로고침해 주세요."
        )
    },
    open_on_github: "GitHub에서 열기",
    link_open_in_tern: "tern에서 열기",
    link_open_in_browser: "브라우저에서 열기",
    close_detail: "닫기",
    loading_detail: "불러오는 중",
    no_description: "설명이 없어요.",
    threads: "스레드",
    no_threads: "아직 작업 중인 스레드가 없어요.",
    start_thread: "스레드 시작",
    threads_working: "작업 중인 스레드",
    threads_worked: "작업했던 스레드",
    no_linked_threads: "연결된 스레드가 없습니다",
    reviewers: "리뷰어",
    checks: "검사",
    no_checks: "보고된 검사가 없어요",
    comments: "댓글",
    closing_pull_requests: "이 이슈를 닫는 풀 리퀘스트",
    conflicts: "충돌",
    approved: "승인됨",
    changes_requested: "변경 요청됨",
    review_required: "리뷰 필요",
    agent_working: "작업 중",
    agent_needs_input: "입력 필요",
    agent_usage_limit: "한도 도달",
    agent_failed: "에이전트 실패",
    files_changed: |count| format!("파일 {count}개"),
    comment_count: |count| format!("댓글 {count}개"),
    more_comments: |count| format!("이전 댓글 {count}개는 GitHub에 있어요"),
    opened_by: |login| format!("{login}님이 열었어요"),
    due: |due| {
        let (month, day) = (due.date.month(), due.date.day());
        if due.this_year {
            format!("{month}월 {day}일 마감")
        } else {
            format!("{}년 {month}월 {day}일 마감", due.date.year())
        }
    },
    resolve_prompt: |key, title, url| {
        format!("GitHub 이슈 {key}을 해결해 주세요: {title}\n\n{url}")
    },
    minutes_ago: |count| format!("{count}분 전"),
    hours_ago: |count| format!("{count}시간 전"),
    days_ago: |count| format!("{count}일 전"),
    just_now: "방금",
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_merged_pull_requests_threads_read_in_the_past() {
        let heading = |state| KO.pull_threads(state);
        assert_eq!(heading(PullRequestState::Merged), "작업했던 스레드");
        assert_eq!(heading(PullRequestState::Open), "작업 중인 스레드");
        assert_eq!(heading(PullRequestState::Closed), "작업 중인 스레드");
    }

    #[test]
    fn a_due_date_names_its_year_only_when_it_is_not_this_years() {
        let due = |this_year| Due {
            date: jiff::civil::date(2026, 12, 12),
            this_year,
        };
        assert_eq!((KO.due)(due(true)), "12월 12일 마감");
        assert_eq!((KO.due)(due(false)), "2026년 12월 12일 마감");
        assert_eq!((EN.due)(due(true)), "Due 12/12");
        assert_eq!((EN.due)(due(false)), "Due 12/12/2026");
    }
}
