//! `issues.list`: the GitHub issues of every project in the workspace, for
//! the Issues page.
//!
//! Ported from `IssueService.list`
//! (`upstream/apps/server/src/issue/IssueService.ts`) for GitHub, the one
//! tracker tern reads: one search reads a host's repositories a hundred at a
//! time, as `pullRequests.list` does.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use serde_json::{Value, json};
use tern_server_files::wire;
use tern_server_store::db::Database;
use tern_server_wire::Answer;

use super::pull_list::actor;
use super::repository::Reads;
use super::search::{self, IssueQuery};
use super::workspace::{self, Chunk, Scope};

const METHOD: &str = "issues.list";
/// Rows a search reads when the payload names no limit.
const DEFAULT_LIMIT: i64 = 50;
/// GitHub's most in one search page.
const PAGE_MOST: i64 = 100;

const QUERY: &str = "query WorkspaceIssues($q:String!,$first:Int!,$after:String){\
    viewer{login} \
    search(query:$q type:ISSUE first:$first after:$after){\
    pageInfo{hasNextPage endCursor} \
    nodes{... on Issue{\
    number title url state stateReason createdAt updatedAt closedAt \
    repository{nameWithOwner} \
    author{login avatarUrl ... on User{name}} \
    assignees(first:10){nodes{login name avatarUrl}} \
    labels(first:20){nodes{name color description}} \
    milestone{number title dueOn} \
    comments{totalCount}}}}}";

impl Reads {
    pub(super) async fn issue_list(
        self: &Arc<Self>,
        db: Arc<Database>,
        input: Option<Value>,
    ) -> Answer {
        self.list_issues(db, input, false).await
    }

    pub(super) async fn list_issues(
        self: &Arc<Self>,
        db: Arc<Database>,
        input: Option<Value>,
        require_project: bool,
    ) -> Answer {
        let Some(request) = input.as_ref().and_then(ListRequest::of) else {
            return Answer::Defect(format!("{METHOD} payload does not match its schema"));
        };
        if require_project && request.scope.project.is_none() {
            return Answer::Defect("Pass a projectId to list issues.".to_owned());
        }
        let Ok(workspace) = self.workspace(&db, &request.scope).await else {
            return Answer::Exit(Err(json!({
                "_tag": "IssueOperationError", "operation": "listProjects",
                "detail": "The project list could not be read.",
            })));
        };
        if require_project && workspace.projects.is_empty() {
            return Answer::Exit(Err(json!({
                "_tag": "IssueProjectNotFoundError", "projectId": request.scope.project,
                "detail": "The project was not found or has no GitHub repository.",
            })));
        }
        let cursors = request.cursors.as_ref();
        let chunks = workspace.chunks(cursors);
        let answers = self
            .search_chunks(&chunks, cursors, request.limit, QUERY, |names| {
                search::issues(&request.query, names)
            })
            .await;
        let mut gathered = workspace::gather(
            &workspace,
            &chunks,
            answers,
            cursors.is_none(),
            |node, chunk, _| entry(node, chunk),
        );
        sort(&mut gathered.entries, request.query.sort);
        let trackers: Vec<Value> = workspace
            .projects
            .iter()
            .map(|(host, ids)| {
                let failure = gathered.failures.get(host);
                json!({
                    "tracker": "github", "host": host.as_str(),
                    "projectCount": ids.len(),
                    "configured": !failure.is_some_and(workspace::signed_out),
                    "detail": failure.map(workspace::unreadable),
                })
            })
            .collect();
        Answer::Exit(Ok(json!({
            "viewers": gathered.viewers,
            "trackers": trackers,
            "entries": gathered.entries,
            "errors": gathered.errors,
            "nextCursors": gathered.next_cursors,
        })))
    }
}

struct ListRequest<'a> {
    query: IssueQuery<'a>,
    scope: Scope<'a>,
    limit: i64,
    cursors: Option<BTreeMap<String, String>>,
}

impl<'a> ListRequest<'a> {
    fn of(payload: &'a Value) -> Option<Self> {
        let fields = wire::Fields::of(payload)?;
        let state = fields.optional_literal("state", &["all", "open", "closed"])??;
        let involvement = fields
            .optional_literal("involvement", &["all", "assigned", "authored", "mentioned"])?
            .unwrap_or("all");
        let project = fields.optional_trimmed_non_empty("projectId")?;
        let excluded = match payload.get("excludeProjectIds") {
            None => HashSet::new(),
            Some(ids) => {
                let ids = ids.as_array()?;
                if ids.len() > 1_000 {
                    return None;
                }
                ids.iter()
                    .map(Value::as_str)
                    .collect::<Option<HashSet<_>>>()?
            }
        };
        let host = fields.optional_trimmed_non_empty("host")?;
        let limit = fields
            .optional_int("limit", 1, 200)?
            .unwrap_or(DEFAULT_LIMIT);
        let text = fields.optional_trimmed_non_empty("query")?;
        if text.is_some_and(|text| wire::js_length(text) > 200) {
            return None;
        }
        let labels = match payload.get("labels") {
            None => Vec::new(),
            Some(labels) => {
                let labels = labels.as_array()?;
                if labels.len() > 20 {
                    return None;
                }
                labels
                    .iter()
                    .map(|label| {
                        let label = wire::js_trim(label.as_str()?);
                        (!label.is_empty() && wire::js_length(label) <= 200).then_some(label)
                    })
                    .collect::<Option<Vec<_>>>()?
            }
        };
        let assignee = fields.optional_trimmed_non_empty("assignee")?;
        if assignee.is_some_and(|assignee| wire::js_length(assignee) > 320) {
            return None;
        }
        let sort = fields
            .optional_literal("sort", &["updated", "created"])?
            .unwrap_or("updated");
        Some(Self {
            query: IssueQuery {
                state,
                involvement,
                text,
                labels,
                assignee,
                sort,
            },
            scope: Scope {
                project,
                excluded,
                host,
                ..Scope::default()
            },
            limit: limit.min(PAGE_MOST),
            cursors: workspace::cursors(payload.get("cursors"))?,
        })
    }
}

/// A row of the listing, from a search result. An issue of a repository the
/// search was not meant to read belongs to no project and is left out.
fn entry(node: &Value, chunk: &Chunk<'_>) -> Option<Value> {
    let listed = chunk.project_of(node["repository"]["nameWithOwner"].as_str()?)?;
    summary(
        node,
        chunk.host.as_str(),
        &listed.name(),
        &listed.project.id,
        &listed.project.title,
    )
}

/// Where an issue stands, from GitHub's `state` and `stateReason` of it.
pub(super) fn state(node: &Value) -> Option<Value> {
    match node["state"].as_str()? {
        "OPEN" => Some(json!({"category": "open", "name": "Open"})),
        "CLOSED" => {
            let reason = node["stateReason"].as_str().map(str::to_lowercase);
            Some(json!({"category": "closed", "name": "Closed", "closeReason": reason}))
        }
        _ => None,
    }
}

/// An issue as a row shows it, from GitHub's issue fields: the listing's
/// rows and the head of an issue's detail.
pub(super) fn summary(
    node: &Value,
    host: &str,
    scope: &str,
    project_id: &str,
    project_title: &str,
) -> Option<Value> {
    let number = node["number"].as_u64()?;
    let state = state(node)?;
    let list = |field: &str, read: &dyn Fn(&Value) -> Option<Value>| -> Vec<Value> {
        node[field]["nodes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(read)
            .collect()
    };
    let labels = list("labels", &|label| {
        Some(json!({
            "name": label["name"].as_str()?, "color": label["color"].as_str(),
            "description": label["description"].as_str(),
        }))
    });
    let assignees = list("assignees", &|person| {
        Some(actor(person)).filter(|a| !a.is_null())
    });
    // tern's own field: upstream's issues carry no milestone.
    let milestone = &node["milestone"];
    let milestone = milestone["number"].as_u64().and_then(|number| {
        Some(json!({
            "number": number, "title": milestone["title"].as_str()?,
            "dueOn": milestone["dueOn"].as_str(),
        }))
    });
    Some(json!({
        "tracker": "github",
        "host": host,
        "scope": scope,
        "key": number.to_string(),
        "displayKey": format!("#{number}"),
        "title": node["title"].as_str()?,
        "url": node["url"].as_str()?,
        "author": actor(&node["author"]),
        "state": state,
        "createdAt": node["createdAt"].as_str()?,
        "updatedAt": node["updatedAt"].as_str()?,
        "closedAt": node["closedAt"].as_str(),
        "assignees": assignees,
        "labels": labels,
        "commentCount": node["comments"]["totalCount"].as_u64().unwrap_or(0),
        "milestone": milestone,
        "projectId": project_id,
        "projectTitle": project_title,
    }))
}

/// Newest first by the date the listing sorts on, across every search.
fn sort(entries: &mut [Value], by: &str) {
    let field = if by == "created" {
        "createdAt"
    } else {
        "updatedAt"
    };
    entries.sort_by(|a, b| {
        let at = |entry: &Value| entry[field].as_str().unwrap_or_default().to_owned();
        at(b).cmp(&at(a))
    });
}

#[cfg(test)]
mod tests {
    use super::super::github::Host;
    use super::super::workspace::tests::listed;
    use super::*;

    #[test]
    fn a_closed_issue_carries_why_it_closed_and_its_people() {
        let host = Host::parse("github.com").unwrap();
        let listed = [listed("p1", "Tern", "terndotdev/tern")];
        let chunk = Chunk {
            key: "github.com 0".to_owned(),
            host: &host,
            listed: &listed,
        };
        let node = json!({
            "number": 636, "title": "Pages", "url": "https://github.com/terndotdev/tern/issues/636",
            "state": "CLOSED", "stateReason": "NOT_PLANNED",
            "createdAt": "2026-12-01T00:00:00Z", "updatedAt": "2026-12-02T00:00:00Z",
            "repository": {"nameWithOwner": "terndotdev/tern"},
            "author": null,
            "assignees": {"nodes": [{"login": "octocat"}, {"name": "ghost"}]},
            "labels": {"nodes": [{"name": "bug", "color": "d73a4a"}]},
            "comments": {"totalCount": 3},
            "milestone": {"number": 4, "title": "1.20261212.0", "dueOn": "2026-12-12T00:00:00Z"},
        });
        let row = entry(&node, &chunk).expect("a row of a listed repository");
        assert_eq!(
            row["milestone"],
            json!({"number": 4, "title": "1.20261212.0", "dueOn": "2026-12-12T00:00:00Z"})
        );
        assert_eq!(row["displayKey"], "#636");
        assert_eq!(row["state"]["closeReason"], "not_planned");
        assert_eq!(row["author"], Value::Null);
        assert_eq!(row["assignees"].as_array().map(Vec::len), Some(1));
        assert_eq!(row["commentCount"], 3);
        assert!(entry(&json!({"repository": {"nameWithOwner": "evil/x"}}), &chunk).is_none());
    }

    #[test]
    fn issues_sort_newest_first_by_the_date_asked_for() {
        let mut rows = vec![
            json!({"key": "1", "createdAt": "2026-12-03", "updatedAt": "2026-12-03"}),
            json!({"key": "2", "createdAt": "2026-12-01", "updatedAt": "2026-12-05"}),
        ];
        sort(&mut rows, "created");
        assert_eq!(rows[0]["key"], "1");
        sort(&mut rows, "updated");
        assert_eq!(rows[0]["key"], "2");
    }

    #[test]
    fn a_listing_payload_takes_upstreams_shape_and_refuses_others() {
        let payload = json!({"state": "closed", "involvement": "assigned", "labels": ["bug"],
            "excludeProjectIds": ["p2"], "sort": "created", "limit": 150});
        let request = ListRequest::of(&payload).expect("a valid payload");
        assert_eq!(request.query.labels, ["bug"]);
        assert_eq!(request.limit, PAGE_MOST);
        assert!(request.scope.excluded.contains("p2"));
        assert!(ListRequest::of(&json!({"state": "merged"})).is_none());
        assert!(ListRequest::of(&json!({"state": "open", "labels": [""]})).is_none());
        assert!(ListRequest::of(&json!({"state": "open", "sort": "votes"})).is_none());
    }
}
