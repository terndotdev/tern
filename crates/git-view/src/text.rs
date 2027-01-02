//! The Git views' text, in English and Korean: the Changes, Pull Request
//! and Source Control tabs, the branch picker of a new thread, the Git
//! actions, checking a pull request out, and the git CLI setting.
//! `docs/l10n.md` governs how it reads.

use gpui_kit::App;
use tern_core::timestamps::Ago;
use tern_git::git_actions::Summary;
use tern_l10n::{Locale, by_platform, mac_or};
use tern_protocol::git::ActionPhase;

/// The Git views' text in the language the window shows.
pub fn t(cx: &App) -> &'static Text {
    tern_ui::text::pick(cx, &EN, &KO)
}

/// The Git views' text in `locale`.
pub fn text(locale: Locale) -> &'static Text {
    tern_l10n::pick(locale, &EN, &KO)
}

pub struct Text {
    /// The Changes tab, and the View menu item that shows or hides it.
    pub changes: &'static str,
    pub whole_thread: &'static str,
    pub turn_number: fn(u64) -> String,
    pub latest_turn: fn(u64) -> String,
    pub no_changes_yet: &'static str,
    pub no_changes_yet_hint: &'static str,
    pub nothing_changed: &'static str,
    pub loading_changes: &'static str,
    pub could_not_load_changes: fn(&str) -> String,
    pub diff_cut_short: &'static str,
    pub binary_file: &'static str,
    pub renamed_from: fn(&str) -> String,
    /// The find bar's placeholder over a file's changes.
    pub find_in_changes: &'static str,
    pub choose_workspace: &'static str,
    pub choose_branch: &'static str,
    pub use_previous_worktree: &'static str,
    pub workspace_heading: &'static str,
    pub current_checkout: &'static str,
    pub new_worktree: &'static str,
    /// Follows the folder of a thread that runs in a worktree.
    pub worktree: &'static str,
    pub previous_worktree: &'static str,
    pub worktree_named: fn(&str) -> String,
    pub select_branch: &'static str,
    pub branch_from: fn(&str) -> String,
    pub search_branches: &'static str,
    pub create_branch: fn(&str) -> String,
    pub loading_branches: &'static str,
    pub no_matching_branches: &'static str,
    pub checked_out_in_worktree: &'static str,
    pub no_base_branch: &'static str,
    pub could_not_switch_branch: fn(&str) -> String,
    /// The Pull Request tab, and the View menu item that shows or hides it.
    pub pull_request: &'static str,
    pub pull_request_open: &'static str,
    pub pull_request_draft: &'static str,
    pub pull_request_closed: &'static str,
    pub pull_request_merged: &'static str,
    pub no_pull_request: &'static str,
    pub no_pull_request_body: &'static str,
    pub pull_request_not_read: &'static str,
    pub checks: &'static str,
    pub checks_passing: &'static str,
    pub checks_failing: &'static str,
    pub checks_pending: &'static str,
    /// Passed, failed, pending and skipped checks, leaving out the kinds
    /// there are none of.
    pub check_counts: fn(usize, usize, usize, usize) -> String,
    pub no_checks: &'static str,
    pub loading_checks: &'static str,
    pub could_not_load_checks: fn(&str) -> String,
    pub refresh_checks: &'static str,
    pub required_check: &'static str,
    pub review_approved: &'static str,
    pub review_changes_requested: &'static str,
    pub review_required: &'static str,
    pub open_pull_request_in_browser: &'static str,
    pub copy_pull_request_number: &'static str,
    pub show_pull_request_tooltip: fn(u64) -> String,
    /// The Thread menu item and the button that open the checkout dialog.
    pub checkout_pull_request: &'static str,
    pub checkout_pull_request_title: &'static str,
    pub checkout_pull_request_body: &'static str,
    pub checkout_pull_request_placeholder: &'static str,
    pub checkout_pull_request_invalid: &'static str,
    pub looking_up_pull_request: &'static str,
    pub could_not_find_pull_request: fn(&str) -> String,
    pub check_out_here: &'static str,
    pub check_out_in_new_worktree: &'static str,
    pub could_not_check_out_pull_request: fn(&str) -> String,
    pub not_on_pull_request_head: &'static str,
    // The Git actions of the thread on screen.
    pub git_commit: &'static str,
    pub git_commit_push: &'static str,
    pub git_commit_push_pr: &'static str,
    pub git_push: &'static str,
    pub git_push_pr: &'static str,
    pub git_create_pr: &'static str,
    pub git_pull: &'static str,
    pub git_sync: &'static str,
    pub git_publish: &'static str,
    pub git_checkout_changed: &'static str,
    pub git_more_actions: &'static str,
    pub git_busy: &'static str,
    pub git_no_status: &'static str,
    pub git_status_failed: &'static str,
    pub git_detached: &'static str,
    pub git_up_to_date: &'static str,
    pub git_nothing_to_push: &'static str,
    pub git_diverged: &'static str,
    pub git_behind: &'static str,
    pub git_no_remote: &'static str,
    pub commit_changes: &'static str,
    pub commit_changes_body: &'static str,
    pub commit_message_placeholder: &'static str,
    pub commit_on_new_branch: &'static str,
    pub pushes_to_default_branch: fn(&str) -> String,
    pub push_to_default_title: fn(&str) -> String,
    pub push_to_default_body: fn(&str) -> String,
    pub git_starting: &'static str,
    pub git_creating_branch: &'static str,
    pub git_committing: &'static str,
    pub git_pushing: &'static str,
    pub git_creating_pr: &'static str,
    pub git_running_hook: fn(&str) -> String,
    /// Why a step of a Git action failed. The error line says it failed.
    pub git_step_failed: fn(Option<ActionPhase>, &str) -> String,
    pub git_report: fn(&Summary) -> String,
    /// The thread panel's Git section: a branch with no upstream, and the
    /// changes in the thread's folder.
    pub not_on_remote: &'static str,
    pub panel_files_changed: fn(usize) -> String,
    pub no_changes: &'static str,
    pub source_control: &'static str,
    pub toggle_source_control: &'static str,
    pub stash_changes: &'static str,
    pub stash_changes_ellipsis: &'static str,
    pub show_stashes: &'static str,
    pub stash_changes_title: &'static str,
    pub stash_changes_body: &'static str,
    pub stash_message_placeholder: &'static str,
    pub stash_include_untracked: &'static str,
    pub stash_confirm: &'static str,
    pub stash_count: fn(u64) -> String,
    pub stash_remote: &'static str,
    pub stash_remote_hint: &'static str,
    pub stash_not_repo: &'static str,
    pub stash_no_thread: &'static str,
    pub stash_busy: &'static str,
    pub loading_stashes: &'static str,
    pub refresh_stashes: &'static str,
    pub could_not_read_stashes: fn(&str) -> String,
    pub no_stashes: &'static str,
    pub no_stashes_hint: &'static str,
    pub stashed: &'static str,
    pub nothing_to_stash: &'static str,
    pub stash_applied: &'static str,
    pub stash_popped: &'static str,
    pub stash_dropped: &'static str,
    pub stash_conflicts: fn(bool) -> String,
    pub stash_would_overwrite: fn(&str) -> String,
    pub stash_gone: &'static str,
    pub stash_failed: fn(&str) -> String,
    pub stash_apply: &'static str,
    pub stash_pop: &'static str,
    pub stash_drop: &'static str,
    pub stash_drop_ellipsis: &'static str,
    pub stash_show_changes: &'static str,
    pub stash_untitled: fn(&str) -> String,
    pub stash_scope: fn(&str) -> String,
    pub drop_stash_title: &'static str,
    pub drop_stash_body: fn(&str) -> String,
    /// The label of whether the server fetches, what it does, and words it is
    /// also found by.
    pub setting_fetch: [&'static str; 3],
    /// The same of how many wakes by comments alone end a pull request's watch.
    pub setting_watch_comments: [&'static str; 3],
    /// What they count, for one and for more.
    pub times: [&'static str; 2],
    pub setting_git_cli: &'static str,
    pub setting_git_cli_help: &'static str,
    pub setting_git_cli_keywords: &'static str,
    pub git_cli_found: fn(&str, &str) -> String,
    pub git_cli_none: &'static str,
    pub git_choose_prompt: &'static str,
    pub toggle_changes: &'static str,
    pub toggle_pull_request: &'static str,

    // Words other features show too.
    pub cancel: &'static str,
    pub choose_path_ellipsis: &'static str,
    pub copy_path: &'static str,
    pub copy_link: &'static str,
    pub link_open_in_tern: &'static str,
    pub files_changed: fn(u64) -> String,
    /// How long ago a thread was active.
    pub ago: fn(Ago) -> String,
    pub cli_automatic: &'static str,
    pub cli_checking: &'static str,
    pub cli_failed: fn(&str, &str) -> String,
    pub cli_missing: &'static str,
    pub cli_not_executable: &'static str,
    pub choose_ellipsis: &'static str,
    pub reset_to_automatic: &'static str,
    pub github_star_title: &'static str,
    pub github_star_help: &'static str,
    pub github_star_star: &'static str,
    pub github_star_checking: &'static str,
    pub github_star_no_server: &'static str,
    pub github_star_signed_out: &'static str,
    pub github_star_signed_out_elsewhere: &'static str,
    pub github_star_open_source_control: &'static str,
    pub github_star_starred_title: &'static str,
    pub github_star_starred_help: &'static str,
    pub github_star_offline: &'static str,
    pub github_star_not_allowed: &'static str,
    pub github_star_rate_limited: &'static str,
    pub github_star_check_failed: &'static str,
    pub github_star_star_failed: &'static str,
    pub github_star_retry: &'static str,
}

static EN: Text = Text {
    changes: "Changes",
    whole_thread: "Whole thread",
    turn_number: |turn| format!("Turn {turn}"),
    latest_turn: |turn| format!("Turn {turn}, latest"),
    no_changes_yet: "No changes yet",
    no_changes_yet_hint: "They show here once a turn ends.",
    nothing_changed: "Nothing changed here.",
    loading_changes: "Loading changes…",
    could_not_load_changes: |error| format!("Could not load the changes: {error}"),
    diff_cut_short: "The server cut this diff short, so later files are missing.",
    binary_file: "Binary file, not shown.",
    renamed_from: |path| format!("renamed from {path}"),
    find_in_changes: "Find in changes",
    choose_workspace: "Choose Workspace",
    choose_branch: "Choose Branch",
    use_previous_worktree: "Use Previous Worktree",
    workspace_heading: "Workspace",
    current_checkout: "Current checkout",
    new_worktree: "New worktree",
    worktree: "Worktree",
    previous_worktree: "Previous worktree",
    worktree_named: |name| format!("Worktree {name}"),
    select_branch: "Select branch",
    branch_from: |branch| format!("From {branch}"),
    search_branches: "Search or create a branch",
    create_branch: |name| format!("Create branch “{name}”"),
    loading_branches: "Loading branches…",
    no_matching_branches: "No matching branches",
    checked_out_in_worktree: "in a worktree",
    no_base_branch: "choose a branch for the new worktree to start from",
    could_not_switch_branch: |reason| format!("Could not switch branches: {reason}"),
    pull_request: "Pull Request",
    pull_request_open: "Open",
    pull_request_draft: "Draft",
    pull_request_closed: "Closed",
    pull_request_merged: "Merged",
    no_pull_request: "No pull request",
    no_pull_request_body: "This thread has no linked pull request.",
    pull_request_not_read: "Not read from the host yet.",
    checks: "Checks",
    checks_passing: "All checks have passed",
    checks_failing: "Some checks were not successful",
    checks_pending: "Some checks haven't completed yet",
    check_counts: |passed, failed, pending, skipped| {
        [
            (failed, "failed"),
            (pending, "pending"),
            (passed, "passed"),
            (skipped, "skipped"),
        ]
        .into_iter()
        .filter(|(count, _)| *count > 0)
        .map(|(count, kind)| format!("{count} {kind}"))
        .collect::<Vec<_>>()
        .join(", ")
    },
    no_checks: "No checks reported.",
    loading_checks: "Loading checks…",
    could_not_load_checks: |error| format!("Could not load the checks: {error}"),
    refresh_checks: "Refresh checks",
    required_check: "Required",
    review_approved: "Approved",
    review_changes_requested: "Changes requested",
    review_required: "Awaiting review",
    open_pull_request_in_browser: "Open in Browser",
    copy_pull_request_number: "Copy Pull Request Number",
    show_pull_request_tooltip: |number| format!("Show pull request #{number}"),
    checkout_pull_request: "Open Pull Request in New Thread…",
    checkout_pull_request_title: "Check out a pull request",
    checkout_pull_request_body: "Look up a pull request, then start a thread on its branch in the project's folder or in a new worktree.",
    checkout_pull_request_placeholder: "PR URL, checkout command, #42 or owner/repo#42",
    checkout_pull_request_invalid: "Use a pull request URL, a checkout command, 123, #123 or owner/repo#123.",
    looking_up_pull_request: "Looking it up…",
    could_not_find_pull_request: |error| format!("Could not find the pull request: {error}"),
    check_out_here: "Check Out Here",
    check_out_in_new_worktree: "New Worktree",
    could_not_check_out_pull_request: |error| {
        format!("Could not check out the pull request: {error}")
    },
    not_on_pull_request_head: "Local work kept the worktree off the pull request's latest commit.",
    git_commit: "Commit",
    git_commit_push: "Commit & push",
    git_commit_push_pr: "Commit, push & PR",
    git_push: "Push",
    git_push_pr: "Push & create PR",
    git_create_pr: "Create PR",
    git_pull: "Pull",
    git_sync: "Sync branch",
    git_publish: "Publish repository",
    git_checkout_changed: "The checkout changed or could not be read. Check the branch and try again.",
    git_more_actions: "More Git actions",
    git_busy: "A Git action is running.",
    git_no_status: "Reading the repository.",
    git_status_failed: "Couldn't read the repository.",
    git_detached: "No branch is checked out. Check one out first.",
    git_up_to_date: "The branch is up to date.",
    git_nothing_to_push: "There are no local commits to push.",
    git_diverged: "The branch has diverged from its remote. Rebase or merge first.",
    git_behind: "The remote has new commits. Pull or rebase first.",
    git_no_remote: "Add a remote, such as origin, to push.",
    commit_changes: "Commit changes",
    commit_changes_body: "Leave the message blank to have one written for you.",
    commit_message_placeholder: "Commit message",
    commit_on_new_branch: "Commit on a new branch",
    pushes_to_default_branch: |branch| {
        format!(
            "This pushes to {branch}, the default branch. Commit on a new branch to leave it as it is."
        )
    },
    push_to_default_title: |branch| format!("Push to {branch}?"),
    push_to_default_body: |branch| {
        format!("This pushes the local commits on {branch}, the default branch.")
    },
    git_starting: "Starting…",
    git_creating_branch: "Creating a branch…",
    git_committing: "Committing…",
    git_pushing: "Pushing…",
    git_creating_pr: "Creating the PR…",
    git_running_hook: |hook| format!("Running {hook}…"),
    git_step_failed: |phase, error| {
        let step = match phase {
            Some(ActionPhase::Branch) => "Creating a branch",
            Some(ActionPhase::Commit) => "Commit",
            Some(ActionPhase::Push) => "Push",
            Some(ActionPhase::Pr) => "Creating the PR",
            None => "Git action",
        };
        format!("{step}: {error}")
    },
    git_report: |summary| {
        let mut parts = Vec::new();
        if let Some(branch) = &summary.branch {
            parts.push(format!("Created {branch}"));
        }
        if let Some(commit) = &summary.commit {
            parts.push(format!("Committed {commit}"));
        }
        if let Some(remote) = &summary.pushed_to {
            parts.push(format!("Pushed to {remote}"));
        }
        if let Some(pr) = &summary.pull_request {
            let verb = if pr.created { "Created" } else { "Found" };
            parts.push(match pr.number {
                Some(number) => format!("{verb} PR #{number}"),
                None => format!("{verb} the PR"),
            });
        }
        if parts.is_empty() {
            "Nothing to do".to_owned()
        } else {
            parts.join(", ")
        }
    },
    not_on_remote: "Not on a remote",
    panel_files_changed: |count| match count {
        1 => "1 file changed".to_owned(),
        count => format!("{count} files changed"),
    },
    no_changes: "No changes",
    source_control: "Source Control",
    toggle_source_control: "Toggle Source Control",
    stash_changes: "Stash changes",
    stash_changes_ellipsis: "Stash Changes…",
    show_stashes: "Show Stashes",
    stash_changes_title: "Stash changes",
    stash_changes_body: "Set the working changes aside. You can bring them back later from Source Control.",
    stash_message_placeholder: "Message (optional)",
    stash_include_untracked: "Include untracked files",
    stash_confirm: "Stash",
    stash_count: |count| match count {
        1 => "1 stash".to_owned(),
        count => format!("{count} stashes"),
    },
    stash_remote: mac_or(
        "Stashes need the server on this Mac",
        "Stashes need the server on this computer",
    ),
    stash_remote_hint: "tern runs git in the thread's folder, which it can reach only when the server runs here.",
    stash_not_repo: "This folder isn't a Git repository.",
    stash_no_thread: "Open a thread to see the stashes of its folder.",
    stash_busy: "A stash command is running.",
    loading_stashes: "Loading stashes…",
    refresh_stashes: "Refresh",
    could_not_read_stashes: |error| format!("Couldn't read the stashes: {error}"),
    no_stashes: "No stashes",
    no_stashes_hint: "Stash the working changes to set them aside for later.",
    stashed: "Stashed the changes.",
    nothing_to_stash: "There are no changes to stash.",
    stash_applied: "Applied the stash.",
    stash_popped: "Applied the stash and dropped it.",
    stash_dropped: "Dropped the stash.",
    stash_conflicts: |kept| {
        let kept = if kept { " The stash was kept." } else { "" };
        format!("Applied with conflicts. Resolve them in the conflicted files.{kept}")
    },
    stash_would_overwrite: |files| {
        format!("Your changes to {files} would be overwritten. Commit or stash them first.")
    },
    stash_gone: "That stash is no longer there.",
    stash_failed: |said| format!("git stash failed: {said}"),
    stash_apply: "Apply",
    stash_pop: "Apply and Drop",
    stash_drop: "Drop",
    stash_drop_ellipsis: "Drop…",
    stash_show_changes: "Show Changes",
    stash_untitled: |subject| format!("WIP: {subject}"),
    stash_scope: |title| format!("Stash: {title}"),
    drop_stash_title: "Drop this stash?",
    drop_stash_body: |title| format!("“{title}” will be deleted. This can't be undone."),
    setting_fetch: [
        "Fetch new commits from remotes",
        "Checks the remote whenever tern shows a branch's Git status. Turned off, it saves network traffic, but the number of commits you are behind can be out of date.",
        "git fetch pull remote behind ahead automatic network battery",
    ],
    setting_watch_comments: [
        "Pull request comment checks",
        "Ends a watch after this many checks of comments alone in a row. A higher number uses more of your limits. 10 by default, up to 100.",
        "pr stop watching watch review bot limit wake loop",
    ],
    times: ["time", "times"],
    setting_git_cli: "Git CLI path",
    setting_git_cli_help: by_platform(
        "The git command the Source Control tab runs for stashes. Leave it empty to look on PATH, in Homebrew and in /usr/bin.",
        "The git command the Source Control tab runs for stashes. Leave it empty to look on PATH and where Git for Windows installs it.",
        "The git command the Source Control tab runs for stashes. Leave it empty to look on PATH, in /usr/local/bin and in /usr/bin.",
    ),
    setting_git_cli_keywords: "git cli path binary stash source control",
    git_cli_found: |version, path| format!("Git {version} at {path}."),
    git_cli_none: by_platform(
        "No git command found. Install the Xcode Command Line Tools, or choose where git is.",
        "No git command found. Install Git for Windows, or choose where git is.",
        "No git command found. Install git with your package manager, or choose where it is.",
    ),
    git_choose_prompt: "Choose the git command line tool",
    toggle_changes: "Toggle Changes",
    toggle_pull_request: "Toggle Pull Request",

    // Words other features show too.
    cancel: "Cancel",
    choose_path_ellipsis: "Choose path…",
    copy_path: "Copy Path",
    copy_link: "Copy Link",
    link_open_in_tern: "Open in tern",
    files_changed: |count| match count {
        1 => "1 file changed".to_owned(),
        count => format!("{count} files changed"),
    },
    ago: |ago| match ago {
        Ago::Now => "now".into(),
        Ago::Minutes(minutes) => format!("{minutes}m"),
        Ago::Hours(hours) => format!("{hours}h"),
        Ago::Days(days) => format!("{days}d"),
    },
    cli_automatic: "Automatic",
    cli_checking: "Checking…",
    cli_failed: |path, error| format!("Cannot run {path}: {error}"),
    cli_missing: "there is no file there",
    cli_not_executable: "it is not a program",
    choose_ellipsis: "Choose…",
    reset_to_automatic: "Reset to Automatic",
    github_star_title: "GitHub star",
    github_star_help: "A star helps more people find tern.",
    github_star_star: "Star tern",
    github_star_checking: "Checking whether you starred tern…",
    github_star_no_server: mac_or(
        "This Mac's server isn't connected, so tern can't check your star.",
        "This computer's server isn't connected, so tern can't check your star.",
    ),
    github_star_signed_out: "GitHub isn't connected. Connect it in Source Control.",
    github_star_signed_out_elsewhere: mac_or(
        "GitHub isn't connected on this Mac's server. Switch to that server, then connect it in Source Control.",
        "GitHub isn't connected on this computer's server. Switch to that server, then connect it in Source Control.",
    ),
    github_star_open_source_control: "Open Source Control",
    github_star_starred_title: "Thanks for the star",
    github_star_starred_help: "You starred tern on GitHub.",
    github_star_offline: "Couldn't reach GitHub. Check the network and try again.",
    github_star_not_allowed: "This GitHub account can't check or give stars. Check its token's permissions in Source Control.",
    github_star_rate_limited: "GitHub's request limit is used up. Try again in a few minutes.",
    github_star_check_failed: "Couldn't check your star. Try again.",
    github_star_star_failed: "Couldn't star tern. Try again.",
    github_star_retry: "Try again",
};

static KO: Text = Text {
    changes: "변경 사항",
    whole_thread: "스레드 전체",
    turn_number: |turn| format!("{turn}번째 답변"),
    latest_turn: |turn| format!("{turn}번째 답변 (최근)"),
    no_changes_yet: "아직 변경 사항이 없어요",
    no_changes_yet_hint: "답변이 끝나면 여기에 표시돼요.",
    nothing_changed: "바뀐 내용이 없어요.",
    loading_changes: "변경 사항 불러오는 중…",
    could_not_load_changes: |error| format!("변경 사항을 불러오지 못했어요: {error}"),
    diff_cut_short: "서버에서 diff가 잘려 뒤쪽 파일이 빠져 있어요.",
    binary_file: "바이너리 파일은 표시하지 않아요.",
    renamed_from: |path| format!("{path}에서 이름 변경됨"),
    find_in_changes: "변경 사항에서 찾기",
    choose_workspace: "작업 공간 선택",
    choose_branch: "브랜치 선택",
    use_previous_worktree: "이전 워크트리 사용",
    workspace_heading: "작업 공간",
    current_checkout: "현재 체크아웃",
    new_worktree: "새 워크트리",
    worktree: "워크트리",
    previous_worktree: "이전 워크트리",
    worktree_named: |name| format!("워크트리 {name}"),
    select_branch: "브랜치 선택",
    branch_from: |branch| format!("{branch}에서 시작"),
    search_branches: "브랜치를 찾거나 새로 만들기",
    create_branch: |name| format!("“{name}” 브랜치 만들기"),
    loading_branches: "브랜치를 불러오는 중…",
    no_matching_branches: "일치하는 브랜치가 없어요",
    checked_out_in_worktree: "워크트리에서 사용 중",
    no_base_branch: "새 워크트리가 시작할 브랜치를 고르세요",
    could_not_switch_branch: |reason| format!("브랜치를 바꾸지 못했어요: {reason}"),
    pull_request: "풀 리퀘스트",
    pull_request_open: "열림",
    pull_request_draft: "초안",
    pull_request_closed: "닫힘",
    pull_request_merged: "병합됨",
    no_pull_request: "풀 리퀘스트 없음",
    no_pull_request_body: "이 스레드에 연결된 풀 리퀘스트가 없어요.",
    pull_request_not_read: "아직 호스트에서 불러오지 않았어요.",
    checks: "검사",
    checks_passing: "모든 검사를 통과했어요",
    checks_failing: "통과하지 못한 검사가 있어요",
    checks_pending: "아직 끝나지 않은 검사가 있어요",
    check_counts: |passed, failed, pending, skipped| {
        [
            (failed, "실패"),
            (pending, "진행 중"),
            (passed, "통과"),
            (skipped, "건너뜀"),
        ]
        .into_iter()
        .filter(|(count, _)| *count > 0)
        .map(|(count, kind)| format!("{kind} {count}"))
        .collect::<Vec<_>>()
        .join(", ")
    },
    no_checks: "보고된 검사가 없어요.",
    loading_checks: "검사 불러오는 중…",
    could_not_load_checks: |error| format!("검사를 불러오지 못했어요: {error}"),
    refresh_checks: "검사 새로고침",
    required_check: "필수",
    review_approved: "승인됨",
    review_changes_requested: "변경 요청됨",
    review_required: "리뷰 대기 중",
    open_pull_request_in_browser: "브라우저에서 열기",
    copy_pull_request_number: "풀 리퀘스트 번호 복사",
    show_pull_request_tooltip: |number| format!("풀 리퀘스트 #{number} 보기"),
    checkout_pull_request: "새 스레드에서 풀 리퀘스트 열기…",
    checkout_pull_request_title: "풀 리퀘스트 체크아웃",
    checkout_pull_request_body: "풀 리퀘스트를 찾은 뒤 프로젝트 폴더나 새 워크트리에서 그 브랜치로 스레드를 시작해요.",
    checkout_pull_request_placeholder: "PR URL, 체크아웃 명령, #42 또는 owner/repo#42",
    checkout_pull_request_invalid: "풀 리퀘스트 URL, 체크아웃 명령, 123, #123 또는 owner/repo#123 형식으로 입력하세요.",
    looking_up_pull_request: "찾는 중…",
    could_not_find_pull_request: |error| format!("풀 리퀘스트를 찾지 못했어요: {error}"),
    check_out_here: "여기에 체크아웃",
    check_out_in_new_worktree: "새 워크트리",
    could_not_check_out_pull_request: |error| {
        format!("풀 리퀘스트를 체크아웃하지 못했어요: {error}")
    },
    not_on_pull_request_head: "로컬 변경 사항이 있어서 워크트리를 풀 리퀘스트의 최신 커밋으로 옮기지 않았어요.",
    git_commit: "커밋",
    git_commit_push: "커밋 후 푸시",
    git_commit_push_pr: "커밋, 푸시 후 PR 만들기",
    git_push: "푸시",
    git_push_pr: "푸시 후 PR 만들기",
    git_create_pr: "PR 만들기",
    git_pull: "풀",
    git_sync: "브랜치 동기화",
    git_publish: "저장소 게시",
    git_checkout_changed: "체크아웃이 바뀌었거나 읽을 수 없어요. 브랜치를 확인하고 다시 시도해 주세요.",
    git_more_actions: "Git 작업 더 보기",
    git_busy: "Git 작업이 진행 중이에요.",
    git_no_status: "저장소 상태를 확인하는 중이에요.",
    git_status_failed: "저장소 상태를 읽지 못했어요.",
    git_detached: "체크아웃한 브랜치가 없어요. 먼저 브랜치를 체크아웃하세요.",
    git_up_to_date: "브랜치가 최신 상태예요.",
    git_nothing_to_push: "푸시할 로컬 커밋이 없어요.",
    git_diverged: "브랜치가 원격과 갈라졌어요. 먼저 리베이스하거나 병합하세요.",
    git_behind: "원격에 새 커밋이 있어요. 먼저 풀하거나 리베이스하세요.",
    git_no_remote: "푸시하려면 origin 같은 원격을 추가하세요.",
    commit_changes: "변경 사항 커밋",
    commit_changes_body: "비워 두면 커밋 메시지를 자동으로 작성해요.",
    commit_message_placeholder: "커밋 메시지",
    commit_on_new_branch: "새 브랜치에 커밋",
    pushes_to_default_branch: |branch| {
        format!(
            "기본 브랜치인 {branch}에 푸시해요. {branch}를 그대로 두려면 새 브랜치에 커밋하세요."
        )
    },
    push_to_default_title: |branch| format!("{branch}에 푸시할까요?"),
    push_to_default_body: |branch| format!("기본 브랜치인 {branch}의 로컬 커밋을 푸시해요."),
    git_starting: "시작하는 중…",
    git_creating_branch: "브랜치 만드는 중…",
    git_committing: "커밋하는 중…",
    git_pushing: "푸시하는 중…",
    git_creating_pr: "PR 만드는 중…",
    git_running_hook: |hook| format!("{hook} 실행 중…"),
    git_step_failed: |phase, error| {
        let step = match phase {
            Some(ActionPhase::Branch) => "브랜치 만들기",
            Some(ActionPhase::Commit) => "커밋",
            Some(ActionPhase::Push) => "푸시",
            Some(ActionPhase::Pr) => "PR 만들기",
            None => "Git 작업",
        };
        format!("{step}: {error}")
    },
    git_report: |summary| {
        let mut parts = Vec::new();
        if let Some(branch) = &summary.branch {
            parts.push(format!("{branch} 브랜치 만듦"));
        }
        if let Some(commit) = &summary.commit {
            parts.push(format!("{commit} 커밋함"));
        }
        if let Some(remote) = &summary.pushed_to {
            parts.push(format!("{remote}에 푸시함"));
        }
        if let Some(pr) = &summary.pull_request {
            let verb = if pr.created { "만듦" } else { "찾음" };
            parts.push(match pr.number {
                Some(number) => format!("PR #{number} {verb}"),
                None => format!("PR {verb}"),
            });
        }
        if parts.is_empty() {
            "할 일이 없었어요".to_owned()
        } else {
            parts.join(", ")
        }
    },
    not_on_remote: "로컬 전용",
    panel_files_changed: |count| format!("변경된 파일 {count}개"),
    no_changes: "변경 사항 없음",
    source_control: "소스 제어",
    toggle_source_control: "소스 제어 보기/숨기기",
    stash_changes: "변경 사항 스태시",
    stash_changes_ellipsis: "변경 사항 스태시…",
    show_stashes: "스태시 보기",
    stash_changes_title: "변경 사항 스태시",
    stash_changes_body: "작업 중인 변경 사항을 따로 보관해요. 나중에 소스 제어에서 다시 가져올 수 있어요.",
    stash_message_placeholder: "메시지 (선택)",
    stash_include_untracked: "추적하지 않는 파일 포함",
    stash_confirm: "스태시",
    stash_count: |count| format!("스태시 {count}개"),
    stash_remote: mac_or(
        "서버가 이 Mac에 있을 때만 스태시를 쓸 수 있어요",
        "서버가 이 컴퓨터에 있을 때만 스태시를 쓸 수 있어요",
    ),
    stash_remote_hint: "tern은 스레드 폴더에서 git을 직접 실행해요. 서버가 다른 컴퓨터에 있으면 그 폴더에 닿지 않아요.",
    stash_not_repo: "이 폴더는 Git 저장소가 아니에요.",
    stash_no_thread: "스레드를 열면 그 폴더의 스태시가 보여요.",
    stash_busy: "스태시 명령을 실행하고 있어요.",
    loading_stashes: "스태시를 불러오는 중…",
    refresh_stashes: "새로고침",
    could_not_read_stashes: |error| format!("스태시를 읽지 못했어요: {error}"),
    no_stashes: "스태시가 없어요",
    no_stashes_hint: "작업 중인 변경 사항을 스태시해 두면 나중에 다시 가져올 수 있어요.",
    stashed: "변경 사항을 스태시했어요.",
    nothing_to_stash: "스태시할 변경 사항이 없어요.",
    stash_applied: "스태시를 적용했어요.",
    stash_popped: "스태시를 적용하고 삭제했어요.",
    stash_dropped: "스태시를 삭제했어요.",
    stash_conflicts: |kept| {
        let kept = if kept {
            " 스태시는 그대로 남아 있어요."
        } else {
            ""
        };
        format!("충돌이 생긴 채로 적용했어요. 충돌한 파일에서 해결하세요.{kept}")
    },
    stash_would_overwrite: |files| {
        format!("{files}의 변경 사항을 덮어쓰게 돼요. 먼저 커밋하거나 스태시하세요.")
    },
    stash_gone: "이 스태시는 이미 없어요.",
    stash_failed: |said| format!("git stash가 실패했어요: {said}"),
    stash_apply: "적용",
    stash_pop: "적용 후 삭제",
    stash_drop: "삭제",
    stash_drop_ellipsis: "삭제…",
    stash_show_changes: "변경 사항 보기",
    stash_untitled: |subject| format!("작업 중: {subject}"),
    stash_scope: |title| format!("스태시: {title}"),
    drop_stash_title: "이 스태시를 삭제할까요?",
    drop_stash_body: |title| format!("“{title}” 스태시가 삭제돼요. 되돌릴 수 없어요."),
    setting_fetch: [
        "원격 저장소의 새 커밋 확인",
        "브랜치의 Git 상태를 볼 때마다 원격 저장소도 확인해요. 끄면 네트워크를 덜 쓰지만 받을 커밋 수가 틀릴 수 있어요.",
        "git fetch 페치 가져오기 원격 커밋 풀 자동 네트워크 배터리 remote",
    ],
    setting_watch_comments: [
        "풀 리퀘스트 댓글 확인 횟수",
        "댓글만 이만큼 연달아 확인하면 지켜보기를 끝내요. 늘리면 사용량을 더 써요. 기본 10번, 최대 100번이에요.",
        "pr 감시 그만 리뷰 봇 한도 watch comment",
    ],
    times: ["번", "번"],
    setting_git_cli: "Git CLI 경로",
    setting_git_cli_help: by_platform(
        "소스 제어 탭이 스태시를 다룰 때 쓰는 git 명령의 위치예요. 비워 두면 PATH와 Homebrew, /usr/bin에서 찾아요.",
        "소스 제어 탭이 스태시를 다룰 때 쓰는 git 명령의 위치예요. 비워 두면 PATH와 Git for Windows 설치 위치에서 찾아요.",
        "소스 제어 탭이 스태시를 다룰 때 쓰는 git 명령의 위치예요. 비워 두면 PATH와 /usr/local/bin, /usr/bin에서 찾아요.",
    ),
    setting_git_cli_keywords: "git cli 경로 명령 실행 파일 stash 스태시 소스 제어",
    git_cli_found: |version, path| format!("{path}에서 Git {version}을 찾았어요."),
    git_cli_none: by_platform(
        "git 명령을 찾지 못했어요. Xcode Command Line Tools를 설치하거나 git 위치를 직접 선택하세요.",
        "git 명령을 찾지 못했어요. Git for Windows를 설치하거나 git 위치를 직접 선택하세요.",
        "git 명령을 찾지 못했어요. 패키지 관리자로 git을 설치하거나 git 위치를 직접 선택하세요.",
    ),
    git_choose_prompt: "git 명령줄 도구를 선택하세요",
    toggle_changes: "변경 사항 보기/숨기기",
    toggle_pull_request: "풀 리퀘스트 보기/숨기기",

    // Words other features show too.
    cancel: "취소",
    choose_path_ellipsis: "경로 선택…",
    copy_path: "경로 복사",
    copy_link: "링크 복사",
    link_open_in_tern: "tern에서 열기",
    files_changed: |count| format!("파일 {count}개 변경"),
    ago: |ago| match ago {
        Ago::Now => "지금".into(),
        Ago::Minutes(minutes) => format!("{minutes}분"),
        Ago::Hours(hours) => format!("{hours}시간"),
        Ago::Days(days) => format!("{days}일"),
    },
    cli_automatic: "자동",
    cli_checking: "확인하는 중…",
    cli_failed: |path, error| format!("{path}을(를) 실행할 수 없어요: {error}"),
    cli_missing: "그 위치에 파일이 없어요",
    cli_not_executable: "실행할 수 있는 프로그램이 아니에요",
    choose_ellipsis: "선택…",
    reset_to_automatic: "자동으로 되돌리기",
    github_star_title: "GitHub Star",
    github_star_help: "Star를 누르면 더 많은 사람에게 tern을 알릴 수 있어요.",
    github_star_star: "Star",
    github_star_checking: "Star 상태를 확인하고 있어요…",
    github_star_no_server: mac_or(
        "이 Mac의 서버가 연결되어 있지 않아 Star 상태를 확인할 수 없어요.",
        "이 컴퓨터의 서버가 연결되어 있지 않아 Star 상태를 확인할 수 없어요.",
    ),
    github_star_signed_out: "GitHub에 연결되어 있지 않아요. 소스 관리에서 연결하세요.",
    github_star_signed_out_elsewhere: mac_or(
        "이 Mac의 서버가 GitHub에 연결되어 있지 않아요. 그 서버로 전환한 뒤 소스 관리에서 연결하세요.",
        "이 컴퓨터의 서버가 GitHub에 연결되어 있지 않아요. 그 서버로 전환한 뒤 소스 관리에서 연결하세요.",
    ),
    github_star_open_source_control: "소스 관리 열기",
    github_star_starred_title: "Star를 눌러 주셔서 고마워요",
    github_star_starred_help: "GitHub에서 tern에 Star를 눌렀어요.",
    github_star_offline: "GitHub에 연결하지 못했어요. 네트워크 연결을 확인한 뒤 다시 시도하세요.",
    github_star_not_allowed: "이 GitHub 계정에는 Star 권한이 없어요. 소스 관리에서 토큰 권한을 확인하세요.",
    github_star_rate_limited: "GitHub 요청 한도에 도달했어요. 몇 분 뒤에 다시 시도하세요.",
    github_star_check_failed: "Star 상태를 확인하지 못했어요. 다시 시도하세요.",
    github_star_star_failed: "Star를 누르지 못했어요. 다시 시도하세요.",
    github_star_retry: "다시 시도",
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn git_text_names_only_the_system_tern_runs_on() {
        for (locale, computer, package_manager) in [
            (
                Locale::English,
                mac_or("this mac", "this computer"),
                "package manager",
            ),
            (
                Locale::Korean,
                mac_or("이 mac", "이 컴퓨터"),
                "패키지 관리자",
            ),
        ] {
            let t = text(locale);
            for line in [
                t.stash_remote,
                t.github_star_no_server,
                t.github_star_signed_out_elsewhere,
            ] {
                // It starts a sentence in one of them.
                assert!(line.to_lowercase().contains(computer), "{line}");
            }
            assert!(t.git_cli_none.contains(by_platform(
                "Xcode",
                "Git for Windows",
                package_manager
            )));
            assert!(t.setting_git_cli_help.contains(by_platform(
                "Homebrew",
                "Git for Windows",
                "/usr/local/bin"
            )));
        }
    }
}
