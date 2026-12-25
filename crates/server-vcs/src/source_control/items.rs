//! What a workflow's GitHub trigger reads: the issues and pull requests of a project's repository
//! that were updated, what became of one, and who can write there. Which of them start a run is
//! decided in `tern_server_workflow_model::github`.

use std::sync::Arc;

use hyper::StatusCode;
use jiff::{SignedDuration, Timestamp};
use serde_json::{Value, json};
use tern_server_store::db::Database;
use tern_server_workflow_model::github::{Boxed, GitHub, History, Item, Labelled, Unread, Updated};
use url::form_urlencoded::byte_serialize;

use super::github::{Error, Host};
use super::pulls::project_root;
use super::repository::{Reads, Repository};
use super::{SourceControl, workspace};

/// A page of items with the longest texts GitHub takes still fits in an answer tern reads.
const PER_PAGE: usize = 25;
/// How many pages one look reads. The next look goes on after them.
const PAGES: usize = 8;

/// `closed` and not `state`, whose types differ between the two and which GraphQL then refuses to
/// read under one name. The body is the text its page shows rather than its Markdown, which can say
/// things that nobody sees who reads the page before they put a label on.
const FIELDS: &str = "number title body:bodyText closed createdAt updatedAt lastEditedAt \
    author{__typename login} labels(first:100){nodes{name}} \
    timelineItems(last:100 itemTypes:[LABELED_EVENT RENAMED_TITLE_EVENT]){nodes{\
    ... on LabeledEvent{createdAt actor{__typename login} label{name}} \
    ... on RenamedTitleEvent{createdAt}}}";

/// Reads GitHub for the triggers, with the credential tern has for the repository's host.
pub struct Items {
    source_control: Arc<SourceControl>,
    db: Arc<Database>,
}

impl Items {
    pub fn new(source_control: Arc<SourceControl>, db: Arc<Database>) -> Self {
        Self { source_control, db }
    }

    fn reads(&self) -> Result<&Reads, Unread> {
        let github = self.source_control.github.get();
        github.map(|(reads, _)| &**reads).ok_or_else(|| Unread {
            why: "This server does not read GitHub.".to_owned(),
            retry_at: None,
        })
    }
}

impl GitHub for Items {
    fn repository<'a>(&'a self, project: &'a str) -> Boxed<'a, Option<String>> {
        Box::pin(async move {
            let root = project_root(&self.db, project).await?;
            let Repository { host, owner, name } = self.reads().ok()?.repository(&root).await?;
            let repository = Repository::named(host, &format!("{owner}/{name}"))?;
            Some(repository.in_full())
        })
    }

    fn updated<'a>(
        &'a self,
        repository: &'a str,
        labels: &'a [String],
        since: Timestamp,
    ) -> Boxed<'a, Result<Updated, Unread>> {
        Box::pin(async move { self.reads()?.updated(repository, labels, since).await })
    }

    fn history<'a>(
        &'a self,
        repository: &'a str,
        number: u64,
    ) -> Boxed<'a, Result<Option<History>, Unread>> {
        Box::pin(async move { self.reads()?.history(repository, number).await })
    }

    fn can_write<'a>(
        &'a self,
        repository: &'a str,
        login: &'a str,
    ) -> Boxed<'a, Result<bool, Unread>> {
        Box::pin(async move { self.reads()?.can_write(repository, login).await })
    }
}

impl Repository {
    /// `owner/name`, behind its host when that is not github.com.
    pub(super) fn in_full(&self) -> String {
        let Self { host, owner, name } = self;
        match host.as_str() {
            "github.com" => format!("{owner}/{name}"),
            host => format!("{host}/{owner}/{name}"),
        }
    }

    /// The repository that [`Self::in_full`] names so.
    pub(super) fn of_full(full: &str) -> Result<Self, Unread> {
        let (host, name) = match full.split_once('/') {
            Some((host, name)) if name.contains('/') => (host, name),
            _ => ("github.com", full),
        };
        let host = Host::parse(host).map_err(|error| unread(&error))?;
        Self::named(host, name).ok_or_else(|| unread(&Error::InvalidRequest))
    }

    fn path(&self, rest: &str) -> String {
        format!("/repos/{}/{}/{rest}", self.owner, self.name)
    }
}

impl Reads {
    async fn rest(&self, repository: &Repository, path: &str) -> Result<Value, Error> {
        let authorized = self.client.authorize(&repository.host).await?;
        authorized.rest(&repository.path(path)).await
    }

    async fn updated(
        &self,
        repository: &str,
        labels: &[String],
        since: Timestamp,
    ) -> Result<Updated, Unread> {
        let repository = Repository::of_full(repository)?;
        // A comma would split the name of a label in two, and the filter looks at them all anyway.
        let labels = labels.iter().filter(|label| !label.contains(','));
        let labels: Vec<&str> = labels.map(String::as_str).collect();
        let labels: String = byte_serialize(labels.join(",").as_bytes()).collect();
        let mut updated = Updated::default();
        // Each page is asked for from where the one before ended rather than by its number: an
        // item that is updated in between moves to the end, and the others up by one.
        let (mut since, mut page) = (since, 1);
        for _ in 0..PAGES {
            // GitHub calls it "after" that second, and others may have been updated within it.
            let after = since.saturating_sub(SignedDuration::from_secs(1));
            let after = after.unwrap_or(since);
            let path = format!(
                "issues?state=open&sort=updated&direction=asc&since={after:.0}&labels={labels}\
                 &per_page={PER_PAGE}&page={page}"
            );
            let answer = self.rest(&repository, &path).await;
            let answer = answer.map_err(|error| unread(&error))?;
            let items = answer
                .as_array()
                .ok_or_else(|| unread(&Error::InvalidJson))?;
            for item in items {
                let item = listed(item).ok_or_else(|| unread(&Error::InvalidJson))?;
                if !updated
                    .items
                    .iter()
                    .any(|known| known.number == item.number)
                {
                    updated.items.push(item);
                }
            }
            updated.more = items.len() == PER_PAGE;
            let last = updated.items.last().map(|item| item.updated_at);
            match last.filter(|_| updated.more) {
                Some(last) if last > since => (since, page) = (last, 1),
                Some(_) => page += 1,
                None => break,
            }
        }
        Ok(updated)
    }

    async fn history(&self, repository: &str, number: u64) -> Result<Option<History>, Unread> {
        let repository = Repository::of_full(repository)?;
        let query = format!(
            "query TriggerItem($owner:String!,$name:String!,$number:Int!){{\
             repository(owner:$owner name:$name){{issueOrPullRequest(number:$number){{\
             __typename ... on Issue{{{FIELDS}}} ... on PullRequest{{{FIELDS}}}}}}}}}"
        );
        let Repository { host, owner, name } = &repository;
        let variables = json!({ "owner": owner, "name": name, "number": number });
        let answer = match self.client.graphql(host, &query, variables).await {
            Err(Error::NotFound) => return Ok(None),
            answer => answer.map_err(|error| unread(&error))?,
        };
        let item = &answer.body["data"]["repository"]["issueOrPullRequest"];
        if item.is_null() {
            return Ok(None);
        }
        let history = history(item).ok_or_else(|| unread(&Error::InvalidJson))?;
        Ok(Some(history))
    }

    async fn can_write(&self, repository: &str, login: &str) -> Result<bool, Unread> {
        let repository = Repository::of_full(repository)?;
        let login: String = byte_serialize(login.as_bytes()).collect();
        let path = format!("collaborators/{login}/permission");
        match self.rest(&repository, &path).await {
            // The role `maintain` comes as write and `triage` as read, and one of an organization's
            // own as the one it is built on.
            Ok(answer) => Ok(matches!(
                answer["permission"].as_str(),
                Some("admin" | "write")
            )),
            // No such account, or an app's.
            Err(Error::NotFound) => Ok(false),
            Err(Error::Response(StatusCode::FORBIDDEN)) => Err(Unread {
                why: "GitHub does not tell this account who can write to the repository. Name the \
                      authors whose issues and pull requests start a run in the trigger."
                    .to_owned(),
                retry_at: None,
            }),
            Err(error) => Err(unread(&error)),
        }
    }
}

pub(super) fn unread(error: &Error) -> Unread {
    let retry_at = match error {
        Error::RateLimit { retry_at } => retry_at.and_then(|at| i64::try_from(at).ok()),
        _ => None,
    };
    Unread {
        why: match error {
            Error::Response(status) if status.is_redirection() => {
                "The repository has another address now. Point the project's remote at it, and \
                 save the trigger again or start a new run."
                    .to_owned()
            }
            Error::NotFound => {
                "GitHub has no such repository, or this account cannot see it.".to_owned()
            }
            error => workspace::unreadable(error),
        },
        retry_at: retry_at.and_then(|at| Timestamp::from_millisecond(at).ok()),
    }
}

/// The name of an account that people and apps can have, as GitHub's REST API spells it. Others,
/// such as whoever an imported issue names, can have a login that is someone else's here.
fn login(account: &Value, kind: &str) -> Option<String> {
    let login = account["login"].as_str()?;
    match account[kind].as_str()? {
        "User" => Some(login.to_owned()),
        "Bot" => Some(format!(
            "{}[bot]",
            login.strip_suffix("[bot]").unwrap_or(login)
        )),
        _ => None,
    }
}

fn time(value: &Value) -> Option<Timestamp> {
    value.as_str()?.parse().ok()
}

fn names(labels: &Value) -> Vec<String> {
    let labels = labels.as_array().into_iter().flatten();
    let names = labels.filter_map(|label| label["name"].as_str());
    names.map(str::to_owned).collect()
}

/// An item of the REST API's list.
fn listed(item: &Value) -> Option<Item> {
    Some(Item {
        number: item["number"].as_u64()?,
        pull_request: item["pull_request"].is_object(),
        title: item["title"].as_str()?.to_owned(),
        body: item["body"].as_str().unwrap_or_default().to_owned(),
        author: login(&item["user"], "type"),
        labels: names(&item["labels"]),
        created_at: time(&item["created_at"])?,
        updated_at: time(&item["updated_at"])?,
    })
}

/// An item of the GraphQL API with its timeline.
fn history(item: &Value) -> Option<History> {
    let events = item["timelineItems"]["nodes"].as_array()?;
    let mut edited_at = time(&item["lastEditedAt"]);
    let mut labelled = Vec::new();
    for event in events {
        let at = time(&event["createdAt"])?;
        match event["label"]["name"].as_str() {
            Some(label) => labelled.push(Labelled {
                label: label.to_owned(),
                by: login(&event["actor"], "__typename"),
                at,
            }),
            None => edited_at = edited_at.max(Some(at)),
        }
    }
    Some(History {
        item: Item {
            number: item["number"].as_u64()?,
            pull_request: item["__typename"] == "PullRequest",
            title: item["title"].as_str()?.to_owned(),
            body: item["body"].as_str()?.to_owned(),
            author: login(&item["author"], "__typename"),
            labels: names(&item["labels"]["nodes"]),
            created_at: time(&item["createdAt"])?,
            updated_at: time(&item["updatedAt"])?,
        },
        open: item["closed"] == false,
        edited_at,
        labelled,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_repository_is_named_with_its_host_off_github_com() {
        for full in ["acme/demo", "git.acme.dev:8443/acme/demo"] {
            assert_eq!(Repository::of_full(full).unwrap().in_full(), full);
        }
        for other in ["acme", "acme/../demo", "a b/acme/demo", "acme/demo?x"] {
            assert!(Repository::of_full(other).is_err(), "{other}");
        }
    }

    #[test]
    fn only_people_and_apps_have_a_login() {
        let of = |kind: &str, name: &str| login(&json!({ "type": kind, "login": name }), "type");
        assert_eq!(of("User", "octocat").as_deref(), Some("octocat"));
        assert_eq!(of("Bot", "renovate[bot]").as_deref(), Some("renovate[bot]"));
        // GraphQL's login of a bot is one that a person can have.
        assert_eq!(of("Bot", "renovate").as_deref(), Some("renovate[bot]"));
        assert_eq!(of("Mannequin", "octocat"), None);
        assert_eq!(login(&Value::Null, "type"), None);
    }

    #[test]
    fn a_new_title_is_an_edit_like_a_new_text() {
        let mut item = json!({
            "__typename": "Issue", "number": 7, "title": "New", "body": "Text", "closed": false,
            "createdAt": "2026-12-01T00:00:00Z", "updatedAt": "2026-12-04T00:00:00Z",
            "lastEditedAt": null, "author": { "__typename": "User", "login": "octocat" },
            "labels": { "nodes": [{ "name": "run" }] },
            "timelineItems": { "nodes": [
                { "createdAt": "2026-12-02T00:00:00Z", "label": { "name": "run" },
                  "actor": { "__typename": "Bot", "login": "triage" } },
                { "createdAt": "2026-12-03T00:00:00Z" },
            ] },
        });
        let read = history(&item).unwrap();
        assert_eq!(read.edited_at, "2026-12-03T00:00:00Z".parse().ok());
        assert_eq!(read.labelled[0].by.as_deref(), Some("triage[bot]"));
        assert!(read.open && !read.item.pull_request);

        item["lastEditedAt"] = json!("2026-12-04T00:00:00Z");
        let edited = history(&item).unwrap().edited_at;
        assert_eq!(edited, "2026-12-04T00:00:00Z".parse().ok());
    }
}
