//! The pull request a workflow opens from one of its worktrees, and what it then waits for.
//!
//! - A person confirms a [`Draft`] before anything is sent, or the user's settings do in their
//!   place: the exact files, where they go and the words with them. Only that is published
//!   ([`PullRequests::publish`]), whatever became of the worktree since, and publishing it again
//!   changes nothing.
//! - A step that waits for the pull request's checks or for a review keeps a [`Watch`], from which
//!   a server that starts again goes on. [`Watch::looked`] decides when that has come:
//!   - The required checks count, and all of them when none is required. What they came to has to
//!     be the same in two looks in a row, since GitHub answers from copies that are a little
//!     behind and lists the checks of a new commit one by one.
//!   - A review counts when it is by someone who can write to the repository and came after the
//!     pull request was published, by GitHub's own clock. Nobody else can have a run go on.
//! - What cannot be read ends no wait as if it had come to something: it is looked at again, and
//!   the step fails once that goes on for long.
//!
//! Nothing is read or sent here. `tern-server-vcs` has the [`PullRequests`] that call Git and
//! GitHub.

use std::fmt::Write as _;

use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::github::{Boxed, Unread};
use crate::unseen::{is_hidden, seen};

/// The choice that publishes a draft, and the one that leaves it.
pub const PUBLISH: &str = "publish-pull-request";
pub const LEAVE: &str = "leave-unpublished";

/// GitHub's own limits, in characters.
const TITLE_LIMIT: usize = 256;
const BODY_LIMIT: usize = 65_536;
/// How many commits a question names.
const COMMITS_SHOWN: usize = 20;

/// How often a pull request is looked at.
const LOOK_EVERY: SignedDuration = SignedDuration::from_mins(1);
/// How long a pull request can go without a check before it is taken to have none.
const NO_CHECKS_AFTER: SignedDuration = SignedDuration::from_mins(15);
/// How long GitHub can go unread before a person is told.
const UNREAD_FOR: SignedDuration = SignedDuration::from_mins(30);
/// How much of what others wrote on GitHub is passed on.
const LISTED: usize = 20;
const NAME_SHOWN: usize = 200;
const REVIEW_SHOWN: usize = 4_000;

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
    /// Whether that one is a draft on GitHub, or a new one is opened as one.
    #[serde(default)]
    pub draft: bool,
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

/// A pull request as it is confirmed.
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
            repository,
            number,
            draft,
            ..
        } = &self.route;
        let draft = if *draft { "draft " } else { "" };
        match number {
            Some(number) => format!("Update the {draft}pull request #{number} in {repository}?"),
            None => format!("Open a {draft}pull request in {repository}?"),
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
            ..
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

/// What of a pull request a step waits for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Awaits {
    Checks,
    Review,
}

/// A step's wait, as it is kept between looks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Watch {
    pub awaits: Awaits,
    pub repository: String,
    pub number: u64,
    pub url: String,
    /// When the pull request was published, by GitHub's clock.
    pub published: Timestamp,
    /// When the wait began and when it ends without what it is for, by the server's.
    pub from: Timestamp,
    pub until: Timestamp,
    /// When to look next.
    pub next: Timestamp,
    /// What the last look came to, which counts once the next comes to the same.
    pub came_to: Option<Came>,
    pub unread_since: Option<Timestamp>,
}

/// What a wait came to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Came {
    /// `passed`, `failed` or `none` for checks, `approved` or `changes-requested` for a review, and
    /// for both `merged`, `closed` or `timed-out`.
    pub result: String,
    /// What that is of, for an agent or a person to read.
    pub text: String,
    /// The commit it is about. Empty when nothing could be read by the end.
    pub commit: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckState {
    Passed,
    Failed,
    /// It has not finished, or nobody can tell.
    Open,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    pub name: String,
    pub state: CheckState,
    pub required: bool,
    pub url: Option<String>,
}

/// The last word of someone who can write to the repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Review {
    pub by: String,
    pub approves: bool,
    pub at: Timestamp,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stands {
    Open,
    Merged,
    Closed,
}

/// A pull request as a look finds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seen {
    pub stands: Stands,
    /// The commit its branch is at.
    pub commit: String,
    pub checks: Vec<Check>,
    /// Only read for a wait for one.
    pub reviews: Vec<Review>,
    /// Its base asks for approvals that it does not have.
    pub lacks_approval: bool,
}

/// What a look means for the step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Look {
    /// It goes on waiting.
    Waits,
    Ends(Came),
    /// GitHub has not been read for long, and why.
    Unread(String),
}

/// What others wrote, as far as its page shows it and without the rest of a long one.
fn shown(text: &str, most: usize) -> String {
    let text = seen(text);
    let text = text.trim();
    match text.char_indices().nth(most) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_owned(),
    }
}

impl Watch {
    /// Waits for at most `minutes`, from `now` on.
    pub fn new(awaits: Awaits, of: &Value, minutes: u32, now: Timestamp) -> Option<Self> {
        let text = |key: &str| of[key].as_str().map(str::to_owned);
        let until = now.saturating_add(SignedDuration::from_mins(minutes.into()));
        Some(Self {
            awaits,
            repository: text("repository")?,
            number: of["number"].as_u64()?,
            url: text("url")?,
            published: of["publishedAt"].as_str()?.parse().ok()?,
            from: now,
            until: until.ok()?,
            next: now,
            came_to: None,
            unread_since: None,
        })
    }

    /// Goes on from what a look `found`, which was made `now`.
    pub fn looked(&mut self, found: Result<Seen, Unread>, now: Timestamp) -> Look {
        let over = now >= self.until;
        self.next = now.saturating_add(LOOK_EVERY).unwrap_or(now);
        let found = match found {
            Ok(found) => found,
            Err(Unread { why, retry_at }) => {
                if over {
                    return Look::Ends(self.timed_out(None));
                }
                let since = *self.unread_since.get_or_insert(now);
                // Until GitHub takes requests again, there is nothing to tell.
                if retry_at.is_none() && now.duration_since(since) >= UNREAD_FOR {
                    return Look::Unread(why);
                }
                self.next = self.next.max(retry_at.unwrap_or(now)).min(self.until);
                return Look::Waits;
            }
        };
        self.unread_since = None;
        let came = self.come_to(&found, now);
        if came.is_some() && (came == self.came_to || found.stands != Stands::Open) {
            return came.map_or(Look::Waits, Look::Ends);
        }
        let waits = came.is_none();
        self.came_to = came;
        match over && waits {
            true => Look::Ends(self.timed_out(Some(&found))),
            false => Look::Waits,
        }
    }

    /// The time is over, with the pull request as it was last `found` if it could be read.
    fn timed_out(&self, found: Option<&Seen>) -> Came {
        let what = match self.awaits {
            Awaits::Checks => "The checks did not finish",
            Awaits::Review => "No review that decides came",
        };
        let mut text = format!("{what} in the time the step waits: {}", self.url);
        let checks = found.iter().flat_map(|found| &found.checks);
        let open = checks.filter(|check| check.state == CheckState::Open);
        for check in open.take(LISTED).filter(|_| self.awaits == Awaits::Checks) {
            let _ = write!(text, "\n- {}", shown(&check.name, NAME_SHOWN));
        }
        Came {
            result: "timed-out".to_owned(),
            text,
            commit: found.map(|found| found.commit.clone()).unwrap_or_default(),
        }
    }

    /// What the wait comes to as the pull request was `found`, if anything yet.
    fn come_to(&self, found: &Seen, now: Timestamp) -> Option<Came> {
        let (result, text) = match (found.stands, self.awaits) {
            (Stands::Merged, _) => ("merged", "The pull request was merged".to_owned()),
            (Stands::Closed, _) => ("closed", "The pull request was closed".to_owned()),
            (Stands::Open, Awaits::Checks) => self.checked(&found.checks, now)?,
            (Stands::Open, Awaits::Review) => self.reviewed(found)?,
        };
        Some(Came {
            result: result.to_owned(),
            text: format!("{text}: {}", self.url),
            commit: found.commit.clone(),
        })
    }

    fn checked(&self, checks: &[Check], now: Timestamp) -> Option<(&'static str, String)> {
        if checks.is_empty() {
            let none = "The pull request has no checks".to_owned();
            let waited = now.duration_since(self.from) >= NO_CHECKS_AFTER;
            return waited.then_some(("none", none));
        }
        let any_required = checks.iter().any(|check| check.required);
        let counts = checks.iter().filter(|check| check.required == any_required);
        let is = |state: CheckState| counts.clone().filter(move |check| check.state == state);
        if is(CheckState::Open).next().is_some() {
            return None;
        }
        let of = if any_required { "required " } else { "" };
        let failed: Vec<String> = is(CheckState::Failed)
            .map(|check| {
                let name = shown(&check.name, NAME_SHOWN);
                match &check.url {
                    Some(url) => format!("- {name}: {}", shown(url, NAME_SHOWN * 2)),
                    None => format!("- {name}"),
                }
            })
            .collect();
        Some(match failed.len() {
            0 => ("passed", format!("All {of}checks passed")),
            count => {
                let listed = failed[..count.min(LISTED)].join("\n");
                let text =
                    format!("{count} of the {of}checks failed:\n{listed}\n\nThe pull request");
                ("failed", text)
            }
        })
    }

    fn reviewed(&self, found: &Seen) -> Option<(&'static str, String)> {
        let came = |review: &&Review| review.at > self.published;
        let said = |review: &Review| match shown(&review.text, REVIEW_SHOWN) {
            text if text.is_empty() => format!("{} wrote nothing with it.", review.by),
            text => format!("{} wrote:\n\n{}", review.by, verbatim(&text)),
        };
        let asks = |review: &&Review| !review.approves;
        let asked: Vec<String> = found
            .reviews
            .iter()
            .filter(asks)
            .filter(came)
            .take(LISTED)
            .map(said)
            .collect();
        if !asked.is_empty() {
            let text = asked.join("\n\n");
            let text = format!("Changes were requested. {text}\n\nThe pull request");
            return Some(("changes-requested", text));
        }
        // Whoever asked for changes before has not looked at them yet.
        if found.lacks_approval || found.reviews.iter().any(|review| !review.approves) {
            return None;
        }
        let approved = found.reviews.iter().find(came)?;
        let text = format!("{} approved the pull request", approved.by);
        Some(("approved", text))
    }
}

/// Publishes pull requests from worktrees, and reads what becomes of them. An `Err` of the first two
/// says why nothing more was sent, for a person, with what to do about it.
pub trait PullRequests: Send + Sync + 'static {
    /// Where the branch of the worktree at `path` would be published with the commit and the tree
    /// of `at`: into `base`, or else the branch it was started from. A new pull request is opened
    /// as a `draft` or not, and an open one stays what it is. Sends nothing.
    fn plan<'a>(
        &'a self,
        path: &'a str,
        at: [&'a str; 2],
        base: Option<&'a str>,
        draft: bool,
    ) -> Boxed<'a, Result<Planned, String>>;

    /// Publishes exactly the `draft` from the worktree at `path`: opens the pull request, or
    /// updates the one the branch has. One that was published already stays as it is, and with
    /// `only_drafts`, so does one that is no draft on GitHub any more.
    fn publish<'a>(
        &'a self,
        path: &'a str,
        draft: &'a Draft,
        only_drafts: bool,
    ) -> Boxed<'a, Result<Published, String>>;

    /// The pull request that `watch` is for, as it is now.
    fn look<'a>(&'a self, watch: &'a Watch) -> Boxed<'a, Result<Seen, Unread>>;
}

#[cfg(test)]
#[path = "pull_request_tests.rs"]
mod tests;
