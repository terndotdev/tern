//! Runs that issues and pull requests on GitHub start, through the engine: once each, for what a
//! person approved, whatever restarts come between. Whom the server trusts, and what a label does,
//! is tested where that is decided (`tern_server_workflow_model::github`).

use std::sync::atomic::AtomicBool;

use tern_server_workflow_model::github::{
    Boxed, Event, Filter, GitHub, History, Item, Unread, Updated,
};

use super::definitions_tests::{an_agent, model};
use super::parallel_tests::done;
use super::question_tests::person;
use super::triggers_tests::{HOUR, MINUTE, every};
use super::*;
use crate::workflows::Subject;
use crate::workflows::definitions::format;
use crate::workflows::triggers::{Configuration, SkipReason, Trigger, TriggerError};

const WORKFLOW: &str = "custom/triage";

/// A definition whose agent reads the issue that started its run.
fn triage() -> Value {
    json!({
        "format": 1, "name": "triage",
        "on": [{ "type": "github", "input": "item" }],
        "inputs": [
            { "name": "project", "type": "project" },
            { "name": "item", "type": "text", "maxLength": 60 },
        ],
        "roles": [{ "name": "reader", "agent": model("maker") }],
        "start": "read",
        "steps": [{ "id": "read", "agent": {
            "role": "reader", "access": "approval-required", "prompt": "Triage the issue.",
            "quotes": [{ "tag": "issue", "from": { "input": "item" } }],
        } }],
    })
}

/// The repository `acme/demo` of the project `p`, which `owner` alone can write to.
#[derive(Default)]
struct Hub {
    /// Whether the project has another repository now.
    moved: AtomicBool,
    items: Mutex<Vec<Item>>,
    fails: Mutex<Option<Unread>>,
    asked: AtomicUsize,
}

impl Hub {
    /// `author` opens an issue.
    fn opens(&self, number: u64, author: &str, at: Timestamp) {
        self.items.lock().unwrap().push(Item {
            number,
            pull_request: false,
            title: format!("Item {number}"),
            body: "It crashes when I open the settings.".to_owned(),
            author: Some(author.to_owned()),
            labels: Vec::new(),
            created_at: at,
            updated_at: at,
        });
    }

    /// Something happens to the issue, such as a comment.
    fn updates(&self, number: u64, at: Timestamp) {
        let mut items = self.items.lock().unwrap();
        let found = items.iter_mut().find(|item| item.number == number);
        found.unwrap().updated_at = at;
        items.sort_by_key(|item| item.updated_at);
    }

    fn answer<T: Send + 'static>(&self, answer: T) -> Boxed<'_, Result<T, Unread>> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        let fails = self.fails.lock().unwrap().clone();
        Box::pin(async move { fails.map_or(Ok(answer), Err) })
    }
}

impl GitHub for Hub {
    fn repository<'a>(&'a self, project: &'a str) -> Boxed<'a, Option<String>> {
        let moved = self.moved.load(Ordering::SeqCst);
        let repository = if moved { "acme/moved" } else { "acme/demo" };
        Box::pin(async move { (project == "p").then(|| repository.to_owned()) })
    }

    fn updated<'a>(
        &'a self,
        _: &'a str,
        _: &'a [String],
        since: Timestamp,
    ) -> Boxed<'a, Result<Updated, Unread>> {
        let items = self.items.lock().unwrap();
        let items = items.iter().filter(|item| item.updated_at >= since);
        self.answer(Updated {
            items: items.cloned().collect(),
            more: false,
        })
    }

    fn history<'a>(&'a self, _: &'a str, _: u64) -> Boxed<'a, Result<Option<History>, Unread>> {
        unreachable!("no filter here asks for a label")
    }

    fn can_write<'a>(&'a self, _: &'a str, login: &'a str) -> Boxed<'a, Result<bool, Unread>> {
        self.answer(login == "owner")
    }
}

/// One [`life`] of a server that reads the `hub`.
fn github_life(
    dir: &Path,
    hub: &Arc<Hub>,
    fake: &Arc<Fake>,
    clock: &Arc<TestClock>,
    body: impl AsyncFnOnce(Arc<Engine>),
) {
    life(dir, &[1], fake, clock, async |engine| {
        engine.follow_github(hub.clone());
        body(engine).await;
    });
}

/// Saves the `definition` as an agent does. A person `approves` it, or nobody.
async fn define(engine: &Engine, definition: Value, approves: bool) {
    let (name, hash) = (
        definition["name"].as_str().unwrap().to_owned(),
        format::hash(&definition),
    );
    engine
        .save_draft(definition, None, an_agent())
        .await
        .unwrap();
    if approves {
        let approved = engine.approve_definition(&name, &hash, person(true));
        approved.await.unwrap();
    }
}

async fn project(engine: &Engine) {
    let added = engine.store.write(|tx| {
        tx.execute_batch(
            "INSERT INTO projection_projects \
             (project_id, title, workspace_root, created_at, updated_at, scripts_json) \
             VALUES ('p', 'Demo', '/scratch/demo', 'now', 'now', '[]')",
        )
    });
    added.unwrap();
}

/// Starts the `workflow` for the issues that are opened, and looks every hour.
fn watching(workflow: &str) -> Configuration {
    Configuration {
        workflow: workflow.to_owned(),
        template_version: 1,
        title: "Triage".to_owned(),
        input: json!({ "project": "p", "reader": model("maker") }),
        subject: Some(Subject {
            kind: "project".to_owned(),
            key: "p".to_owned(),
            address: json!({ "projectId": "p" }),
            title: "Demo".to_owned(),
            url: None,
        }),
        schedule: every(HOUR),
        github: Some(Filter {
            repository: String::new(),
            events: vec![Event::IssueOpened],
            labels: Vec::new(),
            authors: Vec::new(),
        }),
        enabled: true,
    }
}

/// Looks at GitHub as the runner does once an hour has passed, and waits until no run goes on.
async fn look(engine: &Arc<Engine>, clock: &TestClock) {
    clock.advance(HOUR);
    engine.look_at_github().await.unwrap();
    engine.idle().await;
}

async fn saved(engine: &Engine, configuration: Configuration) -> Trigger {
    engine.save_trigger("t", None, configuration).await.unwrap()
}

fn trigger(engine: &Engine) -> Trigger {
    engine.store.trigger("t").unwrap().unwrap()
}

/// What the runs are about, the latest first.
fn runs(engine: &Engine) -> Vec<String> {
    let runs = engine.store.runs(None, 100).unwrap();
    runs.into_iter()
        .map(|run| run.subject.unwrap().key)
        .collect()
}

fn skips(engine: &Engine) -> Vec<SkipReason> {
    let skipped = trigger(engine).skipped;
    skipped.iter().map(|skipped| skipped.reason).collect()
}

#[test]
fn each_issue_starts_one_run_whatever_happens_to_it_and_to_the_server() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, fake, clock) = (Arc::new(Hub::default()), Fake::new(), TestClock::new());
    hub.opens(1, "owner", clock.now());
    github_life(dir.path(), &hub, &fake, &clock, async |engine| {
        project(&engine).await;
        define(&engine, triage(), true).await;
        clock.advance(MINUTE);
        saved(&engine, watching(WORKFLOW)).await;
        clock.advance(MINUTE);
        // An old issue that is talked about again is still one from before.
        hub.updates(1, clock.now());
        hub.opens(2, "owner", clock.now());
        hub.opens(3, "owner", clock.now());
        hub.opens(4, "stranger", clock.now());
        look(&engine, &clock).await;
        assert_eq!(runs(&engine), ["acme/demo#2"]);
        // The input takes 60 characters of it.
        let text = &fake.given("read").input["quoted:issue"];
        assert_eq!(
            text,
            "Issue acme/demo#2 Item 2\nhttps://github.com/acme/demo/issues"
                .get(..60)
                .unwrap()
        );
        let run = engine.store.runs(None, 1).unwrap().remove(0);
        assert_eq!(run.idempotency_key, "trigger:t:acme/demo#2");
        assert_eq!(run.status, RunStatus::Completed);
        let subject = run.subject.unwrap();
        assert_eq!(
            (subject.kind.as_str(), subject.title.as_str()),
            ("issue", "#2 Item 2")
        );
        assert_eq!(
            subject.url.as_deref(),
            Some("https://github.com/acme/demo/issues/2")
        );
    });
    // Restarted, it goes on with the next one at once, and with none that had its run.
    github_life(dir.path(), &hub, &fake, &clock, async |engine| {
        engine.look_at_github().await.unwrap();
        engine.idle().await;
        assert_eq!(runs(&engine), ["acme/demo#3", "acme/demo#2"]);
        hub.updates(2, clock.now());
        look(&engine, &clock).await;
    });
    github_life(dir.path(), &hub, &fake, &clock, async |engine| {
        hub.updates(3, clock.now());
        look(&engine, &clock).await;
        assert_eq!(runs(&engine).len(), 2);
        assert_eq!(skips(&engine), []);
    });
}

#[test]
fn an_issue_whose_run_a_person_deleted_starts_no_other() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, fake, clock) = (Arc::new(Hub::default()), Fake::new(), TestClock::new());
    github_life(dir.path(), &hub, &fake, &clock, async |engine| {
        project(&engine).await;
        define(&engine, triage(), true).await;
        saved(&engine, watching(WORKFLOW)).await;
        clock.advance(MINUTE);
        hub.opens(1, "owner", clock.now());
        look(&engine, &clock).await;
        let run = trigger(&engine).last_run.unwrap().run_id;
        engine.store.delete_run(&run).unwrap();

        // The project has another repository for a while, so the trigger no longer knows what it
        // started.
        for moved in [true, false] {
            hub.moved.store(moved, Ordering::SeqCst);
            let version = trigger(&engine).version;
            let again = engine.save_trigger("t", Some(version), watching(WORKFLOW));
            again.await.unwrap();
        }
        clock.advance(MINUTE);
        hub.items.lock().unwrap().clear();
        hub.opens(1, "owner", clock.now());
        hub.opens(2, "owner", clock.now());
        look(&engine, &clock).await;
        look(&engine, &clock).await;
        assert_eq!(runs(&engine), ["acme/demo#2"]);
        assert_eq!(skips(&engine), []);
    });
}

#[test]
fn what_comes_up_while_a_run_goes_on_waits_for_its_end() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, fake, clock) = (Arc::new(Hub::default()), Fake::new(), TestClock::new());
    github_life(dir.path(), &hub, &fake, &clock, async |engine| {
        project(&engine).await;
        define(&engine, triage(), true).await;
        saved(&engine, watching(WORKFLOW)).await;
        let gate = Arc::new(Notify::new());
        fake.script("read", Script::Gate(gate.clone(), done(json!({}))));
        clock.advance(MINUTE);
        hub.opens(1, "owner", clock.now());
        hub.opens(2, "owner", clock.now());
        for _ in 0..3 {
            clock.advance(HOUR);
            engine.look_at_github().await.unwrap();
            // The sweep of the schedules leaves it alone.
            engine.sweep().await.unwrap();
        }
        until_called(&fake, "read", 1).await;
        assert_eq!(runs(&engine), ["acme/demo#1"]);
        assert_eq!(skips(&engine), []);

        gate.notify_one();
        engine.idle().await;
        look(&engine, &clock).await;
        assert_eq!(runs(&engine), ["acme/demo#2", "acme/demo#1"]);
    });
}

#[test]
fn nothing_starts_while_the_trigger_or_workflows_are_off() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, fake, clock) = (Arc::new(Hub::default()), Fake::new(), TestClock::new());
    github_life(dir.path(), &hub, &fake, &clock, async |engine| {
        project(&engine).await;
        define(&engine, triage(), true).await;
        saved(&engine, watching(WORKFLOW)).await;
        engine.switch_trigger("t", false).await.unwrap();
        clock.advance(MINUTE);
        hub.opens(1, "owner", clock.now());
        look(&engine, &clock).await;
        assert_eq!(hub.asked.load(Ordering::SeqCst), 0);
        // Turned on, it counts from then.
        engine.switch_trigger("t", true).await.unwrap();
        look(&engine, &clock).await;
        assert_eq!(runs(&engine).len(), 0);

        let asked = hub.asked.load(Ordering::SeqCst);
        engine.enabled.send_replace(false);
        hub.opens(2, "owner", clock.now());
        look(&engine, &clock).await;
        assert_eq!(hub.asked.load(Ordering::SeqCst), asked);
        assert_eq!(runs(&engine).len(), 0);
        // The trigger was on all along, so what came up meanwhile starts once they are too.
        engine.enabled.send_replace(true);
        look(&engine, &clock).await;
        assert_eq!(runs(&engine), ["acme/demo#2"]);
    });
}

#[test]
fn github_starts_only_what_a_person_approved_for_it() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, fake, clock) = (Arc::new(Hub::default()), Fake::new(), TestClock::new());
    github_life(dir.path(), &hub, &fake, &clock, async |engine| {
        project(&engine).await;
        define(&engine, triage(), false).await;
        let mut by_hand = triage();
        by_hand["name"] = json!("by-hand");
        by_hand["on"] = json!([{ "type": "manual" }, { "type": "schedule" }]);
        define(&engine, by_hand, true).await;
        let mut open = triage();
        open["name"] = json!("open");
        open["steps"][0]["agent"]["access"] = json!("full-access");
        define(&engine, open, true).await;
        let refused = async |workflow: &str| {
            let saved = engine.save_trigger("t", None, watching(workflow));
            saved.await.unwrap_err()
        };
        assert!(matches!(
            refused(WORKFLOW).await,
            TriggerError::Engine(EngineError::Store(StoreError::NotApproved { .. }))
        ));
        for workflow in ["custom/by-hand", "review"] {
            assert!(matches!(
                refused(workflow).await,
                TriggerError::Engine(EngineError::NotStartedSo {
                    by: Start::Github,
                    ..
                })
            ));
        }
        // Its agent could send something where others see it, on what an issue tells it.
        assert!(matches!(
            refused("custom/open").await,
            TriggerError::Publishes { .. }
        ));

        let hash = format::hash(&triage());
        let approved = engine.approve_definition("triage", &hash, person(true));
        approved.await.unwrap();
        saved(&engine, watching(WORKFLOW)).await;
        clock.advance(MINUTE);
        hub.opens(1, "owner", clock.now());
        // The approval is taken back.
        let removed = engine.remove_definition("triage", person(true));
        removed.await.unwrap();
        look(&engine, &clock).await;
        look(&engine, &clock).await;
        assert_eq!(runs(&engine).len(), 0);
        assert_eq!(skips(&engine), [SkipReason::Refused]);
        assert_eq!(hub.asked.load(Ordering::SeqCst), 0);
    });
}

#[test]
fn github_that_cannot_be_read_says_why_once_and_is_asked_when_it_said() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, fake, clock) = (Arc::new(Hub::default()), Fake::new(), TestClock::new());
    github_life(dir.path(), &hub, &fake, &clock, async |engine| {
        project(&engine).await;
        define(&engine, triage(), true).await;
        saved(&engine, watching(WORKFLOW)).await;
        clock.advance(MINUTE);
        hub.opens(1, "owner", clock.now());
        let later = clock.now() + SignedDuration::from_hours(4);
        *hub.fails.lock().unwrap() = Some(Unread {
            why: "GitHub's rate limit is spent.".to_owned(),
            retry_at: Some(later),
        });
        look(&engine, &clock).await;
        look(&engine, &clock).await;
        assert_eq!(hub.asked.load(Ordering::SeqCst), 1);
        assert_eq!(trigger(&engine).next_at, Some(later));
        clock.advance(HOUR * 3);
        look(&engine, &clock).await;
        assert_eq!(skips(&engine), [SkipReason::Unread]);
        *hub.fails.lock().unwrap() = None;
        look(&engine, &clock).await;
        assert_eq!(runs(&engine), ["acme/demo#1"]);
    });
}

#[test]
fn a_trigger_watches_the_repository_of_its_project_and_stays_of_its_kind() {
    let dir = tempfile::tempdir().unwrap();
    let (hub, fake, clock) = (Arc::new(Hub::default()), Fake::new(), TestClock::new());
    github_life(dir.path(), &hub, &fake, &clock, async |engine| {
        project(&engine).await;
        define(&engine, triage(), true).await;
        let refused = async |change: fn(&mut Configuration)| {
            let mut configuration = watching(WORKFLOW);
            change(&mut configuration);
            let refused = engine.save_trigger("t", None, configuration).await;
            assert!(matches!(refused, Err(TriggerError::Github(_))));
            refused.unwrap_err().to_string()
        };
        let why = refused(|has| {
            has.schedule = json!({ "type": "fixed_time", "timeOfDay": "09:30" });
        });
        assert!(why.await.contains("Pick an interval"));
        let why = refused(|has| {
            let subject = has.subject.as_mut().unwrap();
            subject.key = "elsewhere".to_owned();
        });
        assert!(why.await.contains("found no repository"));
        let why = refused(|has| {
            let filter = has.github.as_mut().unwrap();
            filter.repository = "acme/other".to_owned();
        });
        assert!(why.await.contains("acme/other"));

        let first = saved(&engine, watching(WORKFLOW)).await;
        let kept = first.configuration;
        assert_eq!(kept.github.as_ref().unwrap().repository, "acme/demo");
        let edit = async |version: u32, change: fn(&mut Configuration)| {
            let mut configuration = kept.clone();
            change(&mut configuration);
            engine.save_trigger("t", Some(version), configuration).await
        };
        // As an app that does not know of the filter saves it.
        let refused = engine.same_kind("t", false).await;
        assert!(matches!(refused, Err(TriggerError::OtherKind)));
        engine.same_kind("t", true).await.unwrap();

        // A new title misses nothing. Another filter counts from when it was saved.
        clock.advance(MINUTE);
        let renamed = edit(1, |has| has.title = "Sort".to_owned()).await.unwrap();
        assert_eq!(renamed.watch, first.watch);
        let changed = edit(2, |has| {
            has.github.as_mut().unwrap().labels.push("run".to_owned())
        });
        let since = changed.await.unwrap().watch.unwrap().since;
        assert_eq!(since, clock.now());
    });
}
