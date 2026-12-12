//! Repository context and the remote half of a Git status, with the PR for
//! the local branch. The GitHub provider reuses the Git details Rust read.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tokio::process::Command;
use url::Url;

use tern_server_files::git::clear_repository_selectors;
use tern_server_projection::identity::remote::{
    is_ssh_remote_url, parse_git_remote_host, parse_git_remote_repository, recognize_remote,
};
use tern_server_projection::identity::{
    parse_configured_remote_urls, parse_remote_fetch_urls, pick_marked_remote,
};

use super::github::{Client, Error, Host};
use super::process::Process;

const STATUS_CAPACITY: usize = 128;
const GIT_TIMEOUT: Duration = Duration::from_secs(5);
const GIT_OUTPUT_LIMIT: usize = 512 * 1024;
pub(super) const PULL_REQUEST_FIELDS: &str = "number title url baseRefName headRefName headRefOid state \
    isDraft mergedAt closedAt updatedAt isCrossRepository headRepository { name nameWithOwner } \
    headRepositoryOwner { login }";

pub(super) struct Reads {
    pub(super) client: Client,
    git: Process,
    last_status: Mutex<HashMap<StatusKey, LastStatus>>,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(super) struct Repository {
    pub(super) host: Host,
    pub(super) owner: String,
    pub(super) name: String,
}

#[derive(Clone, Eq, Hash, PartialEq)]
struct StatusKey {
    cwd: String,
    branch: String,
    head: Repository,
    head_branch: String,
    target: Repository,
}

struct LastStatus {
    at: Instant,
    pr: Value,
}

pub(super) struct Remote {
    pub(super) name: String,
    url: String,
    pub(super) repository: Repository,
}

impl Remote {
    fn fetches(output: &str, config: &str) -> Vec<Self> {
        parse_remote_fetch_urls(output, &parse_configured_remote_urls(config))
            .into_iter()
            .filter_map(|(name, url)| {
                let repository = Repository::parse(&url)?;
                Some(Self {
                    name,
                    url,
                    repository,
                })
            })
            .collect()
    }

    fn marked<'a>(remotes: &'a [Self], marks: &str) -> Option<&'a Self> {
        let urls = remotes
            .iter()
            .map(|remote| (remote.name.clone(), remote.url.clone()))
            .collect::<Vec<_>>();
        let (name, _) = pick_marked_remote(&urls, marks)?;
        remotes.iter().find(|remote| remote.name == name)
    }
}

impl Reads {
    pub(super) fn new(client: Client) -> Self {
        Self {
            client,
            git: Process::default(),
            last_status: Mutex::default(),
        }
    }

    pub(super) async fn refine_provider(&self, provider: &Value, remote: &str) -> Option<Value> {
        let base = provider["baseUrl"].as_str()?;
        let base_url = Url::parse(base).ok()?;
        let host = forge_host(remote).or_else(|| Host::parse(base_url.host_str()?).ok())?;
        self.client.has_cli_credential(&host).await.then(|| {
            let base = if Host::parse(base_url.authority()).is_ok_and(|base| base == host) {
                base.to_owned()
            } else {
                format!("https://{host}")
            };
            json!({
                "kind": "github",
                "name": if host.as_str() == "github.com" { "GitHub" } else { "GitHub Self-Hosted" },
                "baseUrl": base,
            })
        })
    }

    pub(super) async fn refine_identity(&self, mut identity: Value) -> Value {
        if identity["rootPath"].is_string()
            && matches!(identity["provider"].as_str(), None | Some("unknown"))
            && let Some(remote) = identity["locator"]["remoteUrl"].as_str()
            && let Some(host) = forge_host(remote)
            && self.client.has_cli_credential(&host).await
        {
            identity["provider"] = json!("github");
        }
        identity
    }

    pub(super) async fn git(&self, cwd: &str, args: &[&str]) -> Option<String> {
        let mut command = Command::new("git");
        command.arg("-C").arg(cwd).args(args);
        clear_repository_selectors(command.as_std_mut());
        let output = self
            .git
            .read(command, GIT_TIMEOUT, GIT_OUTPUT_LIMIT)
            .await
            .ok()?;
        String::from_utf8(output).ok()
    }

    pub(super) async fn remotes(&self, cwd: &str) -> Vec<Remote> {
        let (remotes, config) = tokio::join!(
            self.git(cwd, &["remote", "-v"]),
            self.git(cwd, &["config", "--get-regexp", r"^remote\..*\.url$"]),
        );
        remotes.as_deref().map_or_else(Vec::new, |output| {
            Remote::fetches(output, config.as_deref().unwrap_or_default())
        })
    }

    pub(super) async fn target(&self, cwd: &str, remotes: &[Remote]) -> Option<Repository> {
        self.target_matching(cwd, remotes, None).await
    }

    async fn target_matching(
        &self,
        cwd: &str,
        remotes: &[Remote],
        wanted: Option<&Repository>,
    ) -> Option<Repository> {
        let (repository, known_github) = self.selected_remote(cwd, remotes, wanted).await?;
        (known_github || self.client.has_cli_credential(&repository.host).await)
            .then_some(repository)
    }

    async fn selected_remote(
        &self,
        cwd: &str,
        remotes: &[Remote],
        wanted: Option<&Repository>,
    ) -> Option<(Repository, bool)> {
        // gh's marked default wins, followed by upstream/github/origin.
        let preferred = remotes
            .iter()
            .find(|remote| remote.name == "origin")
            .or(remotes.first())?;
        let host = &preferred.repository.host;
        if wanted.is_some_and(|wanted| &wanted.host != host) {
            return None;
        }
        let marked = self
            .git(
                cwd,
                &["config", "--get-regexp", r"^remote\..*\.gh-resolved$"],
            )
            .await;
        let remote = marked
            .as_deref()
            .and_then(|marks| Remote::marked(remotes, marks))
            .filter(|remote| remote.repository.host == *host)
            .or_else(|| {
                ["upstream", "github", "origin"].iter().find_map(|name| {
                    remotes
                        .iter()
                        .find(|remote| &remote.name == name && remote.repository.host == *host)
                })
            })
            .unwrap_or(preferred);
        if wanted.is_some_and(|wanted| {
            !wanted.owner.eq_ignore_ascii_case(&remote.repository.owner)
                || !wanted.name.eq_ignore_ascii_case(&remote.repository.name)
        }) {
            return None;
        }
        Some((
            remote.repository.clone(),
            recognize_remote(&preferred.url) == Some("github"),
        ))
    }

    /// A writer must compare the full target before acquiring a credential,
    /// including when the configured remote is a self-hosted forge.
    pub(super) async fn issue_write_repository(&self, cwd: &str) -> Option<Repository> {
        let (selected, _) = self
            .selected_remote(cwd, &self.remotes(cwd).await, None)
            .await?;
        let name = format!("{}/{}", selected.owner, selected.name);
        Repository::named(selected.host, &name)
    }

    pub(super) async fn repository(&self, cwd: &str) -> Option<Repository> {
        self.repository_matching(cwd, None).await
    }

    pub(super) async fn repository_matching(
        &self,
        cwd: &str,
        wanted: Option<&Repository>,
    ) -> Option<Repository> {
        self.target_matching(cwd, &self.remotes(cwd).await, wanted)
            .await
    }

    async fn head(&self, cwd: &str, details: &Value) -> Option<StatusKey> {
        let branch = details["branch"].as_str()?;
        let remotes = self.remotes(cwd).await;
        let target = self.target(cwd, &remotes).await?;
        let upstream = details["upstreamRef"]
            .as_str()
            .map(|name| name.strip_prefix("refs/remotes/").unwrap_or(name));
        let tracked = upstream.and_then(|name| {
            remotes
                .iter()
                .filter_map(|remote| {
                    let ref_name = name.strip_prefix(&remote.name)?.strip_prefix('/')?;
                    Some((remote, ref_name))
                })
                .max_by_key(|(remote, _)| remote.name.len())
        });
        let published_ref = format!("refs/remotes/*/{branch}");
        let refs = if tracked.is_none()
            || tracked.is_some_and(|(remote, ref_name)| {
                ref_name != branch
                    && remote.name == "origin"
                    && (details["defaultBranch"].as_str() == Some(ref_name)
                        || (details["defaultBranch"].is_null()
                            && matches!(ref_name, "main" | "master")))
            }) {
            Some(
                self.git(
                    cwd,
                    &[
                        "for-each-ref",
                        "--format=%(refname)",
                        &published_ref,
                        "refs/remotes",
                    ],
                )
                .await?,
            )
        } else {
            None
        };
        let published = refs.as_deref().and_then(|output| {
            remotes
                .iter()
                .filter(|remote| {
                    let wanted = format!("refs/remotes/{}/{branch}", remote.name);
                    output.lines().any(|line| line == wanted)
                })
                .min_by_key(|remote| remote.name != "origin")
        });
        let (head, head_branch) = match (tracked, &refs, published) {
            (_, Some(_), Some(remote)) => (remote.repository.clone(), branch),
            (Some(_), Some(_), None) => return None,
            (Some((remote, ref_name)), None, _) => (remote.repository.clone(), ref_name),
            (None, Some(refs), None) if refs.is_empty() => (target.clone(), branch),
            _ => return None,
        };
        (head.host == target.host).then(|| StatusKey {
            cwd: cwd.to_owned(),
            branch: branch.to_owned(),
            head,
            head_branch: head_branch.to_owned(),
            target,
        })
    }

    pub(super) async fn remote_status(&self, cwd: &str, details: Value) -> Value {
        if details["isRepo"] != true {
            return Value::Null;
        }
        let mut pr = Value::Null;
        if details["hasPrimaryRemote"] == true
            && let Some(key) = self.head(cwd, &details).await
        {
            let started = Instant::now();
            let read = self.read_head(&key.target, &key.head_branch, false).await;
            let mut cache = self
                .last_status
                .lock()
                .unwrap_or_else(|err| err.into_inner());
            pr = match read {
                Ok(records) => {
                    let mut matches: Vec<_> = records
                        .iter()
                        .filter(|row| key.head.matches_pull_request_head(row))
                        .collect();
                    matches.sort_by_key(|row| {
                        (
                            row["state"] == "OPEN",
                            row["updatedAt"]
                                .as_str()
                                .and_then(|value| value.parse::<jiff::Timestamp>().ok()),
                        )
                    });
                    let found = matches
                        .pop()
                        .filter(|row| details["isDefaultBranch"] != true || row["state"] == "OPEN");
                    let pr = found.cloned().unwrap_or(Value::Null);
                    if cache
                        .get(&key)
                        .is_none_or(|previous| previous.at <= started)
                    {
                        if cache.len() >= STATUS_CAPACITY
                            && let Some(oldest) = cache
                                .iter()
                                .min_by_key(|(_, entry)| entry.at)
                                .map(|(key, _)| key)
                        {
                            let oldest = oldest.clone();
                            cache.remove(&oldest);
                        }
                        cache.insert(
                            key,
                            LastStatus {
                                at: started,
                                pr: pr.clone(),
                            },
                        );
                    }
                    pr
                }
                Err(_) => cache
                    .get(&key)
                    .map(|entry| entry.pr.clone())
                    .unwrap_or(Value::Null),
            };
        }
        let default = details["defaultBranch"].as_str();
        let landed_on_default = if pr["state"] == "MERGED"
            && pr["baseRefName"].as_str().is_some_and(|name| {
                default.map_or_else(|| matches!(name, "main" | "master"), |base| base == name)
            })
            && let Some(sha) = pr["headRefOid"].as_str()
        {
            self.git(cwd, &["rev-parse", "--verify", "HEAD"])
                .await
                .as_deref()
                .map(str::trim)
                == Some(sha)
        } else {
            false
        };
        json!({
            "hasUpstream": details["hasUpstream"],
            "aheadCount": if landed_on_default && details["hasUpstream"] != true { json!(0) } else { details["aheadCount"].clone() },
            "behindCount": details["behindCount"],
            "aheadOfDefaultCount": if landed_on_default { json!(0) } else { details["aheadOfDefaultCount"].clone() },
            "pr": status_pr(&pr),
        })
    }

    pub(super) async fn read_head(
        &self,
        repo: &Repository,
        branch: &str,
        open: bool,
    ) -> Result<Vec<Value>, Error> {
        let query = format!(
            "query PullRequestsByHead($owner:String!,$name:String!,$head:String!,$states:[PullRequestState!],$first:Int!){{\
             repository(owner:$owner name:$name){{pullRequests(headRefName:$head states:$states first:$first \
             orderBy:{{field:CREATED_AT direction:DESC}}){{nodes{{{PULL_REQUEST_FIELDS}}}}}}}}}"
        );
        let response = self
            .client
            .graphql(
                &repo.host,
                &query,
                json!({
                    "owner": repo.owner, "name": repo.name, "head": branch, "first": 100,
                    "states": open.then_some(["OPEN"]),
                }),
            )
            .await?;
        response.body["data"]["repository"]["pullRequests"]["nodes"]
            .as_array()
            .cloned()
            .ok_or(Error::NotFound)
    }
}

impl Repository {
    pub(super) fn matches_pull_request_head(&self, row: &Value) -> bool {
        let repo = format!("{}/{}", self.owner, self.name);
        row["headRepository"]["nameWithOwner"]
            .as_str()
            .is_some_and(|name| name.eq_ignore_ascii_case(&repo))
            || (row["headRepository"].is_null()
                && row["headRepositoryOwner"]["login"]
                    .as_str()
                    .is_some_and(|name| name.eq_ignore_ascii_case(&self.owner)))
    }

    pub(super) fn parse(remote: &str) -> Option<Self> {
        if !matches!(recognize_remote(remote), Some("github" | "unknown")) {
            return None;
        }
        let host = forge_host(remote)?;
        let parsed = parse_git_remote_repository(remote, false)?;
        let (owner, name) = parsed.path.split_once('/')?;
        if owner.is_empty() || name.is_empty() || name.contains('/') {
            return None;
        }
        Some(Self {
            host,
            owner: owner.to_owned(),
            name: name.to_owned(),
        })
    }
}

fn forge_host(remote: &str) -> Option<Host> {
    let parsed = parse_git_remote_host(remote)?;
    let hostname = &parsed.hostname;
    let host = if is_ssh_remote_url(remote)
        && (hostname == "ssh.github.com"
            || hostname.starts_with("github.com-")
                && hostname[11..]
                    .chars()
                    .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_'))
            || !hostname.contains('.') && hostname.contains("github"))
    {
        "github.com"
    } else {
        &parsed.host
    };
    Host::parse(host).ok()
}

fn status_pr(row: &Value) -> Value {
    let state = match row["state"].as_str() {
        Some("OPEN") => "open",
        Some("MERGED") => "merged",
        Some("CLOSED") => "closed",
        _ => return Value::Null,
    };
    let updated = row["updatedAt"]
        .as_str()
        .and_then(|value| value.parse::<jiff::Timestamp>().ok());
    let mut pr = json!({
        "number": row["number"], "title": row["title"], "url": row["url"],
        "baseRef": row["baseRefName"], "headRef": row["headRefName"],
        "state": state,
    });
    if row["isDraft"] == true {
        pr["isDraft"] = json!(true);
    }
    pr["updatedAt"] = json!(updated.map(|timestamp| format!("{timestamp:.3}")));
    pr
}

#[cfg(test)]
mod tests {
    use super::Remote;

    #[test]
    fn partial_clone_fetches_and_repository_markers_route_to_the_parent() {
        let remotes = Remote::fetches(
            concat!(
                "origin\thttps://github.com/alice/demo.git (fetch) [blob:none]\n",
                "origin\thttps://github.com/alice/demo.git (push)\n",
                "parent\thttps://github.com/acme/demo.git (fetch)\n",
            ),
            "",
        );
        assert_eq!(remotes.len(), 2);
        assert_eq!(remotes[0].repository.owner, "alice");
        let marked = Remote::marked(&remotes, "remote.origin.gh-resolved Acme/Demo\n").unwrap();
        assert_eq!(marked.name, "parent");
        assert_eq!(marked.repository.owner, "acme");
    }

    #[test]
    fn an_insteadof_proxy_keeps_the_configured_github_repository() {
        let remotes = Remote::fetches(
            "origin\thttps://proxy.example/acme/demo.git (fetch)\n",
            "remote.origin.url https://github.com/acme/demo.git\n",
        );
        assert_eq!(remotes[0].repository.host.as_str(), "github.com");
        assert_eq!(remotes[0].repository.owner, "acme");
        assert_eq!(remotes[0].repository.name, "demo");
    }
}
