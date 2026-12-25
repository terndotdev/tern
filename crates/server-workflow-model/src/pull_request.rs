//! The pull request a workflow opens from one of its worktrees.
//!
//! A person confirms a [`Draft`] before anything is sent: the exact files, where they go and the
//! words with them. Only that is published ([`PullRequests::publish`]), whatever became of the
//! worktree since, and publishing it again changes nothing.
//!
//! Nothing is read or sent here. `tern-server-vcs` has the [`PullRequests`] that call Git and
//! GitHub.

use std::fmt::Write as _;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::github::Boxed;
use crate::unseen::{is_hidden, seen};

/// The choice that publishes a draft, and the one that leaves it.
pub const PUBLISH: &str = "publish-pull-request";
pub const LEAVE: &str = "leave-unpublished";

/// GitHub's own limits, in characters.
const TITLE_LIMIT: usize = 256;
const BODY_LIMIT: usize = 65_536;
/// How many commits a question names.
const COMMITS_SHOWN: usize = 20;

/// Where the branch of a worktree is published.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Route {
    /// The repository the pull request is in: `owner/name`, behind its host when that is not
    /// github.com.
    pub repository: String,
    /// The one the branch is pushed to, which is another for a fork.
    pub head: String,
    pub branch: String,
    /// The branch it asks to go into.
    pub base: String,
    /// The branch's open pull request, which is then updated.
    pub number: Option<u64>,
}

/// What publishing a worktree comes to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Planned {
    pub route: Route,
    /// The commits that no remote has, the last one first, one line each.
    pub commits: Vec<String>,
    /// Some of the files are in no commit yet.
    pub uncommitted: bool,
}

/// A pull request as a person confirms it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Draft {
    /// The run's worktree with the commit it was at and the tree of all its files.
    pub worktree: String,
    pub commit: String,
    pub tree: String,
    pub title: String,
    /// Empty for none, which leaves an open pull request the one it has.
    pub body: String,
    #[serde(flatten)]
    pub route: Route,
}

/// What GitHub made of a draft.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Published {
    pub number: u64,
    pub url: String,
    /// The commit that was pushed.
    pub commit: String,
    /// When, by GitHub's clock.
    pub at: Timestamp,
}

/// `text` as it is, whatever Markdown is in it.
fn verbatim(text: &str) -> String {
    let longest = text.split(|letter| letter != '`').map(str::len).max();
    let fence = "`".repeat(longest.unwrap_or(0).max(2) + 1);
    format!("{fence}text\n{text}\n{fence}")
}

impl Draft {
    /// The `title` and the `body` lose what a person who is asked about them would not see. `Err`
    /// says why GitHub would not take them, or why nobody could tell what they are asked.
    pub fn new(
        [worktree, commit, tree]: [&str; 3],
        route: Route,
        title: &str,
        body: &str,
    ) -> Result<Self, String> {
        let title = seen(title);
        let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
        let body = seen(body).trim().to_owned();
        if title.is_empty() {
            return Err("the pull request has no title.".to_owned());
        }
        if title.chars().count() > TITLE_LIMIT || body.chars().count() > BODY_LIMIT {
            return Err(format!(
                "GitHub takes a title of at most {TITLE_LIMIT} characters and a description of at \
                 most {BODY_LIMIT}, and the pull request's are longer."
            ));
        }
        if [&route.branch, &route.base]
            .iter()
            .any(|branch| branch.contains(is_hidden))
        {
            return Err("the name of its branch has characters that nobody would see.".to_owned());
        }
        Ok(Self {
            worktree: worktree.to_owned(),
            commit: commit.to_owned(),
            tree: tree.to_owned(),
            title,
            body,
            route,
        })
    }

    /// What a person is asked before it is published.
    pub fn title(&self) -> String {
        let Route {
            repository, number, ..
        } = &self.route;
        match number {
            Some(number) => format!("Update the pull request #{number} in {repository}?"),
            None => format!("Open a pull request in {repository}?"),
        }
    }

    /// All that others will see of it: where it goes, its words as they are, the commits that no
    /// remote has yet and the `size` of its changes. `uncommitted` when tern commits some of them.
    pub fn text(&self, size: &str, commits: &[String], uncommitted: bool) -> String {
        let Route {
            repository,
            head,
            branch,
            base,
            number,
        } = &self.route;
        let mut text = format!("From the branch {branch} into {base}.\n\nChanges: {size}.");
        if head != repository {
            let _ = write!(text, "\n\nThe branch is pushed to {head}.");
        }
        if !commits.is_empty() {
            let mut listed: Vec<&str> = commits.iter().map(String::as_str).collect();
            listed.truncate(COMMITS_SHOWN);
            let more = commits.len() - listed.len();
            let more = (more > 0).then(|| format!("and {more} more"));
            listed.extend(more.as_deref());
            let listed = verbatim(&seen(&listed.join("\n")));
            let _ = write!(text, "\n\nThe commits that are pushed:\n\n{listed}");
        }
        if uncommitted {
            text.push_str(
                "\n\nWhat is not committed yet is committed first, with the title as its message.",
            );
        }
        let words = verbatim(format!("{}\n\n{}", self.title, self.body).trim_end());
        let about = match (self.body.is_empty(), number) {
            (false, _) => "The title and the description:",
            (true, None) => "The title, without a description:",
            (true, Some(_)) => "The title. The description stays as it is:",
        };
        let _ = write!(text, "\n\n{about}\n\n{words}");
        text
    }
}

/// Publishes pull requests from worktrees. An `Err` says why nothing more was sent, for a person,
/// with what to do about it.
pub trait PullRequests: Send + Sync + 'static {
    /// Where the branch of the worktree at `path` would be published with the commit and the tree
    /// of `at`: into `base`, or else the branch it was started from. Sends nothing.
    fn plan<'a>(
        &'a self,
        path: &'a str,
        at: [&'a str; 2],
        base: Option<&'a str>,
    ) -> Boxed<'a, Result<Planned, String>>;

    /// Publishes exactly the `draft` from the worktree at `path`: opens the pull request, or
    /// updates the one the branch has. One that was published already stays as it is.
    fn publish<'a>(
        &'a self,
        path: &'a str,
        draft: &'a Draft,
    ) -> Boxed<'a, Result<Published, String>>;
}

#[cfg(test)]
#[path = "pull_request_tests.rs"]
mod tests;
