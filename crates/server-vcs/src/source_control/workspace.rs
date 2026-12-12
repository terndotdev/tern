//! The GitHub repositories of the workspace's projects, for listings that
//! read every project at once: `pullRequests.list` and `issues.list`.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use serde_json::{Map, Value, json};
use tern_server_store::db::Database;
use tokio::task::JoinSet;

use super::github::{Error, Host};
use super::repository::{Reads, Repository};
use super::search;

/// Projects whose remotes are read at once.
const CONCURRENCY: usize = 8;

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Project {
    pub(super) id: String,
    pub(super) title: String,
    pub(super) root: String,
}

/// A repository the listing reads, with the project its rows belong to.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Listed {
    pub(super) project: Project,
    pub(super) repository: Repository,
}

impl Listed {
    pub(super) fn name(&self) -> String {
        format!("{}/{}", self.repository.owner, self.repository.name)
    }
}

/// Which projects a listing covers.
#[derive(Debug, Default)]
pub(super) struct Scope<'a> {
    pub(super) project: Option<&'a str>,
    pub(super) projects: Option<HashSet<&'a str>>,
    pub(super) excluded: HashSet<&'a str>,
    pub(super) host: Option<&'a str>,
}

impl Scope<'_> {
    fn covers(&self, project: &Project) -> bool {
        self.project.is_none_or(|id| id == project.id)
            && self
                .projects
                .as_ref()
                .is_none_or(|ids| ids.contains(project.id.as_str()))
            && !self.excluded.contains(project.id.as_str())
    }
}

/// The repositories a listing reads, by host, and the projects of each host.
#[derive(Debug, Default)]
pub(super) struct Workspace {
    /// One project per repository: the first, by title, of those that share
    /// one, so a repository's rows show once.
    pub(super) hosts: BTreeMap<Host, Vec<Listed>>,
    /// Every project on each host, the ones sharing a repository too.
    pub(super) projects: BTreeMap<Host, Vec<String>>,
    /// Projects on a GitHub host whose repository cannot be searched by name.
    pub(super) unsearchable: Vec<Listed>,
}

impl Workspace {
    pub(super) fn of(mut listed: Vec<Listed>, host: Option<&str>) -> Self {
        listed.retain(|listed| {
            host.is_none_or(|host| listed.repository.host.as_str().eq_ignore_ascii_case(host))
        });
        listed.sort_by(|a, b| {
            (a.project.title.to_lowercase(), &a.project.id)
                .cmp(&(b.project.title.to_lowercase(), &b.project.id))
        });
        let mut workspace = Self::default();
        let mut seen = HashSet::new();
        for listed in listed {
            let host = listed.repository.host.clone();
            workspace
                .projects
                .entry(host.clone())
                .or_default()
                .push(listed.project.id.clone());
            if !search::searchable(&listed.name()) {
                workspace.unsearchable.push(listed);
                continue;
            }
            if seen.insert((host.clone(), listed.name().to_lowercase())) {
                workspace.hosts.entry(host).or_default().push(listed);
            }
        }
        workspace
    }

    /// The chunks of a host's repositories one search each reads, keyed for
    /// the cursors that carry a listing on: `"<host> <chunk>"`. A
    /// continuation reads only the chunks its cursors name.
    pub(super) fn chunks(&self, cursors: Option<&BTreeMap<String, String>>) -> Vec<Chunk<'_>> {
        self.hosts
            .iter()
            .flat_map(|(host, listed)| {
                listed
                    .chunks(search::REPOSITORY_CHUNK)
                    .enumerate()
                    .map(move |(index, listed)| Chunk {
                        key: format!("{host} {index}"),
                        host,
                        listed,
                    })
            })
            .filter(|chunk| cursors.is_none_or(|cursors| cursors.contains_key(&chunk.key)))
            .collect()
    }

    /// The hosts the listing reads, as upstream's provider summaries.
    pub(super) fn summaries(&self, failures: &BTreeMap<Host, Error>) -> Vec<Value> {
        self.projects
            .iter()
            .map(|(host, ids)| {
                let failure = failures.get(host);
                json!({
                    "host": host.as_str(), "kind": "github",
                    "searchesOnHost": true,
                    "projectCount": ids.len(), "projectIds": ids,
                    "configured": !failure.is_some_and(signed_out),
                    "detail": failure.map(unreadable),
                })
            })
            .collect()
    }
}

/// Repositories of one host that one search reads.
pub(super) struct Chunk<'a> {
    pub(super) key: String,
    pub(super) host: &'a Host,
    pub(super) listed: &'a [Listed],
}

impl Chunk<'_> {
    /// The project whose rows a result of `repository` are.
    pub(super) fn project_of(&self, repository: &str) -> Option<&Listed> {
        self.listed
            .iter()
            .find(|listed| listed.name().eq_ignore_ascii_case(repository))
    }
}

/// What the searches of a listing found, put together.
#[derive(Debug, Default)]
pub(super) struct Gathered {
    pub(super) viewers: Map<String, Value>,
    pub(super) entries: Vec<Value>,
    pub(super) errors: Vec<Value>,
    /// The first failure of each host that failed.
    pub(super) failures: BTreeMap<Host, Error>,
    pub(super) next_cursors: Map<String, Value>,
    pub(super) truncated: bool,
}

/// Puts the answers of a listing's searches together, one answer for each
/// chunk in order. `row` makes a row from a search result, with the login of
/// the account the host was read as. A host that failed names each of its
/// projects in the errors, and the first page also names the projects whose
/// repository cannot be searched.
pub(super) fn gather(
    workspace: &Workspace,
    chunks: &[Chunk<'_>],
    answers: Vec<Result<Value, Error>>,
    first_page: bool,
    row: impl Fn(&Value, &Chunk<'_>, Option<&str>) -> Option<Value>,
) -> Gathered {
    let mut gathered = Gathered {
        errors: if first_page {
            unsearchable_errors(workspace)
        } else {
            Vec::new()
        },
        ..Gathered::default()
    };
    for (chunk, answer) in chunks.iter().zip(answers) {
        let body = match answer {
            Ok(body) => body,
            Err(error) => {
                gathered.errors.extend(project_errors(chunk.listed, &error));
                gathered.failures.entry(chunk.host.clone()).or_insert(error);
                continue;
            }
        };
        let data = &body["data"];
        let viewer = data["viewer"]["login"].as_str();
        if let Some(viewer) = viewer {
            gathered
                .viewers
                .insert(chunk.host.as_str().to_owned(), json!(viewer));
        }
        let info = &data["search"]["pageInfo"];
        if info["hasNextPage"] == true {
            gathered.truncated = true;
            if let Some(cursor) = info["endCursor"].as_str() {
                gathered
                    .next_cursors
                    .insert(chunk.key.clone(), json!(cursor));
            }
        }
        let nodes = data["search"]["nodes"].as_array().into_iter().flatten();
        gathered
            .entries
            .extend(nodes.filter_map(|node| row(node, chunk, viewer)));
    }
    gathered
}

/// Whether `error` means no credential works for the host.
pub(super) fn signed_out(error: &Error) -> bool {
    matches!(
        error,
        Error::NotSignedIn(_)
            | Error::CredentialLookup(_)
            | Error::CredentialTimeout(_)
            | Error::SecretUnresolved(_)
            | Error::Authentication(_)
    )
}

/// What to tell the user about a host that could not be read.
pub(super) fn unreadable(error: &Error) -> String {
    if signed_out(error) {
        "Sign in to GitHub to read it: run gh auth login.".to_owned()
    } else if matches!(error, Error::RateLimit { .. }) {
        "GitHub's rate limit is spent. Try again in a few minutes.".to_owned()
    } else {
        format!("GitHub could not be read: {error}.")
    }
}

/// The errors of the projects a failed search covered.
pub(super) fn project_errors(chunk: &[Listed], error: &Error) -> Vec<Value> {
    chunk
        .iter()
        .map(|listed| {
            json!({
                "projectId": listed.project.id, "projectTitle": listed.project.title,
                "message": format!("{} could not be read. {}", listed.name(), unreadable(error)),
            })
        })
        .collect()
}

/// Where each project of a listing whose repository cannot be searched
/// stands.
pub(super) fn unsearchable_errors(workspace: &Workspace) -> Vec<Value> {
    workspace
        .unsearchable
        .iter()
        .map(|listed| {
            json!({
                "projectId": listed.project.id, "projectTitle": listed.project.title,
                "message": format!("{} has a name GitHub's search cannot take.", listed.name()),
            })
        })
        .collect()
}

/// The cursors a continuation names, each checked as upstream's schema does.
pub(super) fn cursors(value: Option<&Value>) -> Option<Option<BTreeMap<String, String>>> {
    let Some(value) = value else {
        return Some(None);
    };
    let object = value.as_object()?;
    let mut out = BTreeMap::new();
    for (key, cursor) in object {
        let cursor = cursor.as_str()?.trim();
        if key.trim().is_empty() || cursor.is_empty() || cursor.len() > 4096 {
            return None;
        }
        out.insert(key.clone(), cursor.to_owned());
    }
    Some(Some(out))
}

impl Reads {
    /// Runs `query` on GitHub for each chunk at once, with the search
    /// `search` makes from the chunk's repository names, and hands back the
    /// bodies in order. A search whose task ends early fails as a lost
    /// request would.
    pub(super) async fn search_chunks(
        self: &Arc<Self>,
        chunks: &[Chunk<'_>],
        cursors: Option<&BTreeMap<String, String>>,
        limit: i64,
        query: &'static str,
        search: impl Fn(&[String]) -> String,
    ) -> Vec<Result<Value, Error>> {
        let handles: Vec<_> = chunks
            .iter()
            .map(|chunk| {
                let names: Vec<String> = chunk.listed.iter().map(Listed::name).collect();
                let variables = json!({
                    "q": search(&names), "first": limit,
                    "after": cursors.and_then(|cursors| cursors.get(&chunk.key)),
                });
                let reads = self.clone();
                let host = chunk.host.clone();
                tokio::spawn(async move {
                    reads
                        .client
                        .graphql(&host, query, variables)
                        .await
                        .map(|response| response.body)
                })
            })
            .collect();
        let mut out = Vec::with_capacity(handles.len());
        for handle in handles {
            out.push(handle.await.unwrap_or(Err(Error::Transport)));
        }
        out
    }

    /// The workspace's projects in `scope` with a GitHub remote.
    pub(super) async fn workspace(
        self: &Arc<Self>,
        db: &Arc<Database>,
        scope: &Scope<'_>,
    ) -> Result<Workspace, ()> {
        let listed = self.repositories(db, scope, None).await?;
        Ok(Workspace::of(listed, scope.host))
    }

    pub(super) async fn repositories(
        self: &Arc<Self>,
        db: &Arc<Database>,
        scope: &Scope<'_>,
        wanted: Option<&Repository>,
    ) -> Result<Vec<Listed>, ()> {
        let projects = projects(db).await?;
        let mut pending = projects
            .into_iter()
            .filter(|project| scope.covers(project))
            .collect::<Vec<_>>()
            .into_iter();
        let mut listed = Vec::new();
        let mut set = JoinSet::new();
        loop {
            while set.len() < CONCURRENCY
                && let Some(project) = pending.next()
            {
                let reads = self.clone();
                let wanted = wanted.cloned();
                set.spawn(async move {
                    let repository = reads
                        .repository_matching(&project.root, wanted.as_ref())
                        .await;
                    repository.map(|repository| Listed {
                        project,
                        repository,
                    })
                });
            }
            let Some(joined) = set.join_next().await else {
                break;
            };
            if let Ok(Some(found)) = joined {
                listed.push(found);
            }
        }
        Ok(listed)
    }
}

/// A project's title, for a read that names the project it routes through.
pub(super) async fn project_title(db: &Arc<Database>, project: &str) -> Option<String> {
    projects(db)
        .await
        .ok()?
        .into_iter()
        .find(|candidate| candidate.id == project)
        .map(|project| project.title)
}

pub(super) async fn projects(db: &Arc<Database>) -> Result<Vec<Project>, ()> {
    let db = db.clone();
    tokio::task::spawn_blocking(move || {
        db.read(|transaction| {
            let mut statement = transaction.prepare(
                "SELECT project_id, title, workspace_root FROM projection_projects \
                 WHERE deleted_at IS NULL",
            )?;
            let rows = statement.query_map([], |row| {
                Ok(Project {
                    id: row.get(0)?,
                    title: row.get(1)?,
                    root: row.get(2)?,
                })
            })?;
            rows.collect::<Result<Vec<_>, _>>()
        })
    })
    .await
    .map_err(|_| ())?
    .map_err(|_| ())
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    pub(in crate::source_control) fn listed(id: &str, title: &str, repo: &str) -> Listed {
        let (owner, name) = repo.split_once('/').unwrap();
        Listed {
            project: Project {
                id: id.to_owned(),
                title: title.to_owned(),
                root: format!("/work/{id}"),
            },
            repository: Repository {
                host: Host::parse("github.com").unwrap(),
                owner: owner.to_owned(),
                name: name.to_owned(),
            },
        }
    }

    #[test]
    fn projects_sharing_a_repository_list_it_once_under_the_first_by_title() {
        let workspace = Workspace::of(
            vec![
                listed("p2", "tern worktree", "terndotdev/tern"),
                listed("p1", "Tern", "TernDotDev/Tern"),
                listed("p3", "demo", "acme/demo"),
                listed("p4", "odd", "acme/demo is:closed"),
            ],
            None,
        );
        let host = Host::parse("github.com").unwrap();
        let ids: Vec<&str> = workspace.hosts[&host]
            .iter()
            .map(|listed| listed.project.id.as_str())
            .collect();
        assert_eq!(ids, ["p3", "p1"]);
        assert_eq!(workspace.projects[&host].len(), 4);
        assert_eq!(workspace.unsearchable.len(), 1);
    }

    /// A workspace on two hosts: github.com answers with a page that carries
    /// on, and a GitHub Enterprise host with no credential fails.
    #[test]
    fn one_failed_host_names_its_projects_and_the_other_hosts_rows_stay() {
        let mut corp = listed("p3", "Corp", "corp/app");
        corp.repository.host = Host::parse("ghe.corp.test").unwrap();
        let workspace = Workspace::of(
            vec![
                listed("p1", "Tern", "terndotdev/tern"),
                listed("p2", "Demo", "acme/demo"),
                corp,
                listed("p4", "Odd", "acme/demo is:closed"),
            ],
            None,
        );
        let chunks = workspace.chunks(None);
        assert_eq!(
            chunks.iter().map(|c| c.key.as_str()).collect::<Vec<_>>(),
            ["ghe.corp.test 0", "github.com 0"]
        );
        let corp_host = Host::parse("ghe.corp.test").unwrap();
        let page = json!({"data": {
            "viewer": {"login": "octocat"},
            "search": {
                "pageInfo": {"hasNextPage": true, "endCursor": "Y3Vyc29y"},
                "nodes": [
                    {"repository": {"nameWithOwner": "acme/demo"}, "number": 1},
                    {"repository": {"nameWithOwner": "TERNDOTDEV/tern"}, "number": 2},
                    {"repository": {"nameWithOwner": "elsewhere/repo"}, "number": 3},
                ],
            },
        }});
        let gathered = gather(
            &workspace,
            &chunks,
            vec![Err(Error::NotSignedIn(corp_host.clone())), Ok(page)],
            true,
            |node, chunk, viewer| {
                let listed = chunk.project_of(node["repository"]["nameWithOwner"].as_str()?)?;
                Some(json!({"project": listed.project.id, "viewer": viewer}))
            },
        );
        assert_eq!(
            gathered.entries,
            vec![
                json!({"project": "p2", "viewer": "octocat"}),
                json!({"project": "p1", "viewer": "octocat"}),
            ]
        );
        assert_eq!(
            gathered.viewers,
            json!({"github.com": "octocat"})
                .as_object()
                .cloned()
                .unwrap()
        );
        assert!(gathered.truncated);
        assert_eq!(gathered.next_cursors["github.com 0"], "Y3Vyc29y");
        let failed: Vec<&str> = gathered
            .errors
            .iter()
            .map(|error| error["projectId"].as_str().unwrap())
            .collect();
        assert_eq!(failed, ["p4", "p3"]);
        assert!(
            gathered.errors[1]["message"]
                .as_str()
                .unwrap()
                .contains("run gh auth login")
        );
        let summaries = workspace.summaries(&gathered.failures);
        let configured: Vec<(&str, bool)> = summaries
            .iter()
            .map(|s| (s["host"].as_str().unwrap(), s["configured"] == true))
            .collect();
        assert_eq!(configured, [("ghe.corp.test", false), ("github.com", true)]);

        // The next page reads only the chunk a cursor names, and names no
        // unsearchable project again.
        let cursors = BTreeMap::from([("github.com 0".to_owned(), "Y3Vyc29y".to_owned())]);
        let next = workspace.chunks(Some(&cursors));
        assert_eq!(next.len(), 1);
        let gathered = gather(&workspace, &next, vec![Ok(json!({}))], false, |_, _, _| {
            None
        });
        assert!(gathered.errors.is_empty());
        assert!(!gathered.truncated);
    }

    #[test]
    fn a_host_filter_keeps_only_that_hosts_repositories() {
        let workspace = Workspace::of(vec![listed("p1", "a", "a/b")], Some("ghe.corp.test"));
        assert!(workspace.hosts.is_empty());
        assert!(workspace.projects.is_empty());
    }

    #[test]
    fn a_scope_keeps_the_projects_named_and_drops_the_excluded() {
        let project = |id: &str| Project {
            id: id.to_owned(),
            title: id.to_owned(),
            root: String::new(),
        };
        let scope = Scope {
            projects: Some(HashSet::from(["p1", "p2"])),
            excluded: HashSet::from(["p2"]),
            ..Scope::default()
        };
        assert!(scope.covers(&project("p1")));
        assert!(!scope.covers(&project("p2")));
        assert!(!scope.covers(&project("p3")));
    }

    #[test]
    fn a_cursor_that_is_empty_or_too_long_refuses_the_payload() {
        assert_eq!(cursors(None), Some(None));
        assert!(cursors(Some(&json!({"github.com 0": "abc"}))).is_some_and(|c| c.is_some()));
        assert_eq!(cursors(Some(&json!({"github.com 0": ""}))), None);
        assert_eq!(cursors(Some(&json!({"k": "x".repeat(4097)}))), None);
        assert_eq!(cursors(Some(&json!(["x"]))), None);
    }
}
