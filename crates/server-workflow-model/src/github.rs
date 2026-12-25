//! Which issues and pull requests on GitHub start a workflow's runs.
//!
//! A person's [`Filter`] names the events, the labels and the authors. Anyone can open an issue on
//! a public repository and write what they like in it, and a run hands that text to agents, so an
//! item also needs someone who is trusted to stand behind it ([`Filter::judge`]):
//!
//! - whoever opened it can write to the repository, or is one of the authors the filter names;
//! - or it is an issue, and each label the filter asks for was put on by someone who can write to
//!   the repository, after its title and text were last edited. That it has the label is not
//!   enough: an issue template labels whatever anyone opens with it.
//!
//! No label speaks for a pull request, since commits can be pushed to it afterwards and GitHub
//! does not say when. There is no way around this, and what cannot be found out never counts for
//! an item: the look ends there ([`Unread`]), and the next one goes on from it.
//!
//! Nothing is read here. [`look`] asks a [`GitHub`] for what a decision needs, and
//! `tern-server-vcs` has the one that calls GitHub.

use std::collections::{BTreeSet, HashMap};
use std::future::Future;
use std::pin::Pin;

use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};

use crate::unseen::seen;

/// How long after an item was updated a list may still come without it, since GitHub answers from
/// copies that are a little behind. Those of the last while are read again the next time.
const SETTLES: SignedDuration = SignedDuration::from_secs(60);

const LABELS_MAX: usize = 10;
/// GitHub's own limit for the name of a label.
const LABEL_LIMIT: usize = 50;
const AUTHORS_MAX: usize = 100;
const LOGIN_LIMIT: usize = 100;

/// What of an issue or a pull request a [`Filter`] waits for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Event {
    /// It was opened. When the filter asks for labels, it starts a run once it has them.
    #[serde(rename = "issues.opened")]
    IssueOpened,
    /// It got the last of the filter's labels, however long ago it was opened.
    #[serde(rename = "issues.labeled")]
    IssueLabeled,
    #[serde(rename = "pull_requests.opened")]
    PullRequestOpened,
    #[serde(rename = "pull_requests.labeled")]
    PullRequestLabeled,
}

/// What starts a trigger's runs, as `WorkflowGithubFilter` has it on the wire.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Filter {
    /// `owner/name`, behind its host when that is not github.com. Empty only until the trigger is
    /// saved, for the repository of its project.
    #[serde(default)]
    pub repository: String,
    pub events: Vec<Event>,
    /// An item needs all of them.
    #[serde(default)]
    pub labels: Vec<String>,
    /// The only ones whose items start a run, when there are any.
    #[serde(default)]
    pub authors: Vec<String>,
}

/// Whether GitHub takes the two names of a label, an account or a repository as the same.
pub fn same(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

/// Whether `login` can name an account: a person's, or a bot's, which GitHub ends with `[bot]`.
pub fn is_login(login: &str) -> bool {
    let name = login.strip_suffix("[bot]").unwrap_or(login);
    let plain = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_');
    (1..=LOGIN_LIMIT).contains(&login.len()) && !name.is_empty() && name.bytes().all(plain)
}

/// The `names` as they are kept, each once.
fn each_once(names: Vec<String>, read: fn(&str) -> &str) -> Vec<String> {
    let mut kept: Vec<String> = Vec::new();
    for name in names {
        let name = read(name.trim());
        if !kept.iter().any(|known| same(known, name)) {
            kept.push(name.to_owned());
        }
    }
    kept
}

impl Filter {
    /// The filter as it is kept. `Err` says what is wrong with it, for whoever wrote it.
    pub fn checked(mut self) -> Result<Self, String> {
        if self.events.is_empty() {
            return Err(
                "Pick what starts a run: an issue or a pull request that is opened or labeled."
                    .to_owned(),
            );
        }
        self.events.sort_unstable();
        self.events.dedup();
        self.labels = each_once(self.labels, |label| label);
        self.authors = each_once(self.authors, |login| {
            login.strip_prefix('@').unwrap_or(login)
        });
        let is_label = |label: &String| (1..=LABEL_LIMIT).contains(&label.chars().count());
        if self.labels.len() > LABELS_MAX || !self.labels.iter().all(is_label) {
            return Err(format!(
                "A trigger can ask for at most {LABELS_MAX} labels, each of 1 to {LABEL_LIMIT} \
                 characters."
            ));
        }
        if self.authors.len() > AUTHORS_MAX || !self.authors.iter().all(|login| is_login(login)) {
            return Err(format!(
                "A trigger can name at most {AUTHORS_MAX} authors, each by their GitHub login."
            ));
        }
        let labeled = [Event::IssueLabeled, Event::PullRequestLabeled];
        if self.labels.is_empty() && labeled.iter().any(|event| self.events.contains(event)) {
            return Err(
                "Name the labels that start a run when an issue or a pull request gets them."
                    .to_owned(),
            );
        }
        Ok(self)
    }

    fn has_labels(&self, item: &Item) -> bool {
        let on = |label: &String| item.labels.iter().any(|has| same(has, label));
        self.labels.iter().all(on)
    }

    /// Whether the `item` starts a run, as far as what is `known` says. Only what came about
    /// `since` then counts, so nothing that was there before the trigger was turned on does.
    pub fn judge(&self, item: &Item, since: Timestamp, known: &Known) -> Judged {
        let (opened, labeled) = if item.pull_request {
            (Event::PullRequestOpened, Event::PullRequestLabeled)
        } else {
            (Event::IssueOpened, Event::IssueLabeled)
        };
        let opened = self.events.contains(&opened) && item.created_at >= since;
        let labeled = self.events.contains(&labeled) && !self.labels.is_empty();
        let author = item.author.as_deref();
        let named = |login: &str| self.authors.iter().any(|named| same(named, login));
        if !(opened || labeled)
            || !self.has_labels(item)
            || !(self.authors.is_empty() || author.is_some_and(named))
        {
            return Judged::Passed;
        }
        if !opened {
            let Some(history) = &known.history else {
                return Judged::Needs(Need::History);
            };
            let put_on = self.labels.iter().map(|label| history.put_on(label));
            let last = put_on.map(|put| put.map(|put| put.at)).max().flatten();
            if last.is_none_or(|last| last < since) {
                return Judged::Passed;
            }
        }
        if !self.authors.is_empty() {
            return Judged::Starts(item.clone());
        }
        match author.map(|author| (author, known.writers.get(author))) {
            Some((_, Some(true))) => Judged::Starts(item.clone()),
            Some((author, None)) => Judged::Needs(Need::Access(author.to_owned())),
            _ if self.labels.is_empty() => Judged::Passed,
            _ if item.pull_request => Judged::TurnedAway(format!(
                "The pull request #{} has the labels, but whoever opened it cannot write to the \
                 repository. Labels do not count for a pull request, since commits can be pushed \
                 to it after them. Name its author in the trigger, or start the workflow yourself.",
                item.number
            )),
            _ => self.vouched(item, known),
        }
    }

    /// Whether each label of the issue, which anyone can have opened, was put on by someone who
    /// can write to the repository, and what they read is what it still says.
    fn vouched(&self, item: &Item, known: &Known) -> Judged {
        let Some(history) = &known.history else {
            return Judged::Needs(Need::History);
        };
        if !history.open || !self.has_labels(&history.item) {
            return Judged::Passed;
        }
        let number = item.number;
        for label in &self.labels {
            let put = history.put_on(label);
            let by = put.and_then(|put| put.by.as_ref());
            match by.map(|by| (by, known.writers.get(by))) {
                Some((_, Some(true))) => {}
                Some((by, None)) => return Judged::Needs(Need::Access(by.clone())),
                _ => {
                    return Judged::TurnedAway(format!(
                        "Whoever opened the issue #{number} cannot write to the repository, and \
                         neither can whoever put the label {label} on it. An issue template puts \
                         its labels on for anyone. Read the issue, then take the label off and \
                         put it back on."
                    ));
                }
            }
            if put.is_none_or(|put| history.edited_at.is_some_and(|edited| edited >= put.at)) {
                return Judged::TurnedAway(format!(
                    "The issue #{number} was edited after the label {label} was put on it. Read \
                     it again, then take the label off and put it back on."
                ));
            }
        }
        // As its page showed it when its labels were read, and not as it was listed before that.
        Judged::Starts(history.item.clone())
    }
}

/// An open issue or pull request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub number: u64,
    pub pull_request: bool,
    pub title: String,
    /// Its Markdown, and in a [`History`] the text that its page shows of that.
    pub body: String,
    /// The login of whoever opened it; `None` for an account that is gone.
    pub author: Option<String>,
    pub labels: Vec<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl Item {
    /// What a list calls it.
    pub fn name(&self) -> String {
        format!("#{} {}", self.number, seen(&self.title).trim())
    }

    /// Where it is, in the `repository` named as in [`Filter::repository`].
    pub fn url(&self, repository: &str) -> String {
        let site = if repository.matches('/').count() == 1 {
            "github.com/"
        } else {
            ""
        };
        let kind = if self.pull_request { "pull" } else { "issues" };
        format!("https://{site}{repository}/{kind}/{}", self.number)
    }

    /// What an agent reads of it, without what its page does not show whoever stands behind it.
    pub fn text(&self, repository: &str) -> String {
        let kind = if self.pull_request {
            "Pull request"
        } else {
            "Issue"
        };
        let mut lines = vec![
            format!("{kind} {repository}{}", self.name()),
            self.url(repository),
        ];
        lines.extend(self.author.iter().map(|by| format!("Opened by {by}")));
        if !self.labels.is_empty() {
            lines.push(format!("Labels: {}", seen(&self.labels.join(", "))));
        }
        lines.extend([String::new(), seen(&self.body).trim().to_owned()]);
        lines.join("\n").trim_end().to_owned()
    }
}

/// An item as it is now, with what became of it since it was opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct History {
    pub item: Item,
    pub open: bool,
    /// When its title or its text was last changed.
    pub edited_at: Option<Timestamp>,
    /// Each time a label was put on it, oldest first, as far back as GitHub was asked.
    pub labelled: Vec<Labelled>,
}

impl History {
    /// The last time `label` was put on.
    fn put_on(&self, label: &str) -> Option<&Labelled> {
        let mut last = self.labelled.iter().rev();
        last.find(|put| same(&put.label, label))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Labelled {
    pub label: String,
    /// The login of the account that did; `None` for one that is gone.
    pub by: Option<String>,
    pub at: Timestamp,
}

/// What has been read to judge an item by.
#[derive(Debug, Default)]
pub struct Known {
    pub history: Option<History>,
    /// Whether an account can write to the repository.
    pub writers: HashMap<String, bool>,
}

/// What [`Filter::judge`] makes of an item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Judged {
    /// It starts a run, as it stands here.
    Starts(Item),
    /// It is not one the filter asks for, as it is now.
    Passed,
    /// It has the labels the filter asks for, and nobody who is trusted stands behind it. Says so
    /// to a person, with what to do.
    TurnedAway(String),
    /// More has to be read first.
    Needs(Need),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Need {
    History,
    /// Whether this account can write to the repository.
    Access(String),
}

pub type Boxed<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Reads a repository, named as in [`Filter::repository`], for [`look`].
pub trait GitHub: Send + Sync + 'static {
    /// The repository of the project. `None` when it has none on GitHub, or is gone.
    fn repository<'a>(&'a self, project: &'a str) -> Boxed<'a, Option<String>>;

    /// The open items with all of the `labels` that were updated at `since` or later, the one
    /// whose last update is the oldest first.
    fn updated<'a>(
        &'a self,
        repository: &'a str,
        labels: &'a [String],
        since: Timestamp,
    ) -> Boxed<'a, Result<Updated, Unread>>;

    /// The item as it is now. `None` when it is gone.
    fn history<'a>(
        &'a self,
        repository: &'a str,
        number: u64,
    ) -> Boxed<'a, Result<Option<History>, Unread>>;

    /// Whether the account can write to the repository.
    fn can_write<'a>(
        &'a self,
        repository: &'a str,
        login: &'a str,
    ) -> Boxed<'a, Result<bool, Unread>>;
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Updated {
    pub items: Vec<Item>,
    /// More were updated after the last of these.
    pub more: bool,
}

/// GitHub could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unread {
    /// Why, for a person, with what to do about it.
    pub why: String,
    /// When GitHub takes requests again, if it said so.
    pub retry_at: Option<Timestamp>,
}

/// How far a trigger has read its repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Watch {
    /// When a person turned the trigger on, or changed what it waits for.
    pub since: Timestamp,
    /// What was updated before this has been dealt with.
    pub read_to: Timestamp,
    /// The numbers of the items a run was started for. Each starts one, whatever becomes of it.
    pub started: BTreeSet<u64>,
}

impl Watch {
    /// Waits for what comes `now` or later, for none of the items a run was `started` for.
    pub fn from(now: Timestamp, started: BTreeSet<u64>) -> Self {
        Self {
            since: now,
            read_to: now,
            started,
        }
    }
}

/// What a [`look`] found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Look {
    /// The first item that starts a run.
    pub found: Option<Item>,
    /// The next [`Watch::read_to`].
    pub read_to: Timestamp,
    /// GitHub has more than one look reads.
    pub more: bool,
    /// Why items that have the labels start no run ([`Judged::TurnedAway`]).
    pub turned_away: Vec<String>,
    /// Why the look ended early.
    pub unread: Option<Unread>,
}

/// Looks `now` for the first item of the filter's repository that it lets through and that no run
/// was started for.
pub async fn look(github: &dyn GitHub, filter: &Filter, watch: &Watch, now: Timestamp) -> Look {
    let mut look = Look {
        found: None,
        read_to: watch.read_to,
        more: false,
        turned_away: Vec::new(),
        unread: None,
    };
    let updated = github.updated(&filter.repository, &filter.labels, watch.read_to);
    let updated = match updated.await {
        Ok(updated) => updated,
        Err(unread) => {
            look.unread = Some(unread);
            return look;
        }
    };
    let settled = now.saturating_sub(SETTLES).unwrap_or(now);
    let mut known = Known::default();
    for item in updated.items {
        if !watch.started.contains(&item.number) {
            match judged(github, filter, &item, watch.since, &mut known).await {
                Ok(Judged::Starts(item)) => {
                    look.found = Some(item);
                    return look;
                }
                Ok(Judged::TurnedAway(why)) => look.turned_away.push(why),
                Ok(Judged::Passed | Judged::Needs(_)) => {}
                Err(unread) => {
                    look.unread = Some(unread);
                    return look;
                }
            }
        }
        look.read_to = look.read_to.max(item.updated_at.min(settled));
    }
    look.more = updated.more;
    look
}

/// Judges the item, reading what that takes. Whoever was looked up for one before stays `known`.
async fn judged(
    github: &dyn GitHub,
    filter: &Filter,
    item: &Item,
    since: Timestamp,
    known: &mut Known,
) -> Result<Judged, Unread> {
    let repository = &filter.repository;
    known.history = None;
    loop {
        match filter.judge(item, since, known) {
            Judged::Needs(Need::History) => {
                known.history = github.history(repository, item.number).await?;
                if known.history.is_none() {
                    return Ok(Judged::Passed);
                }
            }
            Judged::Needs(Need::Access(login)) => {
                let can = github.can_write(repository, &login).await?;
                known.writers.insert(login, can);
            }
            judged => return Ok(judged),
        }
    }
}

#[cfg(test)]
#[path = "github_tests.rs"]
mod tests;
