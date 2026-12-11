//! A thread's pull request: which one it is, how its state and checks read,
//! and the reference the user types to check one out.
//!
//! Ported from `resolveThreadCurrentPullRequestLink` in
//! `upstream/packages/source-control-core/src/shared/threadPullRequests.ts`,
//! `pullRequestChecksState` and the state presentation in
//! `upstream/apps/web/src/components/pullRequest/pullRequestPresentation.tsx`,
//! and `parsePullRequestReference` in
//! `upstream/packages/client-runtime/src/pullRequestLinkInput.ts` with the
//! GitHub, GitLab and Forgejo definitions it reads.

use jiff::Timestamp;
use tern_core::tone::Tone;
use tern_protocol::ids::ProjectId;
use tern_protocol::pull_request::{
    CheckStatus, ChecksState, PullRequestCheck, PullRequestRef, PullRequestState, ReviewDecision,
    ThreadPullRequestLink,
};

/// The pull request a thread is about: its one open pull request, else the
/// open one linked last, else the one updated last. A link the user hid
/// does not count. Upstream's stacks are left out, as tern reads none.
pub fn current(links: &[ThreadPullRequestLink]) -> Option<&ThreadPullRequestLink> {
    let visible: Vec<&ThreadPullRequestLink> = links
        .iter()
        .filter(|link| link.source != "stack-dismissed")
        .collect();
    let open: Vec<&ThreadPullRequestLink> = visible
        .iter()
        .copied()
        .filter(|link| is_open(link))
        .collect();
    if let [only] = open.as_slice() {
        return Some(only);
    }
    // Ties go to the first listed, as upstream's ordering keeps it.
    if !open.is_empty() {
        return open
            .into_iter()
            .rev()
            .max_by_key(|link| millis(&link.linked_at));
    }
    visible
        .into_iter()
        .rev()
        .max_by_key(|link| updated_at(link))
}

/// A link not read yet counts as open, as upstream counts it.
fn is_open(link: &ThreadPullRequestLink) -> bool {
    link.snapshot
        .as_ref()
        .is_none_or(|snapshot| snapshot.state == PullRequestState::Open)
}

fn updated_at(link: &ThreadPullRequestLink) -> i64 {
    let value = link
        .snapshot
        .as_ref()
        .and_then(|snapshot| snapshot.updated_at.as_deref())
        .unwrap_or(&link.linked_at);
    millis(value)
}

/// Milliseconds since the epoch, or 0 for a time that does not parse.
fn millis(value: &str) -> i64 {
    value
        .parse::<Timestamp>()
        .map_or(0, |time| time.as_millisecond())
}

/// Names `link` to the server, for its checks.
pub fn reference(link: &ThreadPullRequestLink, project: ProjectId) -> PullRequestRef {
    PullRequestRef {
        project_id: project,
        host: Some(link.host.clone()),
        repository: link.repository.clone(),
        number: link.number,
    }
}

/// A pull request's state as it shows: an open one may be a draft.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisplayState {
    Open,
    Draft,
    Closed,
    Merged,
}

impl DisplayState {
    /// A state a later server names shows as open.
    pub fn of(state: PullRequestState, is_draft: bool) -> Self {
        match state {
            PullRequestState::Closed => Self::Closed,
            PullRequestState::Merged => Self::Merged,
            PullRequestState::Open | PullRequestState::Unknown if is_draft => Self::Draft,
            PullRequestState::Open | PullRequestState::Unknown => Self::Open,
        }
    }

    pub fn tone(self) -> Tone {
        match self {
            Self::Open => Tone::Success,
            Self::Draft => Tone::Muted,
            Self::Closed => Tone::Danger,
            Self::Merged => Tone::Merged,
        }
    }
}

/// The checks summed up in one state: failing when any failed or was
/// cancelled, else pending when any has not finished, else passing when any
/// passed. `None` when there are none, or only skipped and neutral ones.
pub fn checks_state(checks: &[PullRequestCheck]) -> Option<ChecksState> {
    let has =
        |statuses: &[CheckStatus]| checks.iter().any(|check| statuses.contains(&check.status));
    if has(&[CheckStatus::Failure, CheckStatus::Cancelled]) {
        Some(ChecksState::Failing)
    } else if has(&[CheckStatus::Pending, CheckStatus::ActionRequired]) {
        Some(ChecksState::Pending)
    } else if has(&[CheckStatus::Success]) {
        Some(ChecksState::Passing)
    } else {
        None
    }
}

pub fn checks_tone(state: ChecksState) -> Tone {
    match state {
        ChecksState::Passing => Tone::Success,
        ChecksState::Failing => Tone::Danger,
        ChecksState::Pending => Tone::Warning,
        ChecksState::Unknown => Tone::Muted,
    }
}

/// Where a check counts in the summary line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckGroup {
    Passed,
    Failed,
    Pending,
    Skipped,
}

impl CheckGroup {
    pub fn of(status: CheckStatus) -> Self {
        match status {
            CheckStatus::Success => Self::Passed,
            CheckStatus::Failure | CheckStatus::Cancelled => Self::Failed,
            CheckStatus::Pending | CheckStatus::ActionRequired => Self::Pending,
            CheckStatus::Skipped | CheckStatus::Neutral | CheckStatus::Unknown => Self::Skipped,
        }
    }

    pub fn tone(self) -> Tone {
        match self {
            Self::Passed => Tone::Success,
            Self::Failed => Tone::Danger,
            Self::Pending => Tone::Warning,
            Self::Skipped => Tone::Muted,
        }
    }
}

/// How many checks passed, failed, are pending and were skipped.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CheckCounts {
    pub passed: usize,
    pub failed: usize,
    pub pending: usize,
    pub skipped: usize,
}

pub fn count(checks: &[PullRequestCheck]) -> CheckCounts {
    let mut counts = CheckCounts::default();
    for check in checks {
        match CheckGroup::of(check.status) {
            CheckGroup::Passed => counts.passed += 1,
            CheckGroup::Failed => counts.failed += 1,
            CheckGroup::Pending => counts.pending += 1,
            CheckGroup::Skipped => counts.skipped += 1,
        }
    }
    counts
}

/// The checks failed first, then pending, passed and skipped, each by name,
/// so what needs the user leads.
pub fn sorted(checks: &[PullRequestCheck]) -> Vec<&PullRequestCheck> {
    let rank = |check: &PullRequestCheck| match CheckGroup::of(check.status) {
        CheckGroup::Failed => 0,
        CheckGroup::Pending => 1,
        CheckGroup::Passed => 2,
        CheckGroup::Skipped => 3,
    };
    let mut sorted: Vec<&PullRequestCheck> = checks.iter().collect();
    sorted.sort_by(|a, b| {
        rank(a)
            .cmp(&rank(b))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    sorted
}

pub fn review_tone(decision: ReviewDecision) -> Tone {
    match decision {
        ReviewDecision::Approved => Tone::Success,
        ReviewDecision::ChangesRequested => Tone::Warning,
        ReviewDecision::ReviewRequired | ReviewDecision::Unknown => Tone::Muted,
    }
}

/// The reference to send the server for what the user typed: a pull
/// request URL, a checkout command's argument, or a number with or without
/// `#`. `None` when it names no pull request.
///
/// `owner/repo#123` is tern's own addition. The server reads it as a branch,
/// so it becomes the GitHub URL it stands for.
pub fn parse_reference(input: &str) -> Option<String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    let normalized = checkout_argument(trimmed).unwrap_or(trimmed);
    if normalized.is_empty() {
        return None;
    }
    if is_pull_request_url(normalized) {
        return Some(normalized.to_owned());
    }
    let digits = normalized.strip_prefix('#').unwrap_or(normalized);
    if is_digits(digits) {
        return Some(digits.to_owned());
    }
    short_reference(normalized)
        .map(|(repository, number)| format!("https://github.com/{repository}/pull/{number}"))
}

/// The pull request a forge's checkout command names, such as `123` in
/// `gh pr checkout 123`.
fn checkout_argument(input: &str) -> Option<&str> {
    const COMMANDS: &[&[&[&str]]] = &[
        &[&["gh"], &["pr"], &["checkout"]],
        &[&["glab"], &["mr"], &["checkout"]],
        &[&["gt"], &["pr"], &["checkout", "co"]],
        &[&["tea"], &["pr", "pull", "pulls"], &["checkout", "co"]],
    ];
    COMMANDS.iter().find_map(|words| {
        let mut rest = input;
        for choices in *words {
            let end = rest.find(char::is_whitespace)?;
            let word = &rest[..end];
            if !choices
                .iter()
                .any(|choice| word.eq_ignore_ascii_case(choice))
            {
                return None;
            }
            rest = rest[end..].trim_start();
        }
        (!rest.is_empty()).then(|| rest.trim())
    })
}

/// Whether `url` is a GitHub pull request, a GitLab merge request or a
/// Forgejo pull request.
fn is_pull_request_url(url: &str) -> bool {
    let Some((host, path)) = split_url(url) else {
        return false;
    };
    let valid_host = !host.is_empty();
    let clean_host = valid_host && !host.contains(['?', '#']);
    // GitHub: /owner/repo/pull/123
    let github = || {
        let mut parts = path.splitn(4, '/');
        let (Some(owner), Some(repo), Some(pull), Some(rest)) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return false;
        };
        is_segment(owner, false)
            && is_segment(repo, false)
            && pull.eq_ignore_ascii_case("pull")
            && is_number_tail(rest)
    };
    // GitLab: /group/project/-/merge_requests/123, with any subgroups.
    let gitlab = || {
        marked(path, "/-/merge_requests/").is_some_and(|(prefix, rest)| {
            let segments: Vec<&str> = prefix.split('/').collect();
            segments.len() >= 2
                && segments.iter().all(|segment| is_segment(segment, true))
                && is_number_tail(rest)
        })
    };
    // Forgejo: /owner/repo/pulls/123
    let forgejo = || {
        marked(path, "/pulls/").is_some_and(|(prefix, rest)| {
            let segments: Vec<&str> = prefix.split('/').collect();
            segments.len() >= 2
                && segments.iter().all(|segment| is_segment(segment, false))
                && is_number_tail(rest)
        })
    };
    (clean_host && (github() || gitlab())) || (valid_host && forgejo())
}

/// The host and the path after its `/` of an `http` or `https` URL with
/// no space in either.
fn split_url(url: &str) -> Option<(&str, &str)> {
    let lower = url.get(..8).unwrap_or(url).to_ascii_lowercase();
    let rest = if lower.starts_with("https://") {
        &url[8..]
    } else if lower.starts_with("http://") {
        &url[7..]
    } else {
        return None;
    };
    let (host, path) = rest.split_once('/')?;
    (!host.contains(char::is_whitespace)).then_some((host, path))
}

/// The path before and after the first `marker`, matched without case.
fn marked<'a>(path: &'a str, marker: &str) -> Option<(&'a str, &'a str)> {
    let start = path.to_ascii_lowercase().find(marker)?;
    Some((&path[..start], &path[start + marker.len()..]))
}

/// A path segment: not empty, with no space, and with `strict` no `?` or `#`.
fn is_segment(segment: &str, strict: bool) -> bool {
    !segment.is_empty()
        && !segment.contains(char::is_whitespace)
        && !(strict && segment.contains(['?', '#']))
}

/// A number, then the end or a `/`, `?` or `#` and anything after.
fn is_number_tail(rest: &str) -> bool {
    let end = rest
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(rest.len());
    end > 0 && (end == rest.len() || rest[end..].starts_with(['/', '?', '#']))
}

fn is_digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}

/// The repository and number of `owner/repo#123`.
fn short_reference(text: &str) -> Option<(&str, &str)> {
    let (repository, number) = text.split_once('#')?;
    let (owner, name) = repository.split_once('/')?;
    let name_like = |part: &str| {
        !part.is_empty()
            && part
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
    };
    (name_like(owner) && name_like(name) && is_digits(number)).then_some((repository, number))
}

#[cfg(test)]
mod tests {
    use tern_protocol::pull_request::PullRequestSnapshot;

    use super::*;

    fn check(name: &str, status: CheckStatus) -> PullRequestCheck {
        PullRequestCheck {
            name: name.into(),
            status,
            description: None,
            url: None,
            required: None,
            placeholder: None,
        }
    }

    fn checks(statuses: &[CheckStatus]) -> Vec<PullRequestCheck> {
        statuses
            .iter()
            .enumerate()
            .map(|(index, status)| check(&format!("check {index}"), *status))
            .collect()
    }

    #[test]
    fn checks_sum_up_to_their_worst_state() {
        use CheckStatus::*;
        assert_eq!(checks_state(&[]), None);
        assert_eq!(
            checks_state(&checks(&[Success, Pending, Failure])),
            Some(ChecksState::Failing)
        );
        assert_eq!(
            checks_state(&checks(&[Success, Cancelled])),
            Some(ChecksState::Failing)
        );
        assert_eq!(
            checks_state(&checks(&[Success, ActionRequired, Skipped])),
            Some(ChecksState::Pending)
        );
        assert_eq!(
            checks_state(&checks(&[Success, Skipped, Neutral])),
            Some(ChecksState::Passing)
        );
        assert_eq!(checks_state(&checks(&[Skipped, Neutral])), None);
    }

    #[test]
    fn checks_count_and_sort_with_failures_first() {
        use CheckStatus::*;
        let list = vec![
            check("lint", Success),
            check("Build", Success),
            check("test", Failure),
            check("deploy", Pending),
            check("docs", Skipped),
            check("e2e", Cancelled),
            check("approve", ActionRequired),
        ];
        assert_eq!(
            count(&list),
            CheckCounts {
                passed: 2,
                failed: 2,
                pending: 2,
                skipped: 1
            }
        );
        let names: Vec<&str> = sorted(&list)
            .into_iter()
            .map(|check| check.name.as_str())
            .collect();
        assert_eq!(
            names,
            ["e2e", "test", "approve", "deploy", "Build", "lint", "docs"]
        );
        assert_eq!(CheckGroup::of(Failure).tone(), Tone::Danger);
        assert_eq!(CheckGroup::of(Pending).tone(), Tone::Warning);
        assert_eq!(CheckGroup::of(Success).tone(), Tone::Success);
        assert_eq!(CheckGroup::of(Neutral).tone(), Tone::Muted);
        assert_eq!(checks_tone(ChecksState::Failing), Tone::Danger);
        assert_eq!(checks_tone(ChecksState::Pending), Tone::Warning);
        assert_eq!(checks_tone(ChecksState::Passing), Tone::Success);
    }

    #[test]
    fn each_state_has_its_own_tone() {
        let shown = |state, draft| {
            let shown = DisplayState::of(state, draft);
            (shown, shown.tone())
        };
        assert_eq!(
            shown(PullRequestState::Open, false),
            (DisplayState::Open, Tone::Success)
        );
        assert_eq!(
            shown(PullRequestState::Open, true),
            (DisplayState::Draft, Tone::Muted)
        );
        assert_eq!(
            shown(PullRequestState::Closed, true),
            (DisplayState::Closed, Tone::Danger)
        );
        assert_eq!(
            shown(PullRequestState::Merged, false),
            (DisplayState::Merged, Tone::Merged)
        );
        assert_eq!(
            shown(PullRequestState::Unknown, false),
            (DisplayState::Open, Tone::Success)
        );
        assert_eq!(review_tone(ReviewDecision::Approved), Tone::Success);
        assert_eq!(review_tone(ReviewDecision::ChangesRequested), Tone::Warning);
        assert_eq!(review_tone(ReviewDecision::ReviewRequired), Tone::Muted);
    }

    #[test]
    fn a_typed_reference_becomes_what_the_server_reads() {
        let parsed = |input: &str| parse_reference(input);
        let github = "https://github.com/acme/app/pull/123";
        assert_eq!(parsed(github).as_deref(), Some(github));
        assert_eq!(
            parsed("  https://github.com/acme/app/pull/123/files?w=1 ").as_deref(),
            Some("https://github.com/acme/app/pull/123/files?w=1")
        );
        let gitlab = "https://gitlab.com/group/sub/project/-/merge_requests/7";
        assert_eq!(parsed(gitlab).as_deref(), Some(gitlab));
        let forgejo = "https://codeberg.org/acme/app/pulls/9#issuecomment-1";
        assert_eq!(parsed(forgejo).as_deref(), Some(forgejo));
        assert_eq!(parsed("123").as_deref(), Some("123"));
        assert_eq!(parsed(" #42 ").as_deref(), Some("42"));
        assert_eq!(parsed("gh pr checkout 77").as_deref(), Some("77"));
        assert_eq!(
            parsed("GH  PR  checkout  https://github.com/acme/app/pull/5").as_deref(),
            Some("https://github.com/acme/app/pull/5")
        );
        assert_eq!(parsed("glab mr checkout #8").as_deref(), Some("8"));
        assert_eq!(parsed("tea pulls co 3").as_deref(), Some("3"));
        assert_eq!(
            parsed("acme/app.rs#123").as_deref(),
            Some("https://github.com/acme/app.rs/pull/123")
        );
    }

    #[test]
    fn text_that_names_no_pull_request_is_refused() {
        for input in [
            "",
            "   ",
            "#",
            "feature/login",
            "gh pr checkout feature/login",
            "gh pr checkout",
            "https://github.com/acme/app/issues/123",
            "https://github.com/acme/app/pull/abc",
            "https://github.com/acme/app/pull/12abc",
            "ftp://github.com/acme/app/pull/1",
            "acme/app#",
            "acme#12",
            "a b/c#1",
            "12a",
        ] {
            assert_eq!(parse_reference(input), None, "{input:?}");
        }
    }

    fn link(
        number: u64,
        state: Option<PullRequestState>,
        linked_at: &str,
        updated_at: &str,
    ) -> ThreadPullRequestLink {
        ThreadPullRequestLink {
            host: "github.com".into(),
            repository: "acme/app".into(),
            number,
            url: format!("https://github.com/acme/app/pull/{number}"),
            source: "manual".into(),
            linked_at: linked_at.into(),
            snapshot: state.map(|state| PullRequestSnapshot {
                state,
                title: format!("PR {number}"),
                head_branch: "feature".into(),
                base_branch: "main".into(),
                is_draft: false,
                updated_at: Some(updated_at.into()),
                review_decision: None,
                checks_state: None,
                auto_merge_enabled: None,
                additions: None,
                deletions: None,
                changed_files: None,
            }),
        }
    }

    const EARLY: &str = "2026-11-01T00:00:00Z";
    const LATE: &str = "2026-11-20T00:00:00Z";

    #[test]
    fn the_threads_pull_request_is_its_open_one() {
        use PullRequestState::*;
        assert_eq!(current(&[]), None);
        let links = [
            link(1, Some(Merged), LATE, LATE),
            link(2, Some(Open), EARLY, EARLY),
            link(3, Some(Closed), LATE, LATE),
        ];
        assert_eq!(current(&links).map(|link| link.number), Some(2));
        // Of several open ones, the one linked last.
        let links = [link(4, Some(Open), LATE, EARLY), link(5, None, EARLY, LATE)];
        assert_eq!(current(&links).map(|link| link.number), Some(4));
    }

    #[test]
    fn with_none_open_the_thread_shows_the_one_updated_last() {
        use PullRequestState::*;
        let links = [
            link(1, Some(Merged), LATE, EARLY),
            link(2, Some(Closed), EARLY, LATE),
        ];
        assert_eq!(current(&links).map(|link| link.number), Some(2));
        let mut hidden = link(3, Some(Open), LATE, LATE);
        hidden.source = "stack-dismissed".into();
        let links = [link(1, Some(Merged), LATE, EARLY), hidden];
        assert_eq!(current(&links).map(|link| link.number), Some(1));
    }
}
