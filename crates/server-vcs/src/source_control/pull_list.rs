//! `pullRequests.list` and `pullRequests.listStats`: the pull requests of
//! every project in the workspace, for the Pull Requests page.
//!
//! Ported from `PullRequestService.list` and `listStats`
//! (`upstream/apps/server/src/pullRequest/PullRequestService.ts`) with
//! GitHub's search across repositories (`listChangeRequestsAcross`). One
//! search reads a host's repositories a hundred at a time.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use serde_json::{Map, Value, json};
use tern_server_files::wire;
use tern_server_store::db::Database;
use tern_server_wire::Answer;

use super::github::Host;
use super::repository::{Reads, Repository};
use super::search::{self, PullQuery};
use super::workspace::{self, Chunk, Scope};

const LIST: &str = "pullRequests.list";
const STATS: &str = "pullRequests.listStats";
/// Rows a search reads when the payload names no limit, upstream's
/// `DEFAULT_REPOSITORY_LIST_LIMIT`.
const DEFAULT_LIMIT: i64 = 99;
/// GitHub's most in one search page.
const PAGE_MOST: i64 = 100;
/// Pull requests one stats query reads.
const STATS_BATCH: usize = 50;

const QUERY: &str = "query WorkspacePullRequests($q:String!,$first:Int!,$after:String){\
    viewer{login} \
    search(query:$q type:ISSUE first:$first after:$after){\
    pageInfo{hasNextPage endCursor} \
    nodes{... on PullRequest{\
    number title url state isDraft createdAt updatedAt headRefName baseRefName mergeable reviewDecision \
    repository{nameWithOwner} \
    author{login avatarUrl ... on User{name}} \
    labels(first:20){nodes{name color description}} \
    commits(last:1){nodes{commit{statusCheckRollup{state}}}} \
    reviewRequests(first:20){nodes{requestedReviewer{__typename ... on User{login}}}}}}}}";

impl Reads {
    pub(super) async fn pull_request_list(
        self: &Arc<Self>,
        db: Arc<Database>,
        input: Option<Value>,
    ) -> Answer {
        let Some(request) = input.as_ref().and_then(ListRequest::of) else {
            return Answer::Defect(format!("{LIST} payload does not match its schema"));
        };
        let Ok(workspace) = self.workspace(&db, &request.scope).await else {
            return Answer::Exit(Err(json!({
                "_tag": "PullRequestOperationError", "operation": "listProjects",
                "detail": "The project list could not be read.",
            })));
        };
        let cursors = request.cursors.as_ref();
        let chunks = workspace.chunks(cursors);
        let answers = self
            .search_chunks(&chunks, cursors, request.limit, QUERY, |names| {
                search::pull_requests(&request.query, names)
            })
            .await;
        let reviewing = request.query.involvement == "reviewing";
        let mut gathered = workspace::gather(
            &workspace,
            &chunks,
            answers,
            cursors.is_none(),
            |node, chunk, viewer| entry(node, chunk, viewer, reviewing),
        );
        sort_newest_first(&mut gathered.entries);
        Answer::Exit(Ok(json!({
            "viewers": gathered.viewers,
            "providers": workspace.summaries(&gathered.failures),
            "entries": gathered.entries,
            "errors": gathered.errors,
            "truncated": gathered.truncated,
            "nextCursors": gathered.next_cursors,
        })))
    }

    pub(super) async fn pull_request_list_stats(
        self: &Arc<Self>,
        db: Arc<Database>,
        input: Option<Value>,
    ) -> Answer {
        let Some(refs) = input.as_ref().and_then(stats_refs) else {
            return Answer::Defect(format!("{STATS} payload does not match its schema"));
        };
        // Each project's repository resolves once, however many of its rows
        // ask.
        let mut routes: HashMap<(String, String, Option<String>), Option<Repository>> =
            HashMap::new();
        let mut wanted: BTreeMap<(Host, String, String), Vec<(StatRef, u64)>> = BTreeMap::new();
        for reference in refs {
            let key = (
                reference.project.clone(),
                reference.repository.to_lowercase(),
                reference.host.clone(),
            );
            if !routes.contains_key(&key) {
                let route = self
                    .route(
                        &db,
                        &reference.project,
                        &reference.repository,
                        reference.host.as_deref(),
                        false,
                    )
                    .await
                    .ok();
                routes.insert(key.clone(), route);
            }
            if let Some(Some(repo)) = routes.get(&key) {
                let number = reference.number;
                wanted
                    .entry((repo.host.clone(), repo.owner.clone(), repo.name.clone()))
                    .or_default()
                    .push((reference, number));
            }
        }
        let mut by_host: BTreeMap<Host, Vec<(String, String, StatRef, u64)>> = BTreeMap::new();
        for ((host, owner, name), refs) in wanted {
            for (reference, number) in refs {
                by_host.entry(host.clone()).or_default().push((
                    owner.clone(),
                    name.clone(),
                    reference,
                    number,
                ));
            }
        }
        let mut stats = Vec::new();
        for (host, refs) in by_host {
            for batch in refs.chunks(STATS_BATCH) {
                let (query, variables) = stats_query(batch);
                // A batch that fails leaves its rows at zero, as a listing
                // shows them before the stats arrive.
                let Ok(response) = self.client.graphql(&host, &query, variables).await else {
                    continue;
                };
                stats.extend(read_stats(&response.body["data"], batch, &host));
            }
        }
        Answer::Exit(Ok(json!({ "stats": stats })))
    }
}

struct ListRequest<'a> {
    query: PullQuery<'a>,
    scope: Scope<'a>,
    limit: i64,
    cursors: Option<BTreeMap<String, String>>,
}

impl<'a> ListRequest<'a> {
    fn of(payload: &'a Value) -> Option<Self> {
        let fields = wire::Fields::of(payload)?;
        let state = fields.optional_literal("state", &["all", "open", "closed", "merged"])??;
        let involvement = fields
            .optional_literal("involvement", &["all", "reviewing", "authored"])?
            .unwrap_or("all");
        let filters = match payload.get("filters") {
            None => None,
            Some(filters) if filters.is_object() => Some(filters),
            Some(_) => return None,
        };
        let project = fields.optional_trimmed_non_empty("projectId")?;
        let projects = match payload.get("projectIds") {
            None => None,
            Some(ids) => {
                let ids = ids.as_array()?;
                if ids.len() > 100 {
                    return None;
                }
                Some(
                    ids.iter()
                        .map(Value::as_str)
                        .collect::<Option<HashSet<_>>>()?,
                )
            }
        };
        let host = fields.optional_trimmed_non_empty("host")?;
        let limit = fields
            .optional_int("limit", 1, 500)?
            .unwrap_or(DEFAULT_LIMIT);
        let text = fields.optional_trimmed_non_empty("query")?;
        if text.is_some_and(|text| wire::js_length(text) > 200) {
            return None;
        }
        Some(Self {
            query: PullQuery {
                state,
                involvement,
                text,
                filters,
            },
            scope: Scope {
                project,
                projects,
                host,
                ..Scope::default()
            },
            limit: limit.min(PAGE_MOST),
            cursors: workspace::cursors(payload.get("cursors"))?,
        })
    }
}

/// A row of the listing, from a search result. A pull request of a
/// repository the search was not meant to read, as a `repo:` the user typed
/// would bring in, belongs to no project and is left out.
///
/// `reviewing` says the search asked for pull requests waiting on the
/// viewer, so each row is one, a team's request too.
fn entry(node: &Value, chunk: &Chunk<'_>, viewer: Option<&str>, reviewing: bool) -> Option<Value> {
    let listed = chunk.project_of(node["repository"]["nameWithOwner"].as_str()?)?;
    let state = match node["state"].as_str()? {
        "OPEN" => "open",
        "MERGED" => "merged",
        "CLOSED" => "closed",
        _ => return None,
    };
    let mergeability = match node["mergeable"].as_str() {
        Some("MERGEABLE") => "mergeable",
        Some("CONFLICTING") => "conflicting",
        _ => "unknown",
    };
    let review = match node["reviewDecision"].as_str() {
        Some("APPROVED") => Some("approved"),
        Some("CHANGES_REQUESTED") => Some("changes-requested"),
        Some("REVIEW_REQUIRED") => Some("review-required"),
        _ => None,
    };
    let checks = match node["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["state"].as_str()
    {
        Some("SUCCESS") => Some("passing"),
        Some("FAILURE" | "ERROR") => Some("failing"),
        Some("PENDING" | "EXPECTED") => Some("pending"),
        _ => None,
    };
    let requested = reviewing
        || viewer.is_some_and(|viewer| {
            node["reviewRequests"]["nodes"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|request| request["requestedReviewer"]["login"].as_str())
                .any(|login| login.eq_ignore_ascii_case(viewer))
        });
    let labels: Vec<Value> = node["labels"]["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|label| {
            let name = label["name"].as_str()?;
            Some(json!({
                "name": name, "color": label["color"].as_str(),
                "description": label["description"].as_str(),
            }))
        })
        .collect();
    Some(json!({
        "provider": "github",
        "host": chunk.host.as_str(),
        "projectId": listed.project.id,
        "projectTitle": listed.project.title,
        "repository": listed.name(),
        "number": node["number"].as_u64()?,
        "title": node["title"].as_str()?,
        "url": node["url"].as_str()?,
        "author": actor(&node["author"]),
        "headBranch": node["headRefName"].as_str()?,
        "baseBranch": node["baseRefName"].as_str()?,
        "state": state,
        "isDraft": node["isDraft"] == true,
        "mergeability": mergeability,
        "additions": 0,
        "deletions": 0,
        "createdAt": node["createdAt"].as_str()?,
        "updatedAt": node["updatedAt"].as_str()?,
        "viewerReviewRequested": requested,
        "labels": labels,
        "reviewDecision": review,
        "checksState": checks,
    }))
}

/// A pull request's or an issue's author or assignee, `null` for a deleted
/// account.
pub(super) fn actor(node: &Value) -> Value {
    match node["login"].as_str() {
        Some(login) => json!({
            "login": login,
            "name": node["name"].as_str().filter(|name| !name.is_empty()),
            "avatarUrl": node["avatarUrl"].as_str(),
        }),
        None => Value::Null,
    }
}

/// Newest update first across every search, as one host's older rows may
/// outrank another's.
pub(super) fn sort_newest_first(entries: &mut [Value]) {
    entries.sort_by(|a, b| {
        let at = |entry: &Value| entry["updatedAt"].as_str().unwrap_or_default().to_owned();
        at(b).cmp(&at(a))
    });
}

#[derive(Clone, Debug)]
struct StatRef {
    project: String,
    host: Option<String>,
    repository: String,
    number: u64,
}

fn stats_refs(payload: &Value) -> Option<Vec<StatRef>> {
    let refs = wire::Fields::of(payload)?.array("refs")?;
    if refs.len() > 500 {
        return None;
    }
    refs.iter()
        .map(|reference| {
            let fields = wire::Fields::of(reference)?;
            Some(StatRef {
                project: fields.trimmed_non_empty("projectId")?.to_owned(),
                host: fields
                    .optional_trimmed_non_empty("host")?
                    .map(str::to_owned),
                repository: fields.trimmed_non_empty("repository")?.to_owned(),
                number: fields.int("number", 1, i32::MAX.into())? as u64,
            })
        })
        .collect()
}

/// One query for a batch of pull requests, each aliased by its place in the
/// batch, with every name passed as a variable.
fn stats_query(batch: &[(String, String, StatRef, u64)]) -> (String, Value) {
    let mut params = Vec::new();
    let mut fields = Vec::new();
    let mut variables = Map::new();
    for (index, (owner, name, _, number)) in batch.iter().enumerate() {
        params.push(format!("$o{index}:String!,$n{index}:String!"));
        fields.push(format!(
            "r{index}:repository(owner:$o{index} name:$n{index}){{pullRequest(number:{number}){{additions deletions}}}}"
        ));
        variables.insert(format!("o{index}"), json!(owner));
        variables.insert(format!("n{index}"), json!(name));
    }
    (
        format!(
            "query PullRequestStats({}){{{}}}",
            params.join(","),
            fields.join(" ")
        ),
        Value::Object(variables),
    )
}

fn read_stats(data: &Value, batch: &[(String, String, StatRef, u64)], host: &Host) -> Vec<Value> {
    batch
        .iter()
        .enumerate()
        .filter_map(|(index, (_, _, reference, number))| {
            let row = &data[format!("r{index}")]["pullRequest"];
            Some(json!({
                "projectId": reference.project,
                "host": reference.host.clone().unwrap_or_else(|| host.as_str().to_owned()),
                "repository": reference.repository,
                "number": number,
                "additions": row["additions"].as_u64()?,
                "deletions": row["deletions"].as_u64()?,
            }))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::super::workspace::Listed;
    use super::super::workspace::tests::listed;
    use super::*;

    fn chunk<'a>(host: &'a Host, listed: &'a [Listed]) -> Chunk<'a> {
        Chunk {
            key: "github.com 0".to_owned(),
            host,
            listed,
        }
    }

    fn node(repository: &str, state: &str) -> Value {
        json!({
            "number": 7, "title": "Lists", "url": "https://github.com/a/b/pull/7",
            "state": state, "isDraft": false, "createdAt": "2026-12-01T00:00:00Z",
            "updatedAt": "2026-12-02T00:00:00Z", "headRefName": "feat", "baseRefName": "main",
            "mergeable": "CONFLICTING", "reviewDecision": "CHANGES_REQUESTED",
            "repository": {"nameWithOwner": repository},
            "author": {"login": "octocat", "name": "", "avatarUrl": null},
            "commits": {"nodes": [{"commit": {"statusCheckRollup": {"state": "ERROR"}}}]},
            "reviewRequests": {"nodes": [{"requestedReviewer": {"__typename": "User", "login": "OctoCat"}}]},
        })
    }

    #[test]
    fn a_row_belongs_to_the_project_whose_repository_it_names() {
        let host = Host::parse("github.com").unwrap();
        let listed = [listed("p1", "Tern", "terndotdev/tern")];
        let row = entry(
            &node("TernDotDev/Tern", "MERGED"),
            &chunk(&host, &listed),
            Some("octocat"),
            false,
        )
        .expect("a row of a listed repository");
        assert_eq!(row["projectId"], "p1");
        assert_eq!(row["repository"], "terndotdev/tern");
        assert_eq!(row["state"], "merged");
        assert_eq!(row["mergeability"], "conflicting");
        assert_eq!(row["checksState"], "failing");
        assert_eq!(row["reviewDecision"], "changes-requested");
        assert_eq!(row["viewerReviewRequested"], true);
        assert_eq!(row["author"]["name"], Value::Null);
    }

    #[test]
    fn a_row_of_a_repository_the_search_did_not_name_is_left_out() {
        let host = Host::parse("github.com").unwrap();
        let listed = [listed("p1", "Tern", "terndotdev/tern")];
        assert!(
            entry(
                &node("evil/x", "OPEN"),
                &chunk(&host, &listed),
                Some("octocat"),
                false
            )
            .is_none()
        );
        assert!(
            entry(
                &node("terndotdev/tern", "DRAFTY"),
                &chunk(&host, &listed),
                Some("octocat"),
                false
            )
            .is_none()
        );
    }

    #[test]
    fn rows_from_every_search_sort_newest_update_first() {
        let mut rows = vec![
            json!({"updatedAt": "2026-12-01T00:00:00Z"}),
            json!({"updatedAt": "2026-12-03T00:00:00Z"}),
            json!({"updatedAt": "2026-12-02T00:00:00Z"}),
        ];
        sort_newest_first(&mut rows);
        let order: Vec<&str> = rows
            .iter()
            .map(|r| r["updatedAt"].as_str().unwrap())
            .collect();
        assert_eq!(
            order,
            [
                "2026-12-03T00:00:00Z",
                "2026-12-02T00:00:00Z",
                "2026-12-01T00:00:00Z"
            ]
        );
    }

    #[test]
    fn stats_come_back_for_the_rows_github_found_under_the_names_asked() {
        let host = Host::parse("github.com").unwrap();
        let reference = |number| StatRef {
            project: "p1".to_owned(),
            host: None,
            repository: "TernDotDev/tern".to_owned(),
            number,
        };
        let batch = vec![
            ("terndotdev".to_owned(), "tern".to_owned(), reference(1), 1),
            ("terndotdev".to_owned(), "tern".to_owned(), reference(2), 2),
        ];
        let (query, variables) = stats_query(&batch);
        assert!(query.contains("r1:repository(owner:$o1 name:$n1){pullRequest(number:2)"));
        assert_eq!(variables["n0"], "tern");
        let data = json!({
            "r0": {"pullRequest": {"additions": 10, "deletions": 2}},
            "r1": {"pullRequest": null},
        });
        assert_eq!(
            read_stats(&data, &batch, &host),
            vec![json!({
                "projectId": "p1", "host": "github.com", "repository": "TernDotDev/tern",
                "number": 1, "additions": 10, "deletions": 2,
            })]
        );
    }

    #[test]
    fn a_listing_payload_takes_upstreams_shape_and_refuses_others() {
        let payload = json!({"state": "merged", "involvement": "authored", "limit": 400,
            "projectIds": ["p1"], "query": "fix", "filters": {"draft": "hide"}});
        let request = ListRequest::of(&payload).expect("a valid payload");
        assert_eq!(request.query.state, "merged");
        assert_eq!(request.limit, PAGE_MOST);
        assert!(ListRequest::of(&json!({})).is_none());
        assert!(ListRequest::of(&json!({"state": "draft"})).is_none());
        assert!(ListRequest::of(&json!({"state": "open", "filters": 1})).is_none());
        assert!(ListRequest::of(&json!({"state": "open", "query": "x".repeat(201)})).is_none());
    }
}
