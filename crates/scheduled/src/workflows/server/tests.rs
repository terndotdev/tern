//! The backend and the state together, against a server the tests play on a
//! real socket.

use std::time::{Duration, Instant};

use futures_util::{SinkExt as _, StreamExt as _};
use jiff::Timestamp;
use serde_json::{Value, json};
use tern_backend::{Backend, Event, Route, Sink};
use tern_core::Endpoint;
use tern_core::activity::Presence;
use tern_protocol::ids::WorkflowQuestionId;
use tern_protocol::server::SUBSCRIBE_SERVER_CONFIG;
use tern_protocol::workflow::{
    ANSWER_WORKFLOW_QUESTION, APPROVE_WORKFLOW_DEFINITION, READ_WORKFLOW_DEFINITION,
    RESUME_WORKFLOW_RUN, SUBSCRIBE_WORKFLOW_DEFINITIONS, SUBSCRIBE_WORKFLOW_RUN,
    SUBSCRIBE_WORKFLOWS, WORKFLOW_HISTORY, WorkflowAnswerInput, WorkflowCancelInput,
    WorkflowErrorReason, WorkflowRun, WorkflowRunRef,
};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, watch};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;

use super::*;
use crate::testing::{
    older_workflow_runs, workflow_definition, workflow_definitions, workflow_run, workflow_runs,
};
use crate::workflows::Filter;
use crate::workflows::state::Standing;

/// How long what must come may take, which only stops a test that hangs.
const WAIT: Duration = Duration::from_secs(60);

/// One of the definitions, whose file changed since it was approved.
const NIGHTLY: &str = "custom/nightly-check";

/// The app's side: a backend, and the state kept from what it sends.
struct Client {
    backend: Backend,
    events: mpsc::UnboundedReceiver<Event>,
    route: watch::Sender<Route>,
    _presence: watch::Sender<Presence>,
    workflows: Workflows,
}

impl Client {
    fn start(server: &TcpListener) -> Self {
        let (route, routed) = watch::channel(route_to(server));
        let (presence, present) = watch::channel(Presence::new(true, true, Instant::now()));
        let endpoint = Endpoint {
            origin: "ws://127.0.0.1:1".into(),
            bearer_token: "fake".into(),
        };
        let (to, events) = mpsc::unbounded_channel();
        let sink = Sink::new(&to, |event| event);
        let backend = Backend::start(endpoint, || routed, present, sink).unwrap();
        Self {
            backend,
            events,
            route,
            _presence: presence,
            workflows: Workflows::default(),
        }
    }

    /// Takes in what comes, as the app does, until `done`.
    async fn until(&mut self, done: impl Fn(&Workflows) -> bool) {
        while !done(&self.workflows) {
            let event = tokio::time::timeout(WAIT, self.events.recv()).await;
            match event.unwrap().unwrap() {
                Event::Status(status) => self.workflows.status(&status),
                Event::Config(config) => self.workflows.config(&config),
                Event::Workflows(event) => self.workflows.receive(event),
                _ => {}
            }
        }
    }

    fn open(&mut self, id: &str) {
        let asked = open(&mut self.workflows, Some(run(id)));
        assert!(ask(&self.backend, asked).is_none(), "it comes on a stream");
    }

    /// The answer to `request`, which is asked at once.
    fn ask(&self, request: Request) -> impl Future<Output = Answered> + use<> {
        ask(&self.backend, request).unwrap()
    }

    fn send(&mut self, command: Command) -> impl Future<Output = Answer> + use<> {
        let (_, request) = send(&mut self.workflows, command).unwrap();
        let answered = self.ask(request);
        async move {
            match answered.await {
                Answered::Sent(answer) => answer,
                other => panic!("{other:?}"),
            }
        }
    }

    fn take_older(&mut self, page: Answered) {
        let Answered::Older(page) = page else {
            panic!("{page:?}");
        };
        self.workflows.take_older(page);
    }

    /// What `workflow` takes, or why it cannot start.
    fn startable(
        &self,
        workflow: &str,
    ) -> impl Future<Output = Result<Startable, Unready>> + use<> {
        let request = startable(&self.workflows, Unique::fresh(), workflow, None);
        let answered = request.map(|request| self.ask(request));
        async move {
            match answered?.await {
                Answered::Startable { result, .. } => result,
                other => panic!("{other:?}"),
            }
        }
    }
}

fn route_to(server: &TcpListener) -> Route {
    Route::Own {
        origin: format!("ws://{}", server.local_addr().unwrap()),
        token: "fake".into(),
    }
}

async fn listen() -> TcpListener {
    TcpListener::bind("127.0.0.1:0").await.unwrap()
}

/// One connection, on the server's side.
struct Server {
    socket: WebSocketStream<TcpStream>,
    /// Every method the client asked for so far.
    asked: Vec<String>,
}

impl Server {
    /// The next connection to `listener`, told whether it has workflows.
    async fn accept(listener: &TcpListener, workflows: bool) -> Self {
        Self::accept_with(listener, json!({"workflows": workflows})).await
    }

    /// The next connection to `listener`, told what the server can do.
    async fn accept_with(listener: &TcpListener, capabilities: Value) -> Self {
        let (stream, _) = tokio::time::timeout(WAIT, listener.accept())
            .await
            .unwrap()
            .unwrap();
        let socket = tokio_tungstenite::accept_async(stream).await.unwrap();
        let mut server = Self {
            socket,
            asked: Vec::new(),
        };
        let config = server.ask(SUBSCRIBE_SERVER_CONFIG).await;
        let environment = json!({"environmentId": "home", "capabilities": capabilities});
        let config_item = json!({
            "type": "snapshot", "version": 1,
            "config": {"providers": [], "environment": environment},
        });
        server.chunk(&config, config_item).await;
        server
    }

    /// Waits until the client asks for `method`, and gives its id.
    async fn ask(&mut self, method: &str) -> Value {
        self.ask_with_input(method).await.0
    }

    /// As [`Self::ask`], with what the client sent along.
    async fn ask_with_input(&mut self, method: &str) -> (Value, Value) {
        loop {
            let frame = tokio::time::timeout(WAIT, self.socket.next()).await;
            let text = frame.unwrap().unwrap().unwrap().into_text().unwrap();
            let message: Value = serde_json::from_str(&text).unwrap();
            if message["_tag"] == "Request" {
                let asked = message["tag"].as_str().unwrap().to_owned();
                self.asked.push(asked.clone());
                if asked == method {
                    return (message["id"].clone(), message["payload"].clone());
                }
            }
        }
    }

    async fn send(&mut self, message: Value) {
        let message = Message::text(message.to_string());
        self.socket.send(message).await.unwrap();
    }

    async fn chunk(&mut self, id: &Value, value: Value) {
        self.send(json!({"_tag": "Chunk", "requestId": id, "values": [value]}))
            .await;
    }

    async fn succeed(&mut self, id: &Value, value: Value) {
        let exit = json!({"_tag": "Success", "value": value});
        self.send(json!({"_tag": "Exit", "requestId": id, "exit": exit}))
            .await;
    }

    async fn fail(&mut self, id: &Value, error: Value) {
        let exit = json!({"_tag": "Failure", "cause": [{"_tag": "Fail", "error": error}]});
        self.send(json!({"_tag": "Exit", "requestId": id, "exit": exit}))
            .await;
    }

    /// Answers the runs and `run-1` as they come.
    async fn follow(&mut self) {
        let now = Timestamp::UNIX_EPOCH;
        let runs = self.ask(SUBSCRIBE_WORKFLOWS).await;
        self.chunk(&runs, json!(workflow_runs(now))).await;
        let run = self.ask(SUBSCRIBE_WORKFLOW_RUN).await;
        self.chunk(&run, json!(workflow_run(now))).await;
    }
}

fn run(id: &str) -> WorkflowRunId {
    WorkflowRunId(id.into())
}

fn is_current(workflows: &Workflows) -> bool {
    *workflows.standing() == Standing::Loaded
        && workflows
            .open_run()
            .is_some_and(|open| open.detail().is_some() && !open.is_stale())
}

#[tokio::test]
async fn a_decision_goes_on_its_own_connection_and_never_by_itself_on_the_next() {
    let first = listen().await;
    let mut client = Client::start(&first);
    client.open("run-1");
    let mut server = Server::accept(&first, true).await;
    server.follow().await;
    client.until(is_current).await;

    let decision = Command::Answer(WorkflowAnswerInput {
        run_id: run("run-1"),
        name: "decide".into(),
        question_id: WorkflowQuestionId("question-1".into()),
        choice: "first".into(),
        reason: None,
    });
    let answer = tokio::spawn(client.send(decision.clone()));
    server.ask(ANSWER_WORKFLOW_QUESTION).await;
    // The server goes with the decision in hand, and nothing listens there.
    drop((server, first));
    client
        .until(|workflows| *workflows.standing() == Standing::Disconnected)
        .await;
    assert_eq!(client.workflows.finish(answer.await.unwrap()), None);
    let offline = client.send(Command::Cancel(WorkflowCancelInput {
        run_id: run("run-2"),
        question: None,
    }));
    assert_eq!(client.workflows.finish(offline.await), None);
    assert!(client.workflows.is_stale());
    assert_eq!(client.workflows.list(Filter::All).len(), 5);

    let second = listen().await;
    client.route.send_replace(route_to(&second));
    let mut server = Server::accept(&second, true).await;
    server.follow().await;
    client.until(is_current).await;
    // What goes on the new connection is only what the user asks for on it.
    let resume = Command::Resume(WorkflowRunRef {
        run_id: run("run-3"),
    });
    let answer = tokio::spawn(client.send(resume));
    let resume = server.ask(RESUME_WORKFLOW_RUN).await;
    server.succeed(&resume, json!({"resumed": true})).await;
    assert_eq!(
        client.workflows.finish(answer.await.unwrap()),
        Some(Done::Resumed(true))
    );
    let asked: Vec<&str> = server
        .asked
        .iter()
        .map(String::as_str)
        .filter(|method| method.starts_with("workflows."))
        .collect();
    assert_eq!(
        asked,
        [
            SUBSCRIBE_WORKFLOWS,
            SUBSCRIBE_WORKFLOW_RUN,
            RESUME_WORKFLOW_RUN
        ]
    );
    let failed: Vec<Option<&Failure>> = client
        .workflows
        .commands()
        .iter()
        .map(|sent| sent.failure())
        .collect();
    assert_eq!(
        failed,
        [Some(&Failure::Unanswered), Some(&Failure::Offline)]
    );
}

#[tokio::test]
async fn a_server_without_workflows_is_not_asked_for_them() {
    let listener = listen().await;
    let mut client = Client::start(&listener);
    client.open("run-1");
    let mut server = Server::accept(&listener, false).await;
    client
        .until(|workflows| *workflows.standing() == Standing::Unsupported)
        .await;
    // The open run is asked for again, and still not of this server.
    client.open("run-1");
    let _answer = client.backend.call::<_, Value>("probe", json!({}));
    server.ask("probe").await;
    assert!(
        server
            .asked
            .iter()
            .all(|method| !method.starts_with("workflows.")),
        "{:?}",
        server.asked
    );
}

#[tokio::test]
async fn runs_the_server_could_not_send_are_asked_for_again_on_request() {
    let listener = listen().await;
    let mut client = Client::start(&listener);
    let mut server = Server::accept(&listener, true).await;
    let runs = server.ask(SUBSCRIBE_WORKFLOWS).await;
    let refusal = json!({
        "_tag": "WorkflowRequestError", "message": "Try again.", "reason": "failed",
    });
    server.fail(&runs, refusal).await;
    client
        .until(|workflows| matches!(workflows.standing(), Standing::Failed(_)))
        .await;
    assert!(matches!(
        client.workflows.standing(),
        Standing::Failed(Failure::Refused(refusal))
            if refusal.reason == WorkflowErrorReason::Failed && refusal.message == "Try again."
    ));

    let again = reload(&mut client.workflows).unwrap();
    assert!(ask(&client.backend, again).is_none());
    let runs = server.ask(SUBSCRIBE_WORKFLOWS).await;
    let now = Timestamp::UNIX_EPOCH;
    server.chunk(&runs, json!(workflow_runs(now))).await;
    client
        .until(|workflows| *workflows.standing() == Standing::Loaded)
        .await;
}

#[tokio::test]
async fn older_runs_are_asked_for_behind_the_last_one() {
    let listener = listen().await;
    let mut client = Client::start(&listener);
    let mut server = Server::accept(&listener, true).await;
    let now = Timestamp::UNIX_EPOCH;
    let mut runs = workflow_runs(now);
    let last = runs.runs.last().unwrap();
    let cursor = json!({"endedAt": last.ended_at, "runId": last.run_id});
    runs.history = serde_json::from_value(cursor.clone()).unwrap();
    let asked = server.ask(SUBSCRIBE_WORKFLOWS).await;
    server.chunk(&asked, json!(runs)).await;
    client.until(|workflows| workflows.older().has_more()).await;

    let page = load_older(&mut client.workflows).unwrap();
    assert!(load_older(&mut client.workflows).is_none());
    let page = tokio::spawn(client.ask(page));
    let (asked, input) = server.ask_with_input(WORKFLOW_HISTORY).await;
    assert_eq!(input, json!({"before": cursor}));
    server
        .succeed(&asked, json!(older_workflow_runs(now)))
        .await;
    client.take_older(page.await.unwrap());
    assert_eq!(client.workflows.list(Filter::All).len(), 7);
    assert!(!client.workflows.older().has_more());
}

#[tokio::test]
async fn what_a_person_changed_of_ended_runs_is_read_again() {
    let listener = listen().await;
    let mut client = Client::start(&listener);
    client.open("run-6");
    let mut server = Server::accept(&listener, true).await;
    let now = Timestamp::UNIX_EPOCH;
    let mut runs = workflow_runs(now);
    let cursor = |run: &WorkflowRun| json!({"endedAt": run.ended_at, "runId": run.run_id});
    let first = cursor(runs.runs.last().unwrap());
    runs.history = serde_json::from_value(first.clone()).unwrap();
    let stream = server.ask(SUBSCRIBE_WORKFLOWS).await;
    server.chunk(&stream, json!(runs)).await;
    client.until(|workflows| workflows.older().has_more()).await;
    assert!(recheck(&mut client.workflows).is_empty());
    let page = load_older(&mut client.workflows).unwrap();
    let page = tokio::spawn(client.ask(page));
    let asked = server.ask(WORKFLOW_HISTORY).await;
    let older = older_workflow_runs(now);
    server.succeed(&asked, json!(older)).await;
    client.take_older(page.await.unwrap());

    // The open run is one of the older ones and was deleted, which its stream
    // does not say.
    runs.revision = 11;
    runs.history_revision = 11;
    server.asked.clear();
    server.chunk(&stream, json!(runs)).await;
    client
        .until(|workflows| workflows.older().is_outdated())
        .await;
    let asked = recheck(&mut client.workflows);
    let mut answers = asked
        .into_iter()
        .filter_map(|asked| ask(&client.backend, asked));
    let pages = tokio::spawn(answers.next().unwrap());
    assert!(answers.next().is_none());
    drop(answers);
    // As many pages as it takes to have as many runs again.
    for (before, run, next) in [
        (first, &older.runs[1], cursor(&older.runs[1])),
        (cursor(&older.runs[1]), &runs.runs[4], Value::Null),
    ] {
        let (asked, input) = server.ask_with_input(WORKFLOW_HISTORY).await;
        assert_eq!(input, json!({"before": before}));
        let page = json!({"revision": 11, "runs": [run], "next": next});
        server.succeed(&asked, page).await;
    }
    client.take_older(pages.await.unwrap());
    assert!(client.workflows.run(&run("run-6")).is_none());
    assert!(client.workflows.run(&run("run-7")).is_some());
    let mut asked = server.asked.iter();
    assert!(asked.any(|method| method == SUBSCRIBE_WORKFLOW_RUN));
}

#[tokio::test]
async fn what_a_workflow_takes_is_read_only_with_a_connection_that_lasts() {
    let listener = listen().await;
    let mut client = Client::start(&listener);
    let offline = Err(Unready::Failed(Failure::Offline));
    assert_eq!(
        client.startable(NIGHTLY).await,
        offline,
        "nothing is up yet"
    );

    let now = Timestamp::UNIX_EPOCH;
    let mut server = Server::accept_with(
        &listener,
        json!({"workflows": true, "workflowDefinitions": true}),
    )
    .await;
    let runs = server.ask(SUBSCRIBE_WORKFLOWS).await;
    server.chunk(&runs, json!(workflow_runs(now))).await;
    let definitions = server.ask(SUBSCRIBE_WORKFLOW_DEFINITIONS).await;
    let known = json!(workflow_definitions(now));
    server.chunk(&definitions, known).await;
    client.until(Workflows::has_offers).await;
    assert_eq!(
        client.startable("second-opinion").await,
        Err(Unready::NeedsProject)
    );
    assert_eq!(client.startable("custom/other").await, Err(Unready::Gone));

    // The file has something else by now. What starts is what was approved.
    let reading = tokio::spawn(client.startable(NIGHTLY));
    let id = server.ask(READ_WORKFLOW_DEFINITION).await;
    let detail = workflow_definition("nightly-check", now).unwrap();
    server.succeed(&id, json!(detail)).await;
    let startable = reading.await.unwrap().unwrap();
    assert_eq!(startable.template().version, 2);

    let lost = tokio::spawn(client.startable(NIGHTLY));
    server.ask(READ_WORKFLOW_DEFINITION).await;
    drop(server);
    assert_eq!(lost.await.unwrap(), offline);
}

#[tokio::test]
async fn a_definition_is_read_then_approved_by_the_hash_it_had() {
    let listener = listen().await;
    let mut client = Client::start(&listener);
    let now = Timestamp::UNIX_EPOCH;
    let mut server = Server::accept_with(
        &listener,
        json!({"workflows": true, "workflowDefinitions": true}),
    )
    .await;
    let definitions = server.ask(SUBSCRIBE_WORKFLOW_DEFINITIONS).await;
    let known = json!(workflow_definitions(now));
    server.chunk(&definitions, known).await;
    client
        .until(|workflows| !workflows.entries().is_empty())
        .await;

    let open = Browsing::Open("custom/fix-and-review".into());
    let reading = browse(&mut client.workflows, open, None).unwrap();
    let reading = client.ask(reading);
    let detail = workflow_definition("fix-and-review", now).unwrap();
    let hash = detail.definition.hash.clone().unwrap();
    let answers = async {
        let (id, asked) = server.ask_with_input(READ_WORKFLOW_DEFINITION).await;
        assert_eq!(asked, json!({"name": "fix-and-review"}));
        server.succeed(&id, json!(detail)).await;
    };
    let (reading, ()) = tokio::join!(reading, answers);
    let Answered::Read(reading) = reading else {
        panic!("{reading:?}");
    };
    client.workflows.take_read(reading);

    let command = client.workflows.approve(&hash).unwrap();
    let answer = client.send(command);
    let answers = async {
        let (id, asked) = server.ask_with_input(APPROVE_WORKFLOW_DEFINITION).await;
        assert_eq!(asked, json!({"name": "fix-and-review", "hash": hash}));
        let refusal = json!({
            "_tag": "WorkflowRequestError", "reason": "stale", "message": "It was changed.",
        });
        server.fail(&id, refusal).await;
    };
    let (answer, ()) = tokio::join!(answer, answers);
    assert_eq!(client.workflows.finish(answer), None);
    assert!(!client.workflows.can_approve(), "it has to be read again");
}
