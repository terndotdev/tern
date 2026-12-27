//! Runs that publish a pull request, over the connection: what a person sees before they confirm
//! it, what reaches the remote and a GitHub of the test's own once they or their settings did, and
//! that its checks are waited for across a restart. The remote is a folder, and no request leaves
//! this computer.

use std::path::PathBuf;
use std::sync::Mutex;

use hyper::Method;
use tern_protocol::workflow::{WorkflowDefinitionDetail, WorkflowQuestion, WorkflowWait};
use tern_server::own::source_control::github::Client as GitHub;
use tern_server_scheduled::workflows::definitions::PUBLISHING;

use super::github::{Asked, REPOSITORY, locked, loopback, restarted};
use super::*;
use crate::common::{git, repository, said};

/// The repository `acme/demo` on a GitHub Enterprise of the test's own.
struct Hub {
    /// The folder that is pushed to.
    remote: PathBuf,
    /// The writes GitHub took, with their paths.
    wrote: Mutex<Vec<(String, Value)>>,
    /// The conclusion of the pull request's required check, once it has one.
    check: Mutex<Option<&'static str>>,
    /// Whether someone said that the pull request is no draft any more, if it was one.
    ready: Mutex<bool>,
}

impl Hub {
    fn about(&self, asked: &Asked) -> Option<Value> {
        let path = asked.path.replacen(REPOSITORY, "", 1);
        Some(match (&asked.method, path.as_str()) {
            (&Method::GET, "") => json!({ "default_branch": "main" }),
            (&Method::GET, "/actions/runs") => json!({ "workflow_runs": [] }),
            (&Method::POST, "/api/graphql") => {
                json!({ "data": { "repository": self.queried(&asked.body)? } })
            }
            (&Method::POST, "/pulls") | (&Method::PATCH, "/pulls/7") => {
                locked(&self.wrote).push((path, asked.body.clone()));
                json!({
                    "number": 7, "html_url": "https://example.test/acme/demo/pull/7",
                    "updated_at": jiff::Timestamp::now(),
                })
            }
            _ => return None,
        })
    }

    fn queried(&self, body: &Value) -> Option<Value> {
        let query = body["query"].as_str()?.strip_prefix("query ")?;
        Some(match query.split('(').next()? {
            "PullRequestBase" => {
                let is_there = body["variables"]["branch"] == "refs/heads/main";
                json!({ "ref": is_there.then(|| json!({ "name": "main" })) })
            }
            "PullRequestsByHead" | "PullRequestHeads" => {
                let open = Vec::from_iter(self.pull());
                json!({ "pullRequests": { "nodes": open, "pageInfo": { "hasNextPage": false } } })
            }
            "PullRequestCore" => json!({ "pullRequest": self.pull() }),
            _ => return None,
        })
    }

    /// The pull request as GitHub's GraphQL API has it, once it was opened.
    fn pull(&self) -> Option<Value> {
        let opened = locked(&self.wrote).first()?.1.clone();
        let branch = opened["head"].as_str()?;
        let conclusion = *locked(&self.check);
        let status = conclusion.map_or("IN_PROGRESS", |_| "COMPLETED");
        let check = json!({
            "__typename": "CheckRun", "name": "test", "status": status, "conclusion": conclusion,
            "isRequired": true, "detailsUrl": "https://example.test/checks/1",
        });
        let contexts = json!({ "nodes": [check], "pageInfo": { "hasNextPage": false } });
        Some(json!({
            "number": 7, "url": "https://example.test/acme/demo/pull/7", "state": "OPEN",
            "title": opened["title"], "baseRefName": opened["base"], "headRefName": branch,
            "headRefOid": self.has(branch).ok(), "isCrossRepository": false,
            "isDraft": opened["draft"] == true && !*locked(&self.ready),
            "headRepository": { "nameWithOwner": "acme/demo" },
            "headRepositoryOwner": { "login": "acme" },
            "commits": { "nodes": [{ "commit": { "statusCheckRollup": { "contexts": contexts } } }] },
        }))
    }

    /// The commit the remote has at `name`.
    fn has(&self, name: &str) -> TestResult<String> {
        self.said(&["rev-parse", "--verify", name])
    }

    fn said(&self, args: &[&str]) -> TestResult<String> {
        let remote = self.remote.to_str().ok_or("the path is not UTF-8")?;
        said(&self.remote, &[&["--git-dir", remote], args].concat())
    }
}

/// A server whose project `p` is a clone of the repository a fake GitHub has.
async fn cloned(root: &Path) -> TestResult<(Server, Arc<Hub>, GitHub)> {
    let hub = Arc::new(Hub {
        remote: root.join("원격 저장소.git"),
        wrote: Mutex::default(),
        check: Mutex::default(),
        ready: Mutex::default(),
    });
    let answers = hub.clone();
    let (host, github) = loopback(move |asked| answers.about(asked)).await?;
    let project = root.join("p");
    repository(&project)?;
    // The commit tern makes is the user's, whom not every computer that runs this has told Git.
    git(&project, &["config", "user.name", "tern"])?;
    git(&project, &["config", "user.email", "tern@example.invalid"])?;
    std::fs::write(project.join("app.txt"), "It crashes.\n")?;
    git(&project, &["add", "."])?;
    git(&project, &["commit", "-q", "-m", "first"])?;
    let remote = hub.remote.to_str().ok_or("the path is not UTF-8")?;
    git(&project, &["init", "-q", "--bare", remote])?;
    // It is GitHub's by its address, and what is pushed there goes to the folder.
    let address = format!("https://{host}/acme/demo.git");
    git(&project, &["remote", "add", "origin", &address])?;
    let pushes = format!("url.{remote}.pushInsteadOf");
    git(&project, &["config", &pushes, &address])?;
    git(&project, &["push", "-q", "origin", "main"])?;
    let server = Server::start(root, templates(), true).await?;
    server.own.source_control.enable_github(github.clone());
    Ok((server, hub, github))
}

/// Saves tern's own example of a workflow that publishes, once `change` was made to it, and
/// approves that.
async fn approved(
    desk: &mut Socket,
    change: impl FnOnce(&mut Value),
) -> TestResult<WorkflowDefinitionDetail> {
    let mut content: Value = serde_json::from_str(PUBLISHING)?;
    change(&mut content);
    let draft = json!({ "content": content });
    let saved = call(desk, 1, "workflows.saveDraft", &draft).await?;
    let saved: WorkflowDefinitionDetail = success(&saved)?;
    let approve = json!({ "name": "build-and-publish", "hash": saved.definition.hash });
    let exit = call(desk, 2, "workflows.approveDefinition", &approve).await?;
    success::<WorkflowDefinitionDetail>(&exit)?;
    Ok(saved)
}

fn input() -> Value {
    json!({ "project": "p", "brief": "Fix the crash.", "builder": fake_provider::selection() })
}

/// Follows the runs on stream `id` until one asks, and returns what it asks.
async fn asked(desk: &mut Socket, id: u64) -> TestResult<WorkflowQuestion> {
    let mut seen = Streamed::default();
    start_stream(desk, id, "workflows.subscribe", &json!({})).await?;
    let asks = |now: &WorkflowRunsSnapshot| !now.questions.is_empty();
    let mut now: WorkflowRunsSnapshot = follow(desk, id, &mut seen, asks).await?;
    Ok(now.questions.remove(0))
}

/// Follows the run on stream `id` until it is as `wanted`.
async fn run_is(
    desk: &mut Socket,
    id: u64,
    run: &str,
    wanted: impl Fn(&WorkflowRunDetail) -> bool,
) -> TestResult<WorkflowRunDetail> {
    let mut seen = Streamed::default();
    start_stream(desk, id, "workflows.subscribeRun", &json!({ "runId": run })).await?;
    follow(desk, id, &mut seen, wanted).await
}

fn answer_to(question: &WorkflowQuestion, choice: &str) -> Value {
    json!({
        "runId": question.run_id, "name": question.name, "questionId": question.question_id,
        "choice": choice,
    })
}

/// Has the agent of a new run fix the crash, and returns the run and the folder of its worktree.
async fn fixed(
    server: &mut Server,
    desk: &mut Socket,
    workflow: &str,
) -> TestResult<(String, PathBuf)> {
    let begin = start(workflow, "k", input());
    let made: WorkflowStartResult = success(&call(desk, 3, "workflows.start", &begin).await?)?;
    let run = made.run_id.as_str().to_owned();
    let turn = server.turn().await?;
    let worktrees = server.own.workflows.store().worktrees(&run)?;
    let folder = PathBuf::from(&worktrees.first().ok_or("no worktree")?.path);
    std::fs::write(folder.join("app.txt"), "It works.\n")?;
    let words = json!({ "title": "Fix the crash", "description": "It `crashed` on start." });
    turn.answer(&format!("Fixed.\n\n```json\n{words}\n```"))
        .await?;
    Ok((run, folder))
}

/// The same, with the question the run then comes to.
async fn built(
    server: &mut Server,
    desk: &mut Socket,
    workflow: &str,
) -> TestResult<(String, WorkflowQuestion, PathBuf)> {
    let (run, folder) = fixed(server, desk, workflow).await?;
    let question = asked(desk, 4).await?;
    Ok((run, question, folder))
}

/// Has what the first step of `content` opened be updated by a step `update`.
fn updated(content: &mut Value) {
    content["steps"][2]["next"] = json!("again");
    let steps = content["steps"].as_array_mut();
    steps.into_iter().for_each(|steps| {
        steps.truncate(3);
        steps.extend([
            json!({
                "id": "again", "do": "worktree-changes", "with": { "step": "build" },
                "next": "update",
            }),
            json!({
                "id": "update", "do": "pull-request.create",
                "with": { "changes": "again", "title": "Fix the crash on start" },
            }),
        ]);
    });
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pull_request_is_published_as_a_person_confirmed_it() -> TestResult {
    let root = tempfile::tempdir()?;
    let (mut server, hub, _) = cloned(root.path()).await?;
    let (mut desk, _) = server.client("Desk", &[READ, OPERATE]).await?;

    // Before anyone approves it, the plan says which steps publish, and that a question comes
    // before each.
    let saved = approved(&mut desk, updated).await?;
    let shown = saved.draft.ok_or("no draft")?;
    let publishes = |step: &&WorkflowPlanStep| {
        let access = step.access.as_ref();
        access.is_some_and(|access| access.publishes)
    };
    let names = shown.plan.steps.iter().filter(publishes);
    let names: Vec<_> = names.map(|step| step.name.as_str()).collect();
    assert_eq!(names, ["open", "update"]);
    for name in names {
        let confirm = format!("{name}/confirm");
        let mut steps = shown.plan.steps.iter();
        let confirm = steps.find(|step| step.name == confirm);
        assert_eq!(confirm.map(|step| step.kind), Some(WorkflowStepKind::Ask));
    }

    let workflow = &saved.definition.workflow;
    let (run, question, folder) = built(&mut server, &mut desk, workflow).await?;
    assert!(
        question.title.starts_with("Open a pull request in ")
            && question.title.ends_with("/acme/demo?"),
        "{}",
        question.title
    );
    let text = question.text.as_deref().unwrap_or_default();
    for shown in ["Fix the crash", "It `crashed` on start.", "main"] {
        assert!(text.contains(shown), "{shown}: {text}");
    }
    let branch = said(&folder, &["branch", "--show-current"])?;
    let nothing_went_out = || {
        assert!(locked(&hub.wrote).is_empty());
        assert!(hub.has(&branch).is_err());
    };
    nothing_went_out();

    // What is confirmed is what was shown, and not what is there by now.
    let publish = answer_to(&question, "publish-pull-request");
    std::fs::write(folder.join("late.txt"), "nobody saw this\n")?;
    let refused = failure(&call(&mut desk, 5, "workflows.answer", &publish).await?)?;
    assert!(
        refused.message.contains("files in it were changed"),
        "{}",
        refused.message
    );
    nothing_went_out();
    std::fs::remove_file(folder.join("late.txt"))?;
    success::<WorkflowDecision>(&call(&mut desk, 6, "workflows.answer", &publish).await?)?;
    let question = asked(&mut desk, 7).await?;
    let request = json!({
        "base": "main", "head": branch, "title": "Fix the crash",
        "body": "It `crashed` on start.", "maintainer_can_modify": true,
    });
    assert_eq!(*locked(&hub.wrote), [("/pulls".to_owned(), request)]);
    let fixed = format!("{branch}:app.txt");
    assert_eq!(hub.said(&["show", &fixed])?, "It works.");
    let since = format!("main..{branch}");
    let log = ["log", "--format=%s", &since];
    assert_eq!(hub.said(&log)?, "Fix the crash");

    // The pull request that is there now is updated, once that was confirmed too.
    assert!(
        question.title.starts_with("Update the pull request #7 in "),
        "{}",
        question.title
    );
    let text = question.text.as_deref().unwrap_or_default();
    assert!(text.contains("The description stays as it is"), "{text}");
    assert_eq!(locked(&hub.wrote).len(), 1);
    let publish = answer_to(&question, "publish-pull-request");
    success::<WorkflowDecision>(&call(&mut desk, 8, "workflows.answer", &publish).await?)?;
    let ended = |now: &WorkflowRunDetail| now.run.status.has_ended();
    let last = run_is(&mut desk, 9, &run, ended).await?;
    assert_eq!(last.run.status, WorkflowRunStatus::Completed);
    let request = json!({ "title": "Fix the crash on start" });
    let updated = locked(&hub.wrote).last().cloned();
    assert_eq!(updated, Some(("/pulls/7".to_owned(), request)));
    assert_eq!(hub.said(&log)?, "Fix the crash");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_goes_out_that_nobody_confirmed() -> TestResult {
    let root = tempfile::tempdir()?;
    let (mut server, hub, _) = cloned(root.path()).await?;
    let (mut desk, _) = server.client("Desk", &[READ, OPERATE]).await?;
    // It allows for every start there is, and only a person starts it all the same.
    let saved = approved(&mut desk, |content| {
        content["on"] = json!([
            { "type": "manual" }, { "type": "schedule" }, { "type": "github", "input": "brief" },
        ]);
    });
    let saved = saved.await?;
    let workflow = &saved.definition.workflow;
    let trigger = |github: Value| {
        json!({
            "triggerId": "t", "workflow": workflow, "version": 1, "input": input(),
            "title": "Nightly", "schedule": { "type": "interval", "everyMs": 3_600_000 },
            "github": github, "enabled": true,
        })
    };
    let labelled = json!({ "events": ["issues.opened"], "labels": ["agent"] });
    for (id, github) in [(10, Value::Null), (11, labelled)] {
        let mut trigger = trigger(github.clone());
        if github.is_object() {
            trigger["input"]
                .as_object_mut()
                .ok_or("no input")?
                .remove("brief");
        }
        let exit = call(&mut desk, id, "workflows.saveTrigger", &trigger).await?;
        let refused = failure(&exit)?;
        assert_eq!(refused.reason, WorkflowErrorReason::Invalid);
        assert!(refused.message.contains("publishes"), "{}", refused.message);
    }

    let (run, question, folder) = built(&mut server, &mut desk, workflow).await?;
    let leave = answer_to(&question, "leave-unpublished");
    success::<WorkflowDecision>(&call(&mut desk, 5, "workflows.answer", &leave).await?)?;
    let ended = |now: &WorkflowRunDetail| now.run.status.has_ended();
    let last = run_is(&mut desk, 6, &run, ended).await?;
    assert_eq!(last.run.status, WorkflowRunStatus::Stopped);
    assert!(last.steps.iter().all(|step| step.name != "open"));
    assert!(locked(&hub.wrote).is_empty());
    assert_eq!(hub.said(&["branch", "--format=%(refname:short)"])?, "main");
    // The work is still in its worktree.
    let left = std::fs::read_to_string(folder.join("app.txt"))?;
    assert_eq!(left, "It works.\n");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn drafts_go_out_unasked_once_the_user_lets_them_and_nothing_else_does() -> TestResult {
    let root = tempfile::tempdir()?;
    let (mut server, hub, _) = cloned(root.path()).await?;
    let (mut desk, _) = server.client("Desk", &[READ, OPERATE]).await?;
    let allow = json!({ "patch": { "workflowAutonomy": { "confirmPublishing": "exceptDrafts" } } });
    // Whoever may start workflows and approve them may not have them publish by themselves.
    let refused = call(&mut desk, 20, "server.updateSettings", &allow).await?;
    let lacked = &refused["cause"][0]["error"]["requiredPermission"];
    assert_eq!(lacked, "settings:write", "{refused}");
    let owner = ["settings:write", "access:write"];
    let (mut owner, _) = server.client("Owner", &owner).await?;
    let changed = call(&mut owner, 1, "server.updateSettings", &allow).await?;
    let now = &changed["value"]["workflowAutonomy"];
    assert_eq!(now["confirmPublishing"], "exceptDrafts", "{changed}");

    // The first one is opened as a draft, and by the second it is one no longer.
    let saved = approved(&mut desk, |content| {
        updated(content);
        content["steps"][2]["with"]["draft"] = json!(true);
        let check = json!({ "id": "check", "ask": {
            "title": "Ready?", "choices": [{ "value": "yes", "next": "again" }],
        } });
        content["steps"][2]["next"] = json!("check");
        content["steps"]
            .as_array_mut()
            .into_iter()
            .for_each(|steps| steps.push(check.clone()));
    });
    let saved = saved.await?;
    let (run, folder) = fixed(&mut server, &mut desk, &saved.definition.workflow).await?;
    let question = asked(&mut desk, 5).await?;
    assert_eq!(question.title, "Ready?");
    let branch = said(&folder, &["branch", "--show-current"])?;
    let request = json!({
        "base": "main", "head": branch, "title": "Fix the crash",
        "body": "It `crashed` on start.", "maintainer_can_modify": true, "draft": true,
    });
    assert_eq!(*locked(&hub.wrote), [("/pulls".to_owned(), request)]);
    let changed = format!("{branch}:app.txt");
    assert_eq!(hub.said(&["show", &changed])?, "It works.");

    *locked(&hub.ready) = true;
    let yes = answer_to(&question, "yes");
    success::<WorkflowDecision>(&call(&mut desk, 6, "workflows.answer", &yes).await?)?;
    let asks = asked(&mut desk, 7).await?;
    assert!(
        asks.title.starts_with("Update the pull request #7 in "),
        "{}",
        asks.title
    );
    assert_eq!(locked(&hub.wrote).len(), 1);

    // Everyone who follows the run reads that no person confirmed the first one.
    let all = |now: &WorkflowRunDetail| now.steps.iter().any(|step| step.name == "update/confirm");
    let detail = run_is(&mut desk, 8, &run, all).await?;
    let decided = |name: &str| {
        let mut steps = detail.steps.iter();
        steps.find(|step| step.name == name)?.decision.as_ref()
    };
    let first = decided("open/confirm").ok_or("no decision")?;
    assert!(first.automatic && first.by.is_none(), "{first:?}");
    let second = decided("check").ok_or("no decision")?;
    assert!(!second.automatic && second.by.is_some(), "{second:?}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pull_request_someone_opened_since_the_question_is_left_alone() -> TestResult {
    let root = tempfile::tempdir()?;
    let (mut server, hub, _) = cloned(root.path()).await?;
    let (mut desk, _) = server.client("Desk", &[READ, OPERATE]).await?;
    let saved = approved(&mut desk, |_| ()).await?;
    let workflow = &saved.definition.workflow;
    let (run, question, folder) = built(&mut server, &mut desk, workflow).await?;
    let branch = said(&folder, &["branch", "--show-current"])?;
    let theirs = json!({ "base": "main", "head": branch, "title": "Mine" });
    locked(&hub.wrote).push(("/pulls".to_owned(), theirs));
    let publish = answer_to(&question, "publish-pull-request");
    success::<WorkflowDecision>(&call(&mut desk, 5, "workflows.answer", &publish).await?)?;
    let paused = |now: &WorkflowRunDetail| now.run.status == WorkflowRunStatus::Paused;
    let paused = run_is(&mut desk, 6, &run, paused).await?;
    let why = paused.run.detail.unwrap_or_default();
    assert!(why.contains("someone opened the pull request #7"), "{why}");
    assert_eq!(locked(&hub.wrote).len(), 1);
    assert!(hub.has(&branch).is_err());
    Ok(())
}

/// Looks at the waits as if the time to do so had come.
async fn look(server: &Server) -> TestResult {
    server.own.db.write(|transaction| {
        transaction.execute(
            "UPDATE workflow_waits \
             SET watch_json = json_set(watch_json, '$.next', '2026-12-01T00:00:00Z')",
            [],
        )
    })?;
    Ok(server.own.workflows.look_at_waits().await?)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_waits_for_the_checks_of_its_pull_request_across_a_restart() -> TestResult {
    let root = tempfile::tempdir()?;
    let (mut server, hub, github) = cloned(root.path()).await?;
    let (mut desk, _) = server.client("Desk", &[READ, OPERATE]).await?;
    let saved = approved(&mut desk, |_| ()).await?;
    let workflow = &saved.definition.workflow;
    let (run, question, folder) = built(&mut server, &mut desk, workflow).await?;
    let publish = answer_to(&question, "publish-pull-request");
    success::<WorkflowDecision>(&call(&mut desk, 5, "workflows.answer", &publish).await?)?;
    let waits = |now: &WorkflowRunDetail| now.run.waits_on == Some(WorkflowWait::Signal);
    run_is(&mut desk, 6, &run, waits).await?;

    // The checks run, one of them fails, and the server stops before that was seen twice.
    look(&server).await?;
    *locked(&hub.check) = Some("FAILURE");
    look(&server).await?;
    server.own.workflows.set_enabled(false);
    let mut server = restarted(&server, &root.path().join("again")).await?;
    server.own.source_control.enable_github(github);
    let (mut desk, _) = server.client("Desk", &[READ, OPERATE]).await?;
    run_is(&mut desk, 1, &run, waits).await?;
    look(&server).await?;
    let turn = server.turn().await?;
    let prompt = turn.input["message"].to_string();
    assert!(
        prompt.contains("1 of the required checks failed") && prompt.contains("- test"),
        "{prompt}"
    );
    look(&server).await?;

    // What the agent fixed goes into the same pull request, once that was confirmed too.
    std::fs::write(folder.join("app.txt"), "It works, and is tested.\n")?;
    turn.answer("Fixed the test.").await?;
    let question = asked(&mut desk, 2).await?;
    assert!(
        question.title.starts_with("Update the pull request #7 in "),
        "{}",
        question.title
    );
    assert_eq!(locked(&hub.wrote).len(), 1);
    let publish = answer_to(&question, "publish-pull-request");
    success::<WorkflowDecision>(&call(&mut desk, 3, "workflows.answer", &publish).await?)?;
    let ended = |now: &WorkflowRunDetail| now.run.status.has_ended();
    let last = run_is(&mut desk, 4, &run, ended).await?;
    assert_eq!(last.run.status, WorkflowRunStatus::Completed);
    let wrote: Vec<_> = locked(&hub.wrote)
        .iter()
        .map(|(path, _)| path.clone())
        .collect();
    assert_eq!(wrote, ["/pulls", "/pulls/7"]);
    let branch = said(&folder, &["branch", "--show-current"])?;
    let fixed = format!("{branch}:app.txt");
    assert_eq!(hub.said(&["show", &fixed])?, "It works, and is tested.");
    let since = format!("main..{branch}");
    let log = ["log", "--format=%s", &since];
    assert_eq!(hub.said(&log)?, "Fix the crash\nFix the crash");
    Ok(())
}
