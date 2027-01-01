//! What the window asks of a server's workflows and what comes of it, whichever server is on
//! screen by then. How the runs themselves change is `tern-scheduled`'s to test.

use std::collections::HashSet;

use tern_core::Unique;
use tern_notifications::About;
use tern_notifications::mutes::Mutes;
use tern_notifications::workflows::Need;
use tern_protocol::coordination::{CoordinationItem, CoordinationThread};
use tern_protocol::ids::{ThreadId, WorkflowQuestionId, WorkflowRunId};
use tern_protocol::shell::{PendingRuntimeRequestSummary, ThreadShell};
use tern_protocol::workflow::{WorkflowRunRef, WorkflowRunsSnapshot, WorkflowStartInput};
use tern_scheduled::coordination::CoordinationEvent;
use tern_scheduled::testing::{
    asking_graph, step_thread, workflow_definition, workflow_definitions, workflow_run,
    workflow_run_detail, workflow_runs,
};
use tern_scheduled::workflows::doing::{Act, Doing, FormAnswer, FormAsks};
use tern_scheduled::workflows::launch::Unready;
use tern_scheduled::workflows::server::{Answer, Answered, Question, Request as Ask};
use tern_scheduled::workflows::state::CommandId;
use tern_scheduled::workflows::state::library::{Browsing, Reading, Said};
use tern_scheduled::workflows::{Command, Done, Failure};

use super::super::super::{PickedStep, StepAgentPick};
use super::*;

fn run(id: &str) -> WorkflowRunId {
    WorkflowRunId(id.into())
}

fn runs(event: WorkflowRunsSnapshot) -> WorkflowEvent {
    WorkflowEvent::Runs(Box::new(event))
}

/// What a server is that runs workflows, and keeps definitions of them.
fn can_run() -> Value {
    json!({
        "providers": [{
            "instanceId": "codex", "driver": "codex", "enabled": true, "installed": true,
            "status": "ready",
            "models": [{ "slug": "gpt-5", "name": "GPT-5" }],
        }],
        "environment": { "environmentId": "home", "capabilities": {
            "workflows": true, "workflowDefinitions": true, "coordination": true,
        }},
    })
}

/// A window on the first of two servers, which both sent their runs.
fn window() -> (Window, ServerId, ServerId) {
    let mut window = Window::new();
    let servers = [HOME, AWAY].map(|origin| {
        let server = window.follow(origin, "token");
        window.link(server, Link::Connected);
        window.config(server, can_run());
        let sent = workflow_runs(window.time());
        window.runs_came(server, runs(sent));
        server
    });
    window.take(Input::ServerShown(key(HOME)));
    let [home, away] = servers;
    (window, home, away)
}

impl Window {
    fn workflows(&mut self, change: WorkflowsChange) -> Out {
        self.take(Input::Workflows(change))
    }

    fn runs_came(&mut self, server: ServerId, event: WorkflowEvent) -> Out {
        self.workflows(WorkflowsChange::Came { server, event })
    }

    fn have(&mut self, act: Act) -> Out {
        self.workflows(WorkflowsChange::User(Doing::Act(act)))
    }

    fn answered(
        &mut self,
        server: ServerId,
        command: CommandId,
        result: Result<Done, Failure>,
    ) -> Out {
        let answer = Answered::Sent(Answer { command, result });
        self.workflows(WorkflowsChange::Answered { server, answer })
    }

    /// Opens a definition in the library of `server` that no one approved yet, and gives the
    /// hash of its draft once that was read.
    fn open_draft(&mut self, server: ServerId) -> String {
        let definitions = Box::new(workflow_definitions(self.time()));
        self.runs_came(server, WorkflowEvent::Definitions(definitions));
        let open = Browsing::Open("custom/fix-and-review".into());
        let out = self.workflows(WorkflowsChange::User(Doing::Browse(open)));
        let [(_, Ask::Ask(Question::Read { id, .. }))] = asked(out)[..] else {
            panic!("it is not read");
        };
        let detail = workflow_definition("fix-and-review", self.time()).unwrap();
        let hash = detail.definition.hash.clone().unwrap();
        let result = Ok(Said::Definition(Box::new(detail)));
        let answer = Answered::Read(Reading { id, result });
        self.workflows(WorkflowsChange::Answered { server, answer });
        hash
    }

    fn open_run(&self) -> Option<&str> {
        let open = self.state.workflows()?.open_run()?;
        Some(open.id().as_str())
    }
}

/// What `out` asks of the workflows of servers.
fn asked(out: Out) -> Vec<(ServerId, Ask)> {
    let requests = out.requests.into_iter();
    let asked = requests.filter_map(|request| {
        let Request::Workflows { server, request } = request else {
            return None;
        };
        Some((server, request))
    });
    asked.collect()
}

/// The one command that `out` sends.
fn sent(out: Out) -> (ServerId, CommandId, Command) {
    match &asked(out)[..] {
        [(server, Ask::Ask(Question::Send { id, command }))] => (*server, *id, (**command).clone()),
        other => panic!("{other:?}"),
    }
}

/// What the forms hear by `out`.
fn heard(out: Out) -> Vec<(Unique, FormAnswer)> {
    let effects = out.effects.into_iter();
    let heard = effects.filter_map(|effect| {
        let Effect::FormAnswered { form, answer } = effect else {
            return None;
        };
        Some((form, *answer))
    });
    heard.collect()
}

fn told(out: Out) -> Vec<(String, About)> {
    let tells = tells(out).into_iter();
    let alerts = tells.flat_map(|Tell { server, news, .. }| {
        let alerts = news.alerts.into_iter();
        alerts.map(move |alert| (server.0.clone(), alert.about))
    });
    alerts.collect()
}

#[test]
fn a_question_is_told_of_the_server_that_has_it_and_not_of_the_one_before() {
    let mut window = Window::new();
    window.follow(HOME, "token");
    let before = window.follow(AWAY, "old");
    let away = window.follow(AWAY, "new");
    let mut asks = workflow_runs(window.time());
    let question = asks.questions[0].question_id.clone();
    let mut quiet = asks.clone();
    quiet.questions.clear();
    asks.revision += 1;
    window.config(away, can_run());
    assert_eq!(told(window.runs_came(away, runs(quiet))), []);
    assert_eq!(told(window.runs_came(before, runs(asks.clone()))), []);
    let about = About::Run(run("run-1"), Need::Answer(question));
    let expected = [(AWAY.to_owned(), about)];
    assert_eq!(told(window.runs_came(away, runs(asks))), expected);
}

/// The thread of a step of `run-2`, whose agent asks something once `request` names it.
fn step_that_asks(window: &Window, request: Option<&str>) -> ThreadShell {
    let mut thread = step_thread("step", "run-2", "first-answer", 5, window.time());
    let request = request.map(|id| json!({ "id": id, "kind": "command", "createdAt": BEGAN }));
    let request = request.map(serde_json::from_value::<PendingRuntimeRequestSummary>);
    thread.pending_runtime_request = request.map(Result::unwrap);
    thread
}

fn updated(sequence: u64, thread: ThreadShell) -> ShellStreamItem {
    let location = tern_protocol::shell::ThreadLocation::Active;
    let thread = Box::new(thread);
    ShellStreamItem::ThreadUpdated {
        sequence,
        location,
        thread,
    }
}

#[test]
fn what_the_agent_of_a_step_asks_is_told_with_its_row_unless_its_run_is_muted() {
    for is_muted in [false, true] {
        let (mut window, home, _) = window();
        window.shell(home, rows("running"));
        window.shell(home, json!({ "kind": "synchronized" }));
        if is_muted {
            let muted = Mutes::from_iter([format!("{HOME}#workflow#run-2")]);
            window.take(Input::Muted(muted));
        }
        let time = window.time();
        let row = |window: &mut Window, sequence, request| {
            let item = updated(sequence, step_that_asks(window, request));
            let server = home;
            told(window.take(Input::Shell { server, item, time }))
        };
        assert_eq!(row(&mut window, 2, None), []);
        let about = About::Thread(ThreadId("step".into()));
        let expected = [(HOME.to_owned(), about)];
        let expected = if is_muted { &[][..] } else { &expected[..] };
        assert_eq!(row(&mut window, 3, Some("one")), expected);
        // What was asked meanwhile is not told of once it is no longer muted.
        assert_eq!(told(window.take(Input::Muted(Mutes::default()))), []);
    }
}

// Only its thread shows what it asks, not the page.
#[test]
fn the_user_does_not_see_what_the_agent_of_a_step_asks_on_the_page_of_its_run() {
    let (mut window, home, _) = window();
    window.shell(home, rows("running"));
    window.shell(home, json!({ "kind": "synchronized" }));
    window.runs_came(home, runs(workflow_runs(window.time())));
    window.take(Input::Activated(true));
    window.take(Input::Pages(PageChange::Open(Layer::Workflows)));
    window.workflows(WorkflowsChange::User(Doing::OpenRun(Some(run("run-2")))));
    assert_eq!(window.open_run(), Some("run-2"));
    let time = window.time();
    let mut row = |sequence, request| {
        let item = updated(sequence, step_that_asks(&window, request));
        let server = home;
        tells(window.take(Input::Shell { server, item, time }))
    };
    assert_eq!(row(2, None), []);
    let told = row(3, Some("one"));
    let [
        Tell {
            news, on_screen, ..
        },
    ] = &told[..]
    else {
        panic!("{told:?}");
    };
    assert_eq!(news.alerts[0].about, About::Thread(ThreadId("step".into())));
    assert_eq!(*on_screen, []);
}

#[test]
fn what_a_worker_asks_is_told_of_any_server() {
    let (mut window, _, away) = window();
    let mut graph = asking_graph(window.time());
    let asks = |thread: &CoordinationThread| !thread.asks.is_empty();
    let mut quiet = graph.clone();
    quiet
        .threads
        .iter_mut()
        .for_each(|thread| thread.asks.clear());
    let mut came = |graphs| {
        let event = CoordinationEvent::Item(CoordinationItem::Snapshot {
            sequence: 1,
            graphs,
        });
        let server = away;
        told(window.workflows(WorkflowsChange::WorkersCame { server, event }))
    };
    assert_eq!(came(vec![quiet]), []);
    let delegated = tern_protocol::coordination::CoordinationOrigin::Delegated;
    for thread in graph.threads.iter_mut().filter(|thread| asks(thread)) {
        thread.origin = Some(delegated);
    }
    let count: usize = graph.threads.iter().map(|thread| thread.asks.len()).sum();
    assert!(count > 0);
    let news = came(vec![graph]);
    assert_eq!(news.len(), count);
    assert!(news.iter().all(|(server, _)| server == AWAY));
}

#[test]
fn the_run_that_is_open_is_followed_until_the_page_or_the_server_is_left() {
    let (mut window, home, away) = window();
    let open = |id: &str| WorkflowsChange::User(Doing::OpenRun(Some(run(id))));
    let follows = |out, server, id: Option<&str>| {
        assert_eq!(asked(out), [(server, Ask::Open(id.map(run)))]);
    };
    window.take(Input::Pages(PageChange::Open(Layer::Workflows)));
    follows(window.workflows(open("run-1")), home, Some("run-1"));
    assert_eq!(window.open_run(), Some("run-1"));
    // The page has one thing open at a time.
    let workers = WorkflowsChange::User(Doing::OpenWorkers(ThreadId("a".into())));
    follows(window.workflows(workers), home, None);
    assert_eq!(window.open_run(), None);

    window.workflows(open("run-1"));
    window.workflows(WorkflowsChange::User(Doing::Browse(Browsing::Open(
        "second-opinion".into(),
    ))));
    follows(window.take(Input::ServerLeft), home, None);
    window.take(Input::ServerShown(key(AWAY)));
    assert_eq!(window.open_run(), None);
    follows(window.workflows(open("run-2")), away, Some("run-2"));
    let close = Input::Pages(PageChange::Close(Layer::Workflows));
    follows(window.take(close), away, None);
    let library = window.server(HOME).workflows().library().unwrap();
    assert!(library.open().is_none(), "nothing that was left is read");
}

#[test]
fn a_click_is_sent_once_however_often_it_comes() {
    let question = || WorkflowQuestionId("question-1".into());
    let acts: [fn() -> Act; 3] = [
        || Act::Resume(run("run-3")),
        || Act::Cancel(run("run-2")),
        || Act::Pause(run("run-2")),
    ];
    for act in acts {
        let (mut window, home, _) = window();
        let (server, command, _) = sent(window.have(act()));
        assert_eq!(server, home);
        assert_eq!(asked(window.have(act())), [], "it is on its way");
        // It is not sent again by itself, also over the next connection.
        window.link(home, Link::Disconnected("gone".into()));
        window.link(home, Link::Connected);
        let config = window.config_out(home, can_run());
        let sent_again = |asks: &Ask| matches!(asks, Ask::Ask(Question::Send { .. }));
        assert!(!asked(config).iter().any(|(_, asks)| sent_again(asks)));
        let out = window.answered(home, command, Err(Failure::Unanswered));
        assert_eq!(asked(out), []);
    }
    let (mut window, home, _) = window();
    let hash = window.open_draft(home);
    let answer = || Act::Answer {
        question: question(),
        choice: "first".into(),
    };
    sent(window.have(answer()));
    assert_eq!(asked(window.have(answer())), []);
    sent(window.have(Act::Approve(hash.clone())));
    assert_eq!(asked(window.have(Act::Approve(hash))), []);
    // The form that starts a run names it, and sends that name again as it is pressed again.
    let start = || {
        let start = WorkflowStartInput {
            workflow: "second-opinion".into(),
            version: 1,
            input: serde_json::Map::new(),
            idempotency_key: "key".into(),
            title: None,
        };
        let (form, asks) = (
            Unique::fresh(),
            FormAsks::Do(Box::new(Command::Start(start))),
        );
        WorkflowsChange::Form { form, asks }
    };
    sent(window.workflows(start()));
    assert_eq!(asked(window.workflows(start())), []);
}

#[test]
fn what_came_to_nothing_is_for_the_window_to_say_wherever_the_user_is() {
    let (mut window, home, away) = window();
    let fails = |out: Out| {
        let mut effects = out.effects.into_iter();
        effects.find_map(|effect| {
            let Effect::WorkflowActFailed { server, command } = effect else {
                return None;
            };
            Some((server, command))
        })
    };
    let (_, command, _) = sent(window.have(Act::Resume(run("run-3"))));
    window.take(Input::ServerLeft);
    window.take(Input::ServerShown(key(AWAY)));
    // The other server can have a command with the same number.
    let out = window.answered(away, command, Err(Failure::Offline));
    assert_eq!(fails(out), None);
    let out = window.answered(home, command, Err(Failure::Offline));
    assert_eq!(fails(out), Some((home, command)));
    let kept = |window: &Window| window.server(HOME).workflows().commands().len();
    assert_eq!(kept(&window), 1);
    window.workflows(WorkflowsChange::Dismiss {
        server: home,
        command,
    });
    assert_eq!(kept(&window), 0);

    window.take(Input::ServerLeft);
    window.take(Input::ServerShown(key(HOME)));
    let (_, command, _) = sent(window.have(Act::Resume(run("run-3"))));
    let out = window.answered(home, command, Ok(Done::Resumed(true)));
    assert_eq!(fails(out), None);
}

#[test]
fn the_threads_of_a_run_go_only_once_the_server_deleted_it() {
    let config = {
        let mut config = can_run();
        config["environment"]["capabilities"]["workflowRunEditing"] = json!(true);
        config
    };
    let ended = "run-4";
    for result in [Ok(Done::Deleted), Err(Failure::Offline)] {
        let (mut window, home, _) = window();
        window.config(home, config.clone());
        window.workflows(WorkflowsChange::User(Doing::OpenRun(Some(run(ended)))));
        let threads = vec![ThreadId("one".into()), ThreadId("two".into())];
        let out = window.have(Act::Delete {
            run: run(ended),
            threads,
        });
        assert_eq!(deleted(&out), 0);
        let (_, command, _) = sent(out);
        let is_done = result.is_ok();
        let out = window.answered(home, command, result);
        assert_eq!(deleted(&out), if is_done { 2 } else { 0 });
        // The page leaves it.
        let expected = is_done.then_some((home, Ask::Open(None)));
        assert_eq!(asked(out), Vec::from_iter(expected));
        assert_eq!(window.open_run().is_none(), is_done);
    }
}

/// How many threads `out` has a server delete.
fn deleted(out: &Out) -> usize {
    let is_delete = |request: &&Request| {
        matches!(request, Request::Dispatch { command, .. }
            if matches!(**command, ThreadCommand::ThreadDelete { .. }))
    };
    out.requests.iter().filter(is_delete).count()
}

fn resume() -> FormAsks {
    let run_id = run("run-3");
    FormAsks::Do(Box::new(Command::Resume(WorkflowRunRef { run_id })))
}

#[test]
fn a_form_hears_once_what_came_of_what_it_asked() {
    let (mut window, home, _) = window();
    let [first, second] = [(); 2].map(|()| Unique::fresh());
    let ask = |window: &mut Window, form| {
        let asks = resume();
        window.workflows(WorkflowsChange::Form { form, asks })
    };
    let (_, command, _) = sent(ask(&mut window, first));
    assert!(window.state.forms_match([first].iter()));
    // One that acts on the same is not sent, and hears so.
    let refused = FormAnswer::Done(Err(Failure::Offline));
    assert_eq!(heard(ask(&mut window, second)), [(second, refused)]);
    let done = Done::Resumed(true);
    let out = window.answered(home, command, Ok(done.clone()));
    assert_eq!(heard(out), [(first, FormAnswer::Done(Ok(done)))]);
    assert!(window.state.forms_match([].iter()));
    let out = window.answered(home, command, Ok(Done::Resumed(true)));
    assert_eq!(heard(out), []);
    // What failed is said on the form, so it is not kept.
    let (_, command, _) = sent(ask(&mut window, first));
    let out = window.answered(home, command, Err(Failure::Unanswered));
    let failed = FormAnswer::Done(Err(Failure::Unanswered));
    assert_eq!(heard(out), [(first, failed)]);
    assert!(window.server(HOME).workflows().commands().is_empty());
}

#[test]
fn a_form_whose_server_goes_hears_that_nothing_more_comes() {
    let gone: [fn(&mut Window) -> Out; 2] = [
        |window| window.take(Input::ServerDropped(key(HOME))),
        |window| {
            window.take(Input::ServerFollowed {
                key: key(HOME),
                id: ServerId::fresh(),
                token: "another".into(),
            })
        },
    ];
    for goes in gone {
        let (mut window, home, _) = window();
        let definitions = workflow_definitions(window.time());
        let definitions = WorkflowEvent::Definitions(Box::new(definitions));
        window.runs_came(home, definitions);
        let [asks, sends] = [(); 2].map(|()| Unique::fresh());
        let out = window.workflows(WorkflowsChange::Form {
            form: asks,
            asks: FormAsks::WhatItTakes("custom/nightly-check".into()),
        });
        assert!(matches!(
            asked(out)[..],
            [(server, Ask::Ask(Question::Startable { form, .. }))] if (server, form) == (home, asks)
        ));
        let asks_for = resume();
        window.workflows(WorkflowsChange::Form {
            form: sends,
            asks: asks_for,
        });
        let offline = FormAnswer::Takes(Err(Unready::Failed(Failure::Offline)));
        let unanswered = FormAnswer::Done(Err(Failure::Unanswered));
        assert_eq!(
            heard(goes(&mut window)),
            [(asks, offline), (sends, unanswered)]
        );
        assert!(window.state.forms_match([].iter()));
    }
}

#[test]
fn a_form_hears_at_once_why_there_is_nothing_to_ask() {
    let (mut window, _, _) = window();
    let form = Unique::fresh();
    let asks = || FormAsks::WhatItTakes("second-opinion".into());
    let ask = |window: &mut Window, asks| {
        let mut heard = heard(window.workflows(WorkflowsChange::Form { form, asks }));
        assert!(window.state.forms_match([].iter()));
        heard.pop().unwrap().1
    };
    // It is one of tern's own, which takes a project, and the server has none.
    let needs = FormAnswer::Takes(Err(Unready::NeedsProject));
    assert_eq!(ask(&mut window, asks()), needs);
    window.take(Input::ServerDropped(key(HOME)));
    window.take(Input::ServerDropped(key(AWAY)));
    let offline = FormAnswer::Takes(Err(Unready::Failed(Failure::Offline)));
    assert_eq!(ask(&mut window, asks()), offline);
    let offline = FormAnswer::Done(Err(Failure::Offline));
    assert_eq!(ask(&mut window, resume()), offline);
}

/// What `out` has read of the library.
fn reads(out: Out) -> usize {
    let asked = asked(out).into_iter();
    asked
        .filter(|(_, asks)| matches!(asks, Ask::Ask(Question::Read { .. })))
        .count()
}

#[test]
fn an_open_workflow_is_read_as_soon_as_there_is_all_that_its_plan_is_asked_with() {
    let (mut window, home, _) = window();
    let definitions = workflow_definitions(window.time());
    window.runs_came(home, WorkflowEvent::Definitions(Box::new(definitions)));
    window.take(Input::Pages(PageChange::Open(Layer::Workflows)));
    let open = Browsing::Open("second-opinion".into());
    let opened = window.workflows(WorkflowsChange::User(Doing::Browse(open)));
    assert_eq!(reads(opened), 0, "there is no project yet");
    let rows = window.shell_out(home, rows("idle"));
    assert_eq!(reads(rows), 1);
    // It is on its way.
    let again = window.config_out(home, can_run());
    assert_eq!(reads(again), 0);

    // The same config brings the models that it was asked without before.
    let (mut window, home, _) = window_without_models();
    let open = Browsing::Open("second-opinion".into());
    assert_eq!(
        reads(window.workflows(WorkflowsChange::User(Doing::Browse(open)))),
        0
    );
    assert_eq!(reads(window.config_out(home, can_run())), 1);
}

/// As [`window`], where the first has a project and the page is open, but nothing to run.
fn window_without_models() -> (Window, ServerId, ServerId) {
    let (mut window, home, away) = window();
    let mut config = can_run();
    config["providers"] = json!([]);
    window.config(home, config);
    let definitions = workflow_definitions(window.time());
    window.runs_came(home, WorkflowEvent::Definitions(Box::new(definitions)));
    window.shell(home, rows("idle"));
    window.take(Input::Pages(PageChange::Open(Layer::Workflows)));
    (window, home, away)
}

#[test]
fn what_the_page_shows_is_worked_out_again_only_as_something_of_it_changes() {
    let (mut window, home, away) = window();
    window.shell(home, rows("idle"));
    let shows = |window: &Window| window.state.shown().workflows;
    let before = shows(&window).unwrap();
    window.take(Input::Activated(false));
    window.runs_came(away, runs(workflow_runs(window.time())));
    assert_eq!(shows(&window).as_ref(), Some(&before));

    // Each of the large parts is another one only after what it is made of.
    window.shell(home, rows("running"));
    assert_eq!(shows(&window).as_ref(), Some(&before), "it is of no step");
    let (time, item) = (window.time(), updated(2, step_that_asks(&window, None)));
    window.take(Input::Shell {
        server: home,
        item,
        time,
    });
    let threads = shows(&window).unwrap();
    assert_ne!(threads.steps, before.steps);
    assert_eq!(threads.workflows, before.workflows);
    assert_eq!(threads.muted, before.muted);

    let run_2 = format!("{HOME}#workflow#run-2");
    window.take(Input::Muted(Mutes::from_iter([run_2])));
    let muted = shows(&window).unwrap();
    assert_eq!(*muted.muted, HashSet::from([run("run-2")]));
    assert_eq!(muted.steps, threads.steps);
    assert_eq!(muted.workflows, before.workflows);

    window.runs_came(
        home,
        WorkflowEvent::Run(Box::new(workflow_run(window.time()))),
    );
    let changed = shows(&window).unwrap();
    assert_ne!(changed.workflows, before.workflows);
    assert_eq!(changed.steps, threads.steps);
    assert_eq!(changed.coordination, before.coordination);
}

/// Opens the page on `run-11`, some steps of which have not started, with one of them picked.
fn pick_step(window: &mut Window, server: ServerId, step: &str) {
    window.take(Input::Pages(PageChange::Open(Layer::Workflows)));
    let id = run("run-11");
    if window.open_run().is_none() {
        window.workflows(WorkflowsChange::User(Doing::OpenRun(Some(id.clone()))));
        let detail = workflow_run_detail(&id, window.time()).unwrap();
        window.runs_came(server, WorkflowEvent::Run(Box::new(detail)));
    }
    window.workflows(WorkflowsChange::User(Doing::PickStep(Some(step.into()))));
}

#[test]
fn an_agent_is_picked_only_for_the_step_that_the_picker_was_shown_for() {
    let (mut window, home, _) = window();
    assert!(
        window.state.shown().step_agent.is_none(),
        "there is no page"
    );
    pick_step(&mut window, home, "fix-2");
    let shown = |window: &Window| window.state.shown().step_agent.unwrap();
    let model = shown(&window).picker.models[0].clone();
    let first = shown(&window).step;
    let pick = |window: &mut Window, step: &PickedStep| {
        let (step, pick) = (step.clone(), StepAgentPick::Model(model.clone()));
        window.workflows(WorkflowsChange::PickAgent { step, pick });
        let open = window.state.workflows().unwrap().open_run().unwrap();
        open.agent_edit().and_then(|edit| edit.pick()).is_some()
    };
    pick_step(&mut window, home, "fix-3");
    assert!(!pick(&mut window, &first), "another one is picked by now");
    let second = shown(&window).step;
    assert!(pick(&mut window, &second));
    window.take(Input::Pages(PageChange::Close(Layer::Workflows)));
    assert!(window.state.shown().step_agent.is_none());
}
