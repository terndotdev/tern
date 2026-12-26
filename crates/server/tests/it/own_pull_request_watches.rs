//! What the pull request watches ask a GitHub of the test's own, sweep by sweep, and that a merge
//! wakes the thread once: a pull request nothing happened to costs the account no quota, a rate
//! limit stops the requests and keeps the watch, and a repository that does not answer as an issue
//! is still watched. No request leaves this computer.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hyper::StatusCode;
use hyper::header::{ETAG, HeaderValue, IF_NONE_MATCH};
use serde_json::{Value, json};
use tern_server::own::Own;
use tern_server_threads::threads::pull_request_watch::PullRequestWatches;
use tokio::sync::mpsc::UnboundedReceiver;

use crate::common::fake_provider::{self, Turn};
use crate::common::{
    TestResult, call, git, open, replay, repository, scratch_tools, start_own_with,
};
use crate::own_workflows::github::{Asked, REPOSITORY, Reply, json_reply, locked, loopback_with};

const THREAD: &str = "watcher";
const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";

/// The pull request 7 of `acme/demo`, on a GitHub Enterprise of the test's own.
struct Hub {
    /// How often it changed, which its entity tag names.
    changes: u64,
    state: &'static str,
    /// The state its one check is in.
    check: &'static str,
    issues: bool,
    limited: bool,
    /// What was asked since the test last looked.
    asked: Vec<String>,
}

impl Hub {
    fn reply(&mut self, asked: &Asked) -> Reply {
        let path = asked.path.replacen(REPOSITORY, "", 1);
        let name = match asked.body["query"].as_str() {
            Some(query) => {
                let query = query.trim_start_matches("query ");
                query.split('(').next().unwrap_or_default().to_owned()
            }
            None => path.clone(),
        };
        if path == "/issues/7" {
            return self.issue(asked);
        }
        self.asked.push(name.clone());
        if self.limited {
            let mut reply = json_reply(&json!({ "message": "API rate limit exceeded" }));
            *reply.status_mut() = StatusCode::FORBIDDEN;
            let reset = jiff::Timestamp::now().as_second() + 3_600;
            let headers = reply.headers_mut();
            headers.insert("x-ratelimit-remaining", HeaderValue::from_static("0"));
            headers.insert("x-ratelimit-reset", HeaderValue::from(reset));
            return reply;
        }
        match name.as_str() {
            "/actions/runs" => json_reply(&json!({ "workflow_runs": [] })),
            "/api/v3/user" => json_reply(&json!({ "login": "octo" })),
            _ => json_reply(&json!({ "data": {
                "viewer": { "login": "octo" },
                "repository": {
                    "pullRequest": self.pull(),
                    "pullRequests": { "nodes": [self.pull()], "pageInfo": { "hasNextPage": false } },
                },
            } })),
        }
    }

    /// The pull request as an issue, whose answer to the copy it still is costs no quota.
    fn issue(&mut self, asked: &Asked) -> Reply {
        let tag = format!("W/\"{}\"", self.changes);
        let mut reply = json_reply(&json!({ "number": 7 }));
        let (status, name) = if !self.issues {
            (StatusCode::GONE, "issue gone")
        } else if asked
            .headers
            .get(IF_NONE_MATCH)
            .is_some_and(|known| known == tag.as_str())
        {
            reply = Reply::default();
            (StatusCode::NOT_MODIFIED, "issue unchanged")
        } else {
            (StatusCode::OK, "issue")
        };
        *reply.status_mut() = status;
        if let Ok(tag) = HeaderValue::from_str(&tag) {
            reply.headers_mut().insert(ETAG, tag);
        }
        self.asked.push(name.to_owned());
        reply
    }

    fn pull(&self) -> Value {
        let merged = self.state == "MERGED";
        json!({
            "number": 7, "title": "Fix it", "url": "https://example.test/acme/demo/pull/7",
            "state": self.state, "mergeable": "MERGEABLE", "headRefOid": HEAD,
            "headRefName": "fix", "baseRefName": "main", "isCrossRepository": false,
            "headRepositoryOwner": { "login": "acme" }, "author": { "login": "octo" },
            "createdAt": "2026-12-26T00:00:00Z", "updatedAt": "2026-12-26T00:00:00Z",
            "mergeCommit": merged.then(|| json!({ "oid": "fedcba9876543210" })),
            "mergedBy": merged.then(|| json!({ "login": "octo" })),
            "comments": { "totalCount": 0, "nodes": [], "pageInfo": { "hasNextPage": false } },
            "reviews": { "totalCount": 0, "nodes": [], "pageInfo": { "hasNextPage": false } },
            "reviewThreads": { "totalCount": 0, "nodes": [], "pageInfo": { "hasNextPage": false } },
            "commits": { "nodes": [{ "commit": { "statusCheckRollup": { "contexts": {
                "checkRunCountsByState": [{ "state": self.check, "count": 1 }],
                "nodes": [{
                    "__typename": "CheckRun", "name": "test", "isRequired": true,
                    "status": if self.check == "SUCCESS" { "COMPLETED" } else { "IN_PROGRESS" },
                    "conclusion": (self.check == "SUCCESS").then_some("SUCCESS"),
                }],
                "pageInfo": { "hasNextPage": false },
            } } } }] },
        })
    }
}

/// A server with a thread that watches the pull request until it merges, and its sweeps.
struct Fixture {
    own: Arc<Own>,
    hub: Arc<Mutex<Hub>>,
    watches: Arc<PullRequestWatches>,
    turns: UnboundedReceiver<Turn>,
}

impl Fixture {
    /// Watches the pull request as `hub` has it, whose first read is the watch's baseline.
    async fn watching(base: &Path, hub: Hub) -> TestResult<Self> {
        let (own, address) = start_own_with(base, scratch_tools(base)).await?;
        let turns = fake_provider::controlled(&own);
        let hub = Arc::new(Mutex::new(hub));
        let answers = hub.clone();
        let (host, github) = loopback_with(move |asked| locked(&answers).reply(asked)).await?;
        own.source_control.enable_github(github);
        let root = base.join("p-main");
        repository(&root)?;
        let origin = format!("https://{host}/acme/demo.git");
        git(&root, &["remote", "add", "origin", &origin])?;
        let mut socket = open(&address).await?;
        let mut thread = replay::create_thread(THREAD, "default");
        thread["modelSelection"] = fake_provider::selection();
        for (method, input) in [
            (
                "projects.mutate",
                json!({
                    "type": "project.create", "commandId": "create", "projectId": "p-main",
                    "title": "Demo", "workspaceRoot": root,
                }),
            ),
            ("orchestration.dispatchCommand", thread),
            (
                "orchestration.dispatchCommand",
                json!({
                    "type": "thread.pull-request.watch", "commandId": "watch", "threadId": THREAD,
                    "host": host, "repository": "acme/demo", "number": 7, "watching": true,
                    "until": "merged",
                    "link": { "url": format!("https://{host}/acme/demo/pull/7"), "source": "agent" },
                }),
            ),
        ] {
            let exit = call(&mut socket, 1, method, &input).await?;
            assert_eq!(exit["_tag"], "Success", "{input}: {exit}");
        }
        let watches = PullRequestWatches::start(own.threads.clone(), own.source_control.clone());
        Ok(Self {
            own,
            hub,
            watches,
            turns,
        })
    }

    /// Sweeps once and returns what that asked GitHub, in the order of its names.
    async fn sweep(&self) -> Vec<String> {
        self.watches.sweep().await;
        let mut asked = std::mem::take(&mut locked(&self.hub).asked);
        asked.sort();
        asked
    }

    /// Sweeps until one asks `last` alone, which takes the baseline and the first entity tag.
    async fn sweep_until(&self, last: &str) -> TestResult {
        for _ in 0..5 {
            if self.sweep().await == [last] {
                return Ok(());
            }
        }
        Err(format!("no sweep asked {last} alone").into())
    }

    fn link(&self) -> TestResult<Value> {
        let thread: String = self.own.db.read(|tx| {
            tx.query_row(
                "SELECT payload_json FROM orchestration_v2_projection_threads WHERE thread_id = ?1",
                [THREAD],
                |row| row.get(0),
            )
        })?;
        let thread: Value = serde_json::from_str(&thread)?;
        Ok(thread["pullRequests"][0].clone())
    }
}

fn open_pull(check: &'static str) -> Hub {
    Hub {
        changes: 1,
        state: "OPEN",
        check,
        issues: true,
        limited: false,
        asked: Vec::new(),
    }
}

const FINGERPRINT: &str = "PullRequestWatchFingerprint";
const DETAIL: &str = "PullRequestCore";

#[tokio::test(flavor = "multi_thread")]
async fn a_merge_wakes_the_thread_at_the_next_sweep_and_quiet_sweeps_cost_no_quota() -> TestResult {
    let base = tempfile::tempdir()?;
    let mut fixture = Fixture::watching(base.path(), open_pull("SUCCESS")).await?;
    let baseline = fixture.sweep().await;
    assert!(baseline.iter().any(|name| name == DETAIL), "{baseline:?}");
    assert_eq!(fixture.link()?["watch"]["checksPending"], false);
    // The first entity tag comes with a fingerprint, and after it only what costs nothing.
    fixture.sweep_until("issue unchanged").await?;
    for _ in 0..3 {
        assert_eq!(fixture.sweep().await, ["issue unchanged"]);
    }
    // Something that is no news, such as a label: looked at now and once more, and no wake.
    locked(&fixture.hub).changes += 1;
    assert_eq!(fixture.sweep().await, [FINGERPRINT, "issue"]);
    assert_eq!(fixture.sweep().await, [FINGERPRINT]);
    assert_eq!(fixture.sweep().await, ["issue unchanged"]);
    assert!(fixture.turns.try_recv().is_err());

    {
        let mut hub = locked(&fixture.hub);
        hub.state = "MERGED";
        hub.changes += 1;
    }
    let asked = fixture.sweep().await;
    for name in [FINGERPRINT, "issue", DETAIL] {
        assert!(asked.iter().any(|asked| asked == name), "{name}: {asked:?}");
    }
    let wake = tokio::time::timeout(Duration::from_secs(30), fixture.turns.recv())
        .await?
        .ok_or("the provider stopped")?;
    let text = wake.input.to_string();
    assert!(
        text.contains("was merged into main by octo as fedcba9"),
        "{text}"
    );
    assert!(fixture.link()?["watch"].is_null());
    // Its watch ended, so nothing is asked of it anymore and nothing tells the thread again.
    assert_eq!(fixture.sweep().await, Vec::<String>::new());
    wake.finish("completed").await?;
    assert!(fixture.turns.try_recv().is_err());
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rate_limit_stops_every_request_and_keeps_the_watch() -> TestResult {
    let base = tempfile::tempdir()?;
    let fixture = Fixture::watching(base.path(), open_pull("SUCCESS")).await?;
    fixture.sweep_until("issue unchanged").await?;
    {
        let mut hub = locked(&fixture.hub);
        hub.limited = true;
        hub.changes += 1;
    }
    assert_eq!(fixture.sweep().await, [FINGERPRINT, "issue"]);
    for _ in 0..3 {
        assert_eq!(fixture.sweep().await, Vec::<String>::new());
    }
    assert!(fixture.link()?["watch"].is_object());
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_repository_without_issues_is_watched_by_its_fingerprint_alone() -> TestResult {
    let base = tempfile::tempdir()?;
    let hub = Hub {
        issues: false,
        ..open_pull("SUCCESS")
    };
    let fixture = Fixture::watching(base.path(), hub).await?;
    fixture.sweep_until("issue gone").await?;
    // It is asked once, and its fingerprint waits for its turn.
    assert_eq!(fixture.sweep().await, Vec::<String>::new());
    assert!(fixture.link()?["watch"].is_object());
    Ok(())
}
