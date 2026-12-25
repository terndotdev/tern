//! The threads working on a pull request or an issue, which the detail
//! panel lists and opens, as upstream's `PullRequestThreadLinks` and
//! `IssueThreadLinks` do from the server's links.

use tern_protocol::issue_list::{IssueLinkedPullRequest, IssueListEntry, ThreadIssueLink};
use tern_protocol::pull_request_list::PullRequestListEntry;
use tern_protocol::shell::ThreadShell;

/// Whether `link` names the pull request `number` of `repository` on
/// `host`.
fn names(
    link: &tern_protocol::pull_request::ThreadPullRequestLink,
    host: &str,
    repository: &str,
    number: u64,
) -> bool {
    link.number == number
        && link.repository.eq_ignore_ascii_case(repository)
        && link.host.eq_ignore_ascii_case(host)
        && link.source != "stack-dismissed"
}

/// The threads linked to `entry`, or of its project on its head branch.
/// Archived ones are left out. The thread changed last comes first.
pub fn pull_request_threads<'a>(
    entry: &PullRequestListEntry,
    threads: &'a [ThreadShell],
) -> Vec<&'a ThreadShell> {
    let mut found: Vec<&ThreadShell> = threads
        .iter()
        .filter(|thread| thread.archived_at.is_none())
        .filter(|thread| {
            thread
                .pull_requests
                .iter()
                .any(|link| names(link, &entry.host, &entry.repository, entry.number))
                || (thread.project_id == entry.project_id
                    && thread.branch.as_deref() == Some(entry.head_branch.as_str()))
        })
        .collect();
    found.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    found
}

/// Whether `link` names the issue `entry`. Any project of the repository can
/// have linked it, so the project does not count.
fn names_issue(link: &ThreadIssueLink, entry: &IssueListEntry) -> bool {
    link.tracker == entry.tracker
        && link.host.eq_ignore_ascii_case(&entry.host)
        && link.scope.eq_ignore_ascii_case(&entry.scope)
        && link.key == entry.key
}

/// Whether `text` names `#number`, not as part of a longer number.
fn mentions(text: &str, number: &str) -> bool {
    let needle = format!("#{number}");
    text.match_indices(&needle).any(|(at, _)| {
        !text[at + needle.len()..]
            .chars()
            .next()
            .is_some_and(|ch| ch.is_ascii_digit())
    })
}

/// Whether a part of `branch`, split at `/`, `-`, `_` and `.`, is `number`.
fn branch_names(branch: &str, number: &str) -> bool {
    branch
        .split(['/', '-', '_', '.'])
        .any(|part| part == number)
}

/// The threads working on `entry`: those linked to it, those with a pull
/// request that closes it, and those of its project whose title names
/// `#number` or whose branch has the number as a part. Archived ones are left
/// out. The thread changed last comes first.
pub fn issue_threads<'a>(
    entry: &IssueListEntry,
    closing: &[IssueLinkedPullRequest],
    threads: &'a [ThreadShell],
) -> Vec<&'a ThreadShell> {
    let mut found: Vec<&ThreadShell> = threads
        .iter()
        .filter(|thread| thread.archived_at.is_none())
        .filter(|thread| {
            let linked = thread.issues.iter().any(|link| names_issue(link, entry));
            let closes = thread.pull_requests.iter().any(|link| {
                closing
                    .iter()
                    .any(|pr| names(link, &entry.host, &pr.repository, pr.number))
            });
            let own = thread.project_id == entry.project_id
                && (mentions(&thread.title, &entry.key)
                    || thread
                        .branch
                        .as_deref()
                        .is_some_and(|branch| branch_names(branch, &entry.key)));
            linked || closes || own
        })
        .collect();
    found.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing;

    #[test]
    fn a_pull_request_finds_its_linked_thread_and_the_one_on_its_branch() {
        let threads = testing::threads();
        let pulls = testing::pull_requests();
        let ids: Vec<&str> = pull_request_threads(&pulls.entries[0], &threads)
            .iter()
            .map(|thread| thread.id.as_str())
            .collect();
        assert_eq!(ids, ["t-branch", "t-linked"]);
    }

    #[test]
    fn an_issue_finds_threads_by_closing_pull_request_title_and_branch() {
        let threads = testing::threads();
        let issue = &testing::issues().entries[0];
        let closing = [IssueLinkedPullRequest {
            repository: "terndotdev/tern".into(),
            number: 640,
            title: "Pages".into(),
            url: String::new(),
            state: tern_protocol::pull_request::PullRequestState::Open,
            is_draft: false,
        }];
        let ids: Vec<&str> = issue_threads(issue, &closing, &threads)
            .iter()
            .map(|thread| thread.id.as_str())
            .collect();
        assert_eq!(ids, ["t-title", "t-linked"]);
        assert!(!mentions("Fix #6360", "636"));
        assert!(mentions("Fix #636.", "636"));
    }

    #[test]
    fn an_issue_finds_a_thread_that_only_its_link_ties_to_it() {
        fn ids<'a>(entry: &IssueListEntry, threads: &'a [ThreadShell]) -> Vec<&'a str> {
            issue_threads(entry, &[], threads)
                .iter()
                .map(|thread| thread.id.as_str())
                .collect()
        }
        let mut threads = testing::threads();
        let issues = testing::issues().entries;
        let issue = |key: &str| {
            issues
                .iter()
                .find(|entry| entry.key == key)
                .expect("a fake issue")
        };
        let entry = issue("7");
        // The thread is of another project than the issue, and names it nowhere.
        assert_eq!(ids(entry, &threads), ["t-issue"]);

        // The same number elsewhere is another issue.
        for other in [
            IssueListEntry {
                tracker: "linear".into(),
                ..entry.clone()
            },
            IssueListEntry {
                host: "github.example.com".into(),
                ..entry.clone()
            },
            IssueListEntry {
                scope: "acme/other".into(),
                ..entry.clone()
            },
            IssueListEntry {
                key: "77".into(),
                ..entry.clone()
            },
        ] {
            assert!(ids(&other, &threads).is_empty(), "{other:?}");
        }
        let cased = IssueListEntry {
            host: "GitHub.com".into(),
            scope: "Acme/Demo".into(),
            ..entry.clone()
        };
        assert_eq!(ids(&cased, &threads), ["t-issue"]);

        // One its title finds too is listed once.
        for thread in &mut threads {
            match thread.id.as_str() {
                "t-title" => thread.issues = vec![testing::issue_link(issue("636"))],
                "t-issue" => thread.archived_at = Some("2026-12-11T11:00:00.000Z".into()),
                _ => {}
            }
        }
        assert_eq!(ids(issue("636"), &threads), ["t-title"]);
        // An archived one is left out.
        assert!(ids(entry, &threads).is_empty());
    }
}
