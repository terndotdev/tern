//! The Workflows page between its list in the sidebar and the thread panel's
//! sections, on a fake server's runs and scheduled tasks, without a server:
//! `cargo run -p tern-scheduled-view --example workflows`.
//!
//! The server has a run of each shape and in each state, and coordinators whose
//! workers are at everything a thread can be at. The buttons along the top put
//! it in each state the page has words for, have a worker come and go, and
//! change the theme and the language. Those below them say how the server
//! answers what the user decides, which takes it a moment. Its library has a
//! definition at every point of its way to an approval, and what was approved
//! can start, by itself too: it has a schedule for each way that one stands.
//! The thread panel's section opens the run at the step its thread works for. A
//! step's thread in the sidebar takes the page's place, with nothing but the bar
//! over it, and the sidebar keeps the page's list beside it. Without the sidebar
//! the page has the list itself. What else would leave the page says so along
//! the top instead.

use std::collections::HashSet;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::component::button::Button;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Selectable as _, Sizable as _, Theme, ThemeMode, h_flex,
    v_flex,
};
use gpui_kit::*;
use jiff::Timestamp;
use serde_json::json;
use tern_backend::{ConnectionStatus, CoordinationEvent, WorkflowEvent};
use tern_core::{RpcError, Shell};
use tern_protocol::coordination::{CoordinationItem, CoordinationStatus};
use tern_protocol::ids::{
    ProjectId, ThreadId, WorkflowQuestionId, WorkflowRunId, WorkflowTriggerId,
};
use tern_protocol::scheduled_task::ScheduledTaskList;
use tern_protocol::server::WorkflowAutonomy;
use tern_protocol::shell::{ThreadShell, WorkflowOrigin};
use tern_protocol::workflow::{
    WorkflowDecision, WorkflowDecisionOutcome, WorkflowErrorReason, WorkflowRequestError,
    WorkflowRunsSnapshot, WorkflowStartResult, WorkflowThread,
};
use tern_scheduled::coordination::Coordination;
use tern_scheduled::testing;
use tern_scheduled::workflows::launch::{Startable, Unready};
use tern_scheduled::workflows::sidebar::{Fold, Folds};
use tern_scheduled::workflows::state::agents::{AgentEditing, Pick};
use tern_scheduled::workflows::state::library::Browsing;
use tern_scheduled::workflows::state::{CommandId, OpenRun, Workflows};
use tern_scheduled::workflows::{Command, Done, Failure, step_of};
use tern_scheduled_view::host::{self, TaskChoices, TaskProject};
use tern_scheduled_view::workflows::{
    Host, ListPlace, Project, ServerChoice, WorkflowsPage, planned_agent,
};
use tern_scheduled_view::{step_bar, thread_panel};
use tern_ui::text::{self, ChosenLocale};

/// The thread the panel's sections are about.
const THREAD: &str = "thread-compare";

/// How long the server takes to answer.
const ANSWERS_AFTER: Duration = Duration::from_millis(1_500);

/// The project of the fake runs, and the models their agents work on.
fn task_choices(_: &App) -> TaskChoices {
    TaskChoices {
        connected: true,
        projects: vec![TaskProject {
            id: ProjectId(testing::PROJECT.into()),
            title: "tern".into(),
            root: "/tmp/tern".into(),
        }],
        models: testing::models(),
    }
}

/// The states the buttons put the server in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Server {
    Connected,
    Loading,
    Empty,
    /// Has runs, and workflows are turned off.
    Off,
    Failed,
    Offline,
    Unsupported,
    None,
}

impl Server {
    const ALL: [Self; 8] = [
        Self::Connected,
        Self::Loading,
        Self::Empty,
        Self::Off,
        Self::Failed,
        Self::Offline,
        Self::Unsupported,
        Self::None,
    ];

    fn workflows(self) -> Option<Workflows> {
        let now = Timestamp::now();
        let mut workflows = match self {
            Self::None => return None,
            Self::Connected | Self::Offline | Self::Off => testing::workflow_library(now),
            _ => Workflows::default(),
        };
        match self {
            Self::Empty => workflows.receive(WorkflowEvent::Runs(Box::new(WorkflowRunsSnapshot {
                revision: 1,
                workflows: Vec::new(),
                runs: Vec::new(),
                history: None,
                history_revision: 0,
                questions: Vec::new(),
            }))),
            Self::Failed => {
                let refusal = json!({"message": "The disk is full.", "reason": "failed"});
                workflows.receive(WorkflowEvent::RunsFailed(RpcError::Failed(refusal)));
            }
            Self::Offline => {
                workflows.status(&ConnectionStatus::Disconnected("The network went.".into()));
            }
            Self::Unsupported => {
                let config = json!({"providers": [], "environment": {"environmentId": "home"}});
                if let Ok(config) = serde_json::from_value(config) {
                    workflows.config(&config);
                }
            }
            _ => {}
        }
        Some(workflows)
    }

    fn coordination(self) -> Coordination {
        let mut coordination = match self {
            Self::Connected | Self::Offline | Self::Off => testing::coordination(Timestamp::now()),
            _ => Coordination::default(),
        };
        let can = self != Self::Unsupported;
        match self {
            Self::Empty | Self::Failed | Self::Unsupported => {
                coordination.config(&testing::coordination_config(can));
            }
            Self::Offline => {
                coordination.status(&ConnectionStatus::Disconnected("The network went.".into()));
            }
            _ => {}
        }
        if self == Self::Empty {
            coordination.receive(CoordinationEvent::Item(CoordinationItem::Snapshot {
                sequence: 1,
                graphs: Vec::new(),
            }));
        }
        if self == Self::Failed {
            let refusal = json!({"message": "The disk is full."});
            coordination.receive(CoordinationEvent::Failed(RpcError::Failed(refusal)));
        }
        coordination
    }
}

/// How the server answers what the user decides.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reply {
    Takes,
    AnotherWasFirst,
    Fails,
    NeverArrives,
}

impl Reply {
    const ALL: [Self; 4] = [
        Self::Takes,
        Self::AnotherWasFirst,
        Self::Fails,
        Self::NeverArrives,
    ];

    fn to(self, command: &Command) -> Result<Done, Failure> {
        let decided = |choice: &str, reason, by| WorkflowDecision {
            outcome: WorkflowDecisionOutcome::Answered,
            choice: Some(choice.into()),
            reason,
            by,
            automatic: false,
            at: Timestamp::now().to_string(),
        };
        let refused = |reason, message: &str, decision| {
            Failure::Refused(WorkflowRequestError {
                reason,
                message: message.into(),
                decision,
            })
        };
        match self {
            Self::Takes => Ok(match command {
                Command::Answer(answer) => {
                    Done::Decided(decided(&answer.choice, answer.reason.clone(), None))
                }
                Command::Resume(_) => Done::Resumed(true),
                Command::Pause(_) => Done::Paused(true),
                Command::Start(_) => Done::Started(WorkflowStartResult {
                    run_id: WorkflowRunId("run-2".into()),
                    started: true,
                }),
                Command::SetAgents(_) | Command::RetryWithAgents(_) => Done::AgentsChanged,
                _ => Done::Cancelled,
            }),
            Self::AnotherWasFirst if command.agents().is_some() => Err(refused(
                WorkflowErrorReason::Started,
                "The step already started.",
                None,
            )),
            Self::AnotherWasFirst if command.definition().is_some() => Err(refused(
                WorkflowErrorReason::Stale,
                "The definition was changed since you read it.",
                None,
            )),
            Self::AnotherWasFirst => Err(refused(
                WorkflowErrorReason::Decided,
                "The question was already answered.",
                Some(Box::new(decided(
                    "second",
                    Some("It is the simpler one.".into()),
                    Some("MacBook Air".into()),
                ))),
            )),
            Self::Fails => Err(refused(
                WorkflowErrorReason::Failed,
                "The server's disk is full.",
                None,
            )),
            Self::NeverArrives => Err(Failure::Unanswered),
        }
    }
}

/// Answers the command `id`, whose effect on the definitions and the schedules
/// shows as the server's would.
fn answer(workflows: &mut Workflows, id: CommandId, result: Result<Done, Failure>) -> Option<Done> {
    let now = Timestamp::now();
    if result.is_ok() {
        let sent = workflows.commands().iter().find(|sent| sent.id() == id);
        let command = sent?.command();
        if command.definition().is_some() {
            testing::take_definition_command(workflows, id, now);
            return None;
        }
        if command.trigger().is_some() {
            return testing::take_schedule_command(workflows, id, now);
        }
        if let Some(done) = testing::take_run_edit(workflows, id, now) {
            return Some(done);
        }
    }
    testing::answer_workflow_command(workflows, id, result);
    None
}

/// The window's content, in place of the app.
struct Example {
    server: Server,
    reply: Reply,
    workflows: Option<Workflows>,
    coordination: Coordination,
    /// How many workers came to the first coordinator since.
    came: usize,
    tasks: ScheduledTaskList,
    page: Entity<WorkflowsPage>,
    /// The threads the runs' steps work in, and the one in the page's place.
    shell: Shell,
    thread: Option<ThreadId>,
    folds: Folds,
    sidebar_hidden: bool,
    muted: HashSet<WorkflowRunId>,
    said: SharedString,
}

impl Example {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut tasks = testing::task_list(Timestamp::now());
        for task in &mut tasks.tasks {
            task.thread_id = Some(ThreadId(THREAD.into()));
        }
        let host = Rc::new(ExampleHost(cx.weak_entity()));
        let page = cx.new(|cx| WorkflowsPage::new(host, window, cx));
        page.focus_handle(cx).focus(window, cx);
        Self {
            server: Server::Connected,
            reply: Reply::Takes,
            workflows: Server::Connected.workflows(),
            coordination: Server::Connected.coordination(),
            came: 0,
            tasks,
            page,
            shell: Shell {
                threads: testing::step_threads(Timestamp::now()),
                ..Shell::default()
            },
            thread: None,
            folds: Folds::default(),
            sidebar_hidden: false,
            muted: HashSet::new(),
            said: "".into(),
        }
    }

    fn connect(&mut self, server: Server, cx: &mut Context<Self>) {
        self.server = server;
        self.workflows = server.workflows();
        self.coordination = server.coordination();
        self.came = 0;
        self.page.update(cx, WorkflowsPage::arrive);
        cx.notify();
    }

    fn open(&mut self, run: Option<WorkflowRunId>, cx: &mut Context<Self>) {
        if let Some(workflows) = &mut self.workflows {
            testing::open_workflow_run(workflows, run, Timestamp::now());
        }
        self.coordination.open(None);
        self.thread = None;
        self.drawn(cx);
    }

    /// The sidebar's list, then the page or the thread in its place.
    fn body(&self, cx: &mut Context<Self>) -> [Option<AnyElement>; 2] {
        let Some(workflows) = &self.workflows else {
            return [None, Some(self.page.clone().into_any_element())];
        };
        let app: Rc<dyn Host> = Rc::new(ExampleHost(cx.weak_entity()));
        let threads = &self.shell.threads;
        let theme = cx.theme();
        let list = div()
            .flex_none()
            .w(px(280.))
            .bg(theme.sidebar)
            .border_r_1()
            .border_color(theme.sidebar_border)
            .child(WorkflowsPage::aside(&self.page));
        let list = (!self.sidebar_hidden).then(|| list.into_any_element());
        let mut listed = threads.iter();
        let thread = listed.find(|thread| Some(&thread.id) == self.thread.as_ref());
        let bar = thread.and_then(|thread| {
            let origin = step_of(thread)?;
            let bar = step_bar::step_bar(&app, workflows, origin, &thread.id, threads, cx);
            Some(v_flex().size_full().child(bar).into_any_element())
        });
        let page = bar.unwrap_or_else(|| self.page.clone().into_any_element());
        [list, Some(page)]
    }

    /// Has the first coordinator start `change` more workers, or so many of
    /// them go.
    fn staff(&mut self, change: isize, cx: &mut Context<Self>) {
        let now = Timestamp::now();
        self.came = self.came.saturating_add_signed(change);
        let mut graph = testing::asking_graph(now);
        graph.threads.extend((1..=self.came).map(|at| {
            let by = Some(testing::ASKING);
            let mut worker = testing::coordination_thread(
                &format!("more-{at}"),
                by,
                CoordinationStatus::Running,
                0,
                now,
            );
            worker.title = format!("Look into part {at}");
            worker
        }));
        testing::receive_graph(&mut self.coordination, graph);
        self.drawn(cx);
    }

    fn change(&mut self, change: impl FnOnce(&mut Workflows), cx: &mut Context<Self>) {
        if let Some(workflows) = &mut self.workflows {
            change(workflows);
        }
        self.drawn(cx);
    }

    /// Sends the command that the user's decision makes, if it makes one.
    fn send(
        &mut self,
        decide: impl FnOnce(&mut Workflows) -> Option<Command>,
        cx: &mut Context<Self>,
    ) {
        let sent = self.workflows.as_mut().and_then(|workflows| {
            let command = decide(workflows)?;
            let id = testing::send_workflow_command(workflows, command.clone())?;
            let deleted = matches!(command, Command::Delete(_)).then(|| command.run().cloned());
            Some((id, self.reply.to(&command), deleted.flatten()))
        });
        self.drawn(cx);
        let Some((id, result, deleted)) = sent else {
            return;
        };
        cx.spawn(async move |example, cx| {
            cx.background_executor().timer(ANSWERS_AFTER).await;
            // The window can have closed meanwhile.
            let _ = example.update(cx, |example, cx| {
                let mut done = None;
                example.change(|workflows| done = answer(workflows, id, result), cx);
                let open = example.workflows.as_ref().and_then(Workflows::open_run);
                if done == Some(Done::Deleted) && open.map(OpenRun::id) == deleted.as_ref() {
                    example.open(None, cx);
                }
            });
        })
        .detach();
    }

    fn drawn(&self, cx: &mut Context<Self>) {
        App::notify(cx, self.page.entity_id());
        cx.notify();
    }

    fn say(&mut self, said: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.said = said.into();
        cx.notify();
    }
}

impl thread_panel::Host for Example {
    fn show_scheduled_tasks(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.say("The app opens the scheduled tasks in the settings.", cx);
    }
}

impl thread_panel::WorkflowsHost for Example {
    fn show_workflow_step(
        &mut self,
        step: WorkflowOrigin,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open(Some(step.run_id), cx);
        if let Some(workflows) = &mut self.workflows {
            workflows.pick_step(Some(step.step));
        }
        self.page.focus_handle(cx).focus(window, cx);
        self.page.update(cx, WorkflowsPage::arrive);
    }

    fn show_step_thread(&mut self, thread: ThreadId, _: &mut Window, cx: &mut Context<Self>) {
        self.open(None, cx);
        self.thread = Some(thread);
    }
}

/// The page's way to the example.
struct ExampleHost(WeakEntity<Example>);

impl ExampleHost {
    fn update(&self, cx: &mut App, change: impl FnOnce(&mut Example, &mut Context<Example>)) {
        // The window's content outlives the page in it.
        let _ = self.0.update(cx, change);
    }
}

impl Host for ExampleHost {
    fn workflows<'a>(&self, cx: &'a App) -> Option<&'a Workflows> {
        self.0.upgrade()?.read(cx).workflows.as_ref()
    }

    fn shell<'a>(&self, cx: &'a App) -> Option<&'a Shell> {
        self.0.upgrade().map(|example| &example.read(cx).shell)
    }

    fn is_local(&self, _: &App) -> bool {
        true
    }

    fn is_on(&self, cx: &App) -> bool {
        let shown = self.0.upgrade().map(|example| example.read(cx).server);
        shown != Some(Server::Off)
    }

    fn autonomy(&self, _: &App) -> WorkflowAutonomy {
        WorkflowAutonomy::default()
    }

    fn open_setting(&self, _: &mut Window, cx: &mut App) {
        self.update(cx, |example, cx| {
            example.say("The app opens Labs in the settings.", cx)
        });
    }

    fn servers(&self, cx: &App) -> Vec<ServerChoice> {
        let shown = self.0.upgrade().map(|example| example.read(cx).server);
        let choice = |server: Server, name: &'static str| ServerChoice {
            key: name.into(),
            name: name.into(),
            active: shown == Some(server),
        };
        vec![
            choice(Server::Connected, "This Mac"),
            choice(Server::Empty, "Build machine"),
        ]
    }

    fn show_server(&self, key: &str, _: &mut Window, cx: &mut App) {
        let server = match key {
            "This Mac" => Server::Connected,
            _ => Server::Empty,
        };
        self.update(cx, |example, cx| example.connect(server, cx));
    }

    fn list_place(&self, cx: &App) -> ListPlace {
        self.0.upgrade().map_or(ListPlace::Page, |example| {
            let example = example.read(cx);
            // Without a server there is no list for the sidebar.
            match (example.workflows.is_some(), example.sidebar_hidden) {
                (false, _) => ListPlace::Page,
                (true, false) => ListPlace::Sidebar,
                (true, true) => ListPlace::Hidden,
            }
        })
    }

    fn folds<'a>(&self, cx: &'a App) -> Option<&'a Folds> {
        self.0.upgrade().map(|example| &example.read(cx).folds)
    }

    fn fold(&self, fold: Fold, open: bool, cx: &mut App) {
        self.update(cx, |example, cx| {
            example.folds.set(fold, open);
            example.drawn(cx);
        });
    }

    fn projects(&self, _: &App) -> Vec<Project> {
        vec![Project {
            key: testing::PROJECT.into(),
            name: "tern".into(),
            badge: None,
            ids: vec![ProjectId(testing::PROJECT.into())],
        }]
    }

    fn shown_thread<'a>(&self, cx: &'a App) -> Option<&'a ThreadId> {
        self.0.upgrade()?.read(cx).thread.as_ref()
    }

    fn show_page(&self, window: &mut Window, cx: &mut App) {
        self.update(cx, |example, cx| {
            example.thread = None;
            example.page.focus_handle(cx).focus(window, cx);
            example.drawn(cx);
        });
    }

    fn coordination<'a>(&self, cx: &'a App) -> Option<&'a Coordination> {
        let example = self.0.upgrade()?.read(cx);
        example.workflows.is_some().then_some(&example.coordination)
    }

    fn open_run(&self, run: Option<WorkflowRunId>, cx: &mut App) {
        self.update(cx, |example, cx| example.open(run, cx));
    }

    fn open_graph(&self, coordinator: ThreadId, cx: &mut App) {
        self.update(cx, |example, cx| {
            example.open(None, cx);
            example.coordination.open(Some(coordinator));
        });
    }

    fn pick_step(&self, step: Option<String>, cx: &mut App) {
        self.update(cx, |example, cx| {
            example.change(|workflows| workflows.pick_step(step), cx);
        });
    }

    fn reload(&self, cx: &mut App) {
        self.update(cx, |example, cx| example.connect(Server::Connected, cx));
    }

    fn load_older(&self, cx: &mut App) {
        self.update(cx, |example, cx| {
            let older = |workflows: &mut Workflows| {
                testing::load_older_workflow_runs(workflows, Timestamp::now());
            };
            example.change(older, cx);
        });
    }

    fn open_thread(&self, thread: WorkflowThread, _: &mut Window, cx: &mut App) {
        self.update(cx, |example, cx| {
            let mut steps = example.shell.threads.iter();
            // The threads of coordinators and their workers are not here.
            if steps.any(|step| step.id == thread.thread_id) {
                example.open(None, cx);
                example.thread = Some(thread.thread_id);
            } else {
                example.say(format!("The app opens {}.", thread.thread_id), cx)
            }
        });
    }

    fn close(&self, _: &mut Window, cx: &mut App) {
        self.update(cx, |example, cx| {
            example.say("The app goes back to the conversation.", cx)
        });
    }

    fn write_reason(&self, question: &WorkflowQuestionId, reason: String, cx: &mut App) {
        self.update(cx, |example, cx| {
            example.change(|workflows| workflows.write_reason(question, reason), cx);
        });
    }

    fn answer(&self, question: &WorkflowQuestionId, choice: &str, cx: &mut App) {
        self.update(cx, |example, cx| {
            example.send(|workflows| workflows.answer(question, choice), cx);
        });
    }

    fn resume(&self, run: &WorkflowRunId, cx: &mut App) {
        self.update(cx, |example, cx| {
            example.send(|workflows| workflows.resume(run), cx);
        });
    }

    fn pause(&self, run: &WorkflowRunId, cx: &mut App) {
        self.update(cx, |example, cx| {
            example.send(|workflows| workflows.pause(run), cx);
        });
    }

    fn cancel(&self, run: &WorkflowRunId, cx: &mut App) {
        self.update(cx, |example, cx| {
            example.send(|workflows| workflows.cancel(run), cx);
        });
    }

    fn pin(&self, run: &WorkflowRunId, pinned: bool, cx: &mut App) {
        self.update(cx, |example, cx| {
            example.send(|workflows| workflows.pin(run, pinned), cx);
        });
    }

    fn rename(&self, run: &WorkflowRunId, title: &str, cx: &mut App) {
        self.update(cx, |example, cx| {
            example.send(|workflows| workflows.rename(run, title), cx);
        });
    }

    fn delete(&self, run: &WorkflowRunId, threads: Vec<ThreadId>, cx: &mut App) {
        self.update(cx, |example, cx| {
            let threads: HashSet<_> = threads.into_iter().collect();
            let kept = |thread: &ThreadShell| !threads.contains(&thread.id);
            example.shell.threads.retain(kept);
            example.send(|workflows| workflows.delete(run), cx);
        });
    }

    fn is_muted(&self, run: &WorkflowRunId, cx: &App) -> bool {
        let example = self.0.upgrade();
        example.is_some_and(|example| example.read(cx).muted.contains(run))
    }

    fn toggle_mute(&self, run: &WorkflowRunId, cx: &mut App) {
        self.update(cx, |example, _| {
            if !example.muted.remove(run) {
                example.muted.insert(run.clone());
            }
        });
    }

    fn edit_agent(&self, editing: AgentEditing, cx: &mut App) {
        self.update(cx, |example, cx| {
            example.change(|workflows| workflows.edit_agent(editing), cx);
        });
    }

    fn change_agents(&self, cx: &mut App) {
        self.update(cx, |example, cx| {
            example.send(|workflows| workflows.change_agents(), cx);
        });
    }

    /// A menu in place of the app's model picker, which is another crate's.
    fn agent_picker(&self, cx: &App) -> Option<AnyElement> {
        let workflows = self.workflows(cx)?;
        let (models, picked) = (testing::models(), workflows.picked_agent().cloned());
        let named = models.iter().find(|model| {
            let picked = picked.as_ref();
            picked.is_some_and(|picked| model.is(picked))
        });
        let label = named.map_or_else(|| planned_agent(cx).into(), |model| model.name.clone());
        let example = self.0.clone();
        let picker = Button::new("agent-picker")
            .outline()
            .small()
            .label(label)
            .dropdown_caret(true)
            .disabled(!workflows.can_pick_agent())
            .dropdown_menu_with_anchor(Anchor::BottomLeft, move |menu, _, _| {
                models.iter().fold(menu, |menu, model| {
                    let (example, agent) = (example.clone(), model.selection());
                    menu.item(
                        PopupMenuItem::new(model.name.clone()).on_click(move |_, _, cx| {
                            let pick = AgentEditing::Pick(Pick::Agent(agent.clone()));
                            ExampleHost(example.clone()).edit_agent(pick, cx);
                        }),
                    )
                })
            });
        Some(picker.into_any_element())
    }

    /// The menu opens by its button alone.
    fn open_agent_picker(&self, _: bool, _: &mut Window, _: &mut App) {}

    fn dismiss(&self, command: CommandId, cx: &mut App) {
        self.update(cx, |example, cx| {
            example.change(|workflows| workflows.dismiss(command), cx);
        });
    }

    fn browse(&self, browsing: Browsing, cx: &mut App) {
        self.update(cx, |example, cx| {
            let browse = |workflows: &mut Workflows| {
                testing::browse_workflows(workflows, browsing, Timestamp::now());
            };
            example.change(browse, cx);
        });
    }

    fn follow_definitions(&self, _: &mut App) {}

    fn approve(&self, hash: &str, cx: &mut App) {
        self.update(cx, |example, cx| {
            example.send(|workflows| workflows.approve(hash), cx);
        });
    }

    fn remove_definition(&self, name: &str, cx: &mut App) {
        self.update(cx, |example, cx| {
            example.send(|workflows| workflows.remove_definition(name), cx);
        });
    }

    fn current_project(&self, _: &App) -> Option<ProjectId> {
        None
    }

    fn startable(&self, workflow: &str, cx: &mut App) -> Task<Result<Startable, Unready>> {
        let workflows = self.workflows(cx);
        let read = workflows.map_or(Err(Unready::Gone), |workflows| {
            testing::startable(workflows, workflow, Timestamp::now())
        });
        cx.spawn(async move |cx| {
            cx.background_executor().timer(ANSWERS_AFTER).await;
            read
        })
    }

    fn switch_schedule(&self, trigger: &WorkflowTriggerId, on: bool, cx: &mut App) {
        self.update(cx, |example, cx| {
            example.send(|workflows| workflows.switch_schedule(trigger, on), cx);
        });
    }

    fn delete_schedule(&self, trigger: &WorkflowTriggerId, cx: &mut App) {
        self.update(cx, |example, cx| {
            example.send(|workflows| workflows.delete_schedule(trigger), cx);
        });
    }

    fn follow_schedules(&self, _: &mut App) {}

    fn carry_out(&self, command: Command, cx: &mut App) -> Task<Result<Done, Failure>> {
        let example = self.0.clone();
        cx.spawn(async move |cx| {
            cx.background_executor().timer(ANSWERS_AFTER).await;
            let answered = example.update(cx, |example, cx| {
                let done = example.reply.to(&command)?;
                let workflows = example.workflows.as_mut().ok_or(Failure::Offline)?;
                let saved = command.trigger().is_some().then(|| {
                    let id = testing::send_workflow_command(workflows, command)?;
                    testing::take_schedule_command(workflows, id, Timestamp::now())
                });
                example.drawn(cx);
                Ok(saved.flatten().unwrap_or(done))
            });
            // The window can have closed meanwhile.
            answered.unwrap_or(Err(Failure::Unanswered))
        })
    }
}

impl Render for Example {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (workflows, coordination) = (self.workflows.as_ref(), Some(&self.coordination));
        let page = self.page.clone();
        let inspector = page.update(cx, |page, cx| {
            page.render_inspector(workflows, coordination, window, cx)
        });
        let has_inspector = page.read(cx).has_inspector();
        let thread = ThreadId(THREAD.into());
        let tasks = self.tasks.clone();
        let automations = thread_panel::automations_section(&tasks, &[], &thread, cx);
        let origin = WorkflowOrigin {
            environment_id: "home".into(),
            run_id: WorkflowRunId("run-1".into()),
            workflow: "second-opinion".into(),
            step: "compare".into(),
        };
        let workflows = self.workflows.take();
        let step = workflows
            .as_ref()
            .map(|workflows| thread_panel::workflows_section(workflows, origin, cx));
        self.workflows = workflows;
        let [sidebar, body] = self.body(cx);
        let theme = cx.theme();
        let (muted, border) = (theme.muted_foreground, theme.border);
        let heading = |title: &'static str, summary: String| {
            h_flex()
                .px(px(10.))
                .pt_2()
                .justify_between()
                .text_xs()
                .text_color(muted)
                .child(title)
                .child(summary)
        };
        let card = v_flex()
            .flex_none()
            .w(px(300.))
            .h_full()
            .p_1p5()
            .border_l_1()
            .border_color(border)
            .children(
                automations
                    .map(|(body, count)| v_flex().child(heading("Automations", count)).child(body)),
            )
            .children(
                step.map(|(body, state)| v_flex().child(heading("Workflows", state)).child(body)),
            );
        let servers = Server::ALL.map(|server| {
            Button::new(SharedString::from(format!("{server:?}")))
                .outline()
                .xsmall()
                .label(format!("{server:?}"))
                .on_click(cx.listener(move |example, _, _, cx| example.connect(server, cx)))
        });
        let replies = Reply::ALL.map(|reply| {
            Button::new(SharedString::from(format!("{reply:?}")))
                .outline()
                .xsmall()
                .selected(reply == self.reply)
                .label(format!("{reply:?}"))
                .on_click(cx.listener(move |example, _, _, cx| {
                    example.reply = reply;
                    cx.notify();
                }))
        });
        let staff = [("Worker comes", 1), ("Worker goes", -1)].map(|(label, change)| {
            Button::new(label)
                .outline()
                .xsmall()
                .label(label)
                .on_click(cx.listener(move |example, _, _, cx| example.staff(change, cx)))
        });
        let states = h_flex()
            .gap_1()
            .children(servers)
            .children(staff)
            .child(
                Button::new("panel")
                    .outline()
                    .xsmall()
                    .label("Panel")
                    .disabled(!has_inspector)
                    .on_click(move |_, _, cx| page.update(cx, WorkflowsPage::toggle_inspector)),
            )
            .child(
                Button::new("sidebar")
                    .outline()
                    .xsmall()
                    .label("Sidebar")
                    .on_click(cx.listener(|example, _, _, cx| {
                        example.sidebar_hidden = !example.sidebar_hidden;
                        cx.notify();
                    })),
            )
            .child(
                Button::new("theme")
                    .outline()
                    .xsmall()
                    .label("Theme")
                    .on_click(|_, window, cx| {
                        let mode = match cx.theme().is_dark() {
                            true => ThemeMode::Light,
                            false => ThemeMode::Dark,
                        };
                        Theme::change(mode, Some(window), cx);
                    }),
            )
            .child(
                Button::new("language")
                    .outline()
                    .xsmall()
                    .label("Language")
                    .on_click(|_, window, cx| {
                        let locale = match text::locale(cx) {
                            tern_l10n::Locale::English => tern_l10n::Locale::Korean,
                            tern_l10n::Locale::Korean => tern_l10n::Locale::English,
                        };
                        cx.set_global(ChosenLocale(Some(locale)));
                        window.refresh();
                    }),
            )
            .child(div().text_xs().text_color(muted).child(self.said.clone()));
        let controls = v_flex()
            .flex_none()
            .p_2()
            .gap_1()
            .border_b_1()
            .border_color(border)
            .child(states)
            .child(h_flex().gap_1().children(replies));
        v_flex()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(controls)
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .items_stretch()
                    .children(sidebar)
                    .child(div().flex_1().min_w_0().children(body))
                    .children(inspector.map(|inspector| {
                        let panel = div().flex_none().w(px(360.)).border_l_1();
                        panel.border_color(border).child(inspector)
                    }))
                    .child(card),
            )
    }
}

fn main() {
    gpui_kit::application()
        .with_assets(tern_ui::assets::AppAssets)
        .run(|cx| {
            gpui_kit::init(cx);
            cx.set_global(text::SystemLocale(text::system_locale()));
            cx.set_global(ChosenLocale(None));
            cx.set_global(host::Host {
                server: |_| None,
                backend: |_| None,
                task_choices,
                default_task_model: |_, _| None,
                task_model: |choice, _, _| choice.selection(),
                latest_run_thread: |_, _| None,
                open_thread: |_, _, _| {},
                default_base: |_| (None, true),
            });
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(1280.), px(800.)),
                    cx,
                ))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                tern_ui::theme::install(cx);
                Theme::sync_system_appearance(Some(window), cx);
                cx.new(|cx| Example::new(window, cx))
            })
            .unwrap_or_else(|error| {
                eprintln!(
                    "Could not open the example window. Check your display and try again. {error}"
                );
                std::process::exit(1);
            });
            cx.activate(true);
        });
}
