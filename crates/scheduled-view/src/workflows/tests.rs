//! The page under the pointer and the keyboard, on fake runs.

use std::collections::HashSet;
use std::rc::Rc;
use std::time::Duration;

// Named, not globbed: a glob brings in the kit's `test` macro in place of the
// built-in one its expansion uses.
use gpui_kit::component::button::Button;
use gpui_kit::component::{Disableable as _, Root};
use gpui_kit::{
    AnyElement, App, AppContext as _, Bounds, Context, Entity, Global, InteractiveElement as _,
    IntoElement, KeyBinding, KeyUpEvent, Keystroke, Modifiers, ParentElement as _, Pixels, Render,
    Styled as _, Task, TestAppContext, VisualTestContext, Window, div, px, size,
};
use jiff::Timestamp;
use tern_backend::{ConnectionStatus, WorkflowEvent};
use tern_core::Shell;
use tern_protocol::ids::{
    ProjectId, ThreadId, WorkflowQuestionId, WorkflowRunId, WorkflowTriggerId,
};
use tern_protocol::server::WorkflowAutonomy;
use tern_protocol::workflow::{WorkflowRunsSnapshot, WorkflowStartResult, WorkflowThread};
use tern_scheduled::coordination::Coordination;
use tern_scheduled::testing;
use tern_scheduled::workflows::launch::{Startable, Unready};
use tern_scheduled::workflows::sidebar::{Fold, Folds};
use tern_scheduled::workflows::state::agents::AgentEditing;
use tern_scheduled::workflows::state::library::Browsing;
use tern_scheduled::workflows::state::{CommandId, Workflows};
use tern_scheduled::workflows::{Command, Done, Failure};

use super::{CONTEXT, CloseWorkflows, Host, ListPlace, Project, ServerChoice, WorkflowsPage};

mod agents;
mod aside;
mod coordination;
mod edits;
mod fan_out;
mod first_frame;
mod flow;
mod heading;
mod launcher;
mod library;
pub(super) mod menus;
mod question;
mod schedules;
mod search;
mod step_bar;

/// How long the server takes to answer a form.
const ANSWERS_IN: Duration = Duration::from_millis(50);

/// The app's side of the page.
pub(super) struct Fake {
    pub(super) workflows: Option<Workflows>,
    shell: Shell,
    /// The threads agents started, on a server that says them.
    coordination: Option<Coordination>,
    on: bool,
    autonomy: WorkflowAutonomy,
    /// What the page asked of the app beside its runs.
    asked: Vec<String>,
    /// Whether the app's model picker is open.
    picker_open: bool,
    /// What went to the server, oldest first.
    pub(super) sent: Vec<(CommandId, Command)>,
    /// What a form sent, and why the next thing it asks or sends fails.
    carried_out: Vec<Command>,
    fails: Option<Failure>,
    /// The runs the user muted, and the threads that go with one they deleted.
    muted: HashSet<WorkflowRunId>,
    pub(super) dropped: Vec<ThreadId>,
    /// The app's sidebar shows only while it has the page's list.
    list: ListPlace,
    folds: Folds,
    /// The thread under the page.
    thread: Option<ThreadId>,
}

impl Fake {
    pub(super) fn new(workflows: Option<Workflows>) -> Self {
        let mut threads = testing::step_threads(Timestamp::now());
        for thread in &mut threads {
            thread.worktree_path = Some(format!("/work/{}", thread.id));
        }
        Self {
            workflows,
            shell: Shell {
                threads,
                ..Shell::default()
            },
            coordination: None,
            on: true,
            autonomy: WorkflowAutonomy::default(),
            asked: Vec::new(),
            picker_open: false,
            sent: Vec::new(),
            carried_out: Vec::new(),
            fails: None,
            muted: HashSet::new(),
            dropped: Vec::new(),
            list: ListPlace::Page,
            folds: Folds::default(),
            thread: None,
        }
    }

    fn send(&mut self, command: impl FnOnce(&mut Workflows) -> Option<Command>) {
        let workflows = self.workflows.as_mut().unwrap();
        let Some(command) = command(workflows) else {
            return;
        };
        let sent = testing::send_workflow_command(workflows, command.clone());
        self.sent.extend(sent.map(|id| (id, command)));
    }
}

pub(super) struct FakeHost(pub(super) Entity<Fake>);

impl FakeHost {
    fn update(&self, cx: &mut App, change: impl FnOnce(&mut Fake)) {
        self.0.update(cx, |fake, cx| {
            change(fake);
            cx.notify();
        });
    }

    fn change(&self, cx: &mut App, change: impl FnOnce(&mut Workflows)) {
        self.update(cx, |fake| change(fake.workflows.as_mut().unwrap()));
    }
}

impl Host for FakeHost {
    fn workflows<'a>(&self, cx: &'a App) -> Option<&'a Workflows> {
        self.0.read(cx).workflows.as_ref()
    }

    fn shell<'a>(&self, cx: &'a App) -> Option<&'a Shell> {
        Some(&self.0.read(cx).shell)
    }

    fn is_local(&self, _: &App) -> bool {
        true
    }

    fn is_on(&self, cx: &App) -> bool {
        self.0.read(cx).on
    }

    fn autonomy(&self, cx: &App) -> WorkflowAutonomy {
        self.0.read(cx).autonomy
    }

    fn open_setting(&self, _: &mut Window, cx: &mut App) {
        self.update(cx, |fake| fake.asked.push("setting".into()));
    }

    fn servers(&self, _: &App) -> Vec<ServerChoice> {
        Vec::new()
    }

    fn show_server(&self, _: &str, _: &mut Window, _: &mut App) {}

    fn list_place(&self, cx: &App) -> ListPlace {
        self.0.read(cx).list
    }

    fn folds<'a>(&self, cx: &'a App) -> Option<&'a Folds> {
        Some(&self.0.read(cx).folds)
    }

    fn fold(&self, fold: Fold, open: bool, cx: &mut App) {
        self.update(cx, |fake| fake.folds.set(fold, open));
    }

    fn projects(&self, _: &App) -> Vec<Project> {
        vec![Project {
            key: "sample".into(),
            name: "Sample project".into(),
            badge: None,
            ids: vec![ProjectId(testing::PROJECT.into())],
        }]
    }

    fn shown_thread<'a>(&self, cx: &'a App) -> Option<&'a ThreadId> {
        self.0.read(cx).thread.as_ref()
    }

    fn show_page(&self, _: &mut Window, _: &mut App) {}

    fn coordination<'a>(&self, cx: &'a App) -> Option<&'a Coordination> {
        self.0.read(cx).coordination.as_ref()
    }

    fn open_run(&self, run: Option<WorkflowRunId>, cx: &mut App) {
        self.update(cx, |fake| {
            let workflows = fake.workflows.as_mut().unwrap();
            testing::open_workflow_run(workflows, run, Timestamp::now());
            if let Some(coordination) = &mut fake.coordination {
                coordination.open(None);
            }
        });
    }

    fn open_graph(&self, coordinator: ThreadId, cx: &mut App) {
        self.open_run(None, cx);
        self.update(cx, |fake| {
            fake.coordination.as_mut().unwrap().open(Some(coordinator))
        });
    }

    fn pick_step(&self, step: Option<String>, cx: &mut App) {
        self.change(cx, |workflows| workflows.pick_step(step));
    }

    fn reload(&self, cx: &mut App) {
        self.update(cx, |fake| fake.asked.push("reload".into()));
    }

    fn load_older(&self, cx: &mut App) {
        self.change(cx, |workflows| {
            testing::load_older_workflow_runs(workflows, Timestamp::now())
        });
    }

    fn open_thread(&self, thread: WorkflowThread, _: &mut Window, cx: &mut App) {
        self.update(cx, |fake| fake.asked.push(thread.thread_id.to_string()));
    }

    fn close(&self, _: &mut Window, cx: &mut App) {
        self.update(cx, |fake| fake.asked.push("close".into()));
    }

    fn write_reason(&self, question: &WorkflowQuestionId, reason: String, cx: &mut App) {
        self.change(cx, |workflows| workflows.write_reason(question, reason));
    }

    fn answer(&self, question: &WorkflowQuestionId, choice: &str, cx: &mut App) {
        self.update(cx, |fake| {
            fake.send(|workflows| workflows.answer(question, choice))
        });
    }

    fn resume(&self, run: &WorkflowRunId, cx: &mut App) {
        self.update(cx, |fake| fake.send(|workflows| workflows.resume(run)));
    }

    fn pause(&self, run: &WorkflowRunId, cx: &mut App) {
        self.update(cx, |fake| fake.send(|workflows| workflows.pause(run)));
    }

    fn cancel(&self, run: &WorkflowRunId, cx: &mut App) {
        self.update(cx, |fake| fake.send(|workflows| workflows.cancel(run)));
    }

    fn pin(&self, run: &WorkflowRunId, pinned: bool, cx: &mut App) {
        self.update(cx, |fake| fake.send(|workflows| workflows.pin(run, pinned)));
    }

    fn rename(&self, run: &WorkflowRunId, title: &str, cx: &mut App) {
        self.update(cx, |fake| {
            fake.send(|workflows| workflows.rename(run, title))
        });
    }

    fn delete(&self, run: &WorkflowRunId, threads: Vec<ThreadId>, cx: &mut App) {
        self.update(cx, |fake| {
            fake.dropped = threads;
            fake.send(|workflows| workflows.delete(run));
        });
    }

    fn is_muted(&self, run: &WorkflowRunId, cx: &App) -> bool {
        self.0.read(cx).muted.contains(run)
    }

    fn toggle_mute(&self, run: &WorkflowRunId, cx: &mut App) {
        self.update(cx, |fake| {
            if !fake.muted.remove(run) {
                fake.muted.insert(run.clone());
            }
        });
    }

    fn edit_agent(&self, editing: AgentEditing, cx: &mut App) {
        self.change(cx, |workflows| workflows.edit_agent(editing));
    }

    fn change_agents(&self, cx: &mut App) {
        self.update(cx, |fake| fake.send(|workflows| workflows.change_agents()));
    }

    fn agent_picker(&self, cx: &App) -> Option<AnyElement> {
        let fake = self.0.clone();
        let button = Button::new("agent-picker")
            .debug_selector(|| "agent-picker".into())
            .label("Picker")
            .disabled(!self.workflows(cx)?.can_pick_agent())
            .on_click(move |_, window, cx| {
                FakeHost(fake.clone()).open_agent_picker(true, window, cx);
            });
        Some(button.into_any_element())
    }

    fn open_agent_picker(&self, open: bool, _: &mut Window, cx: &mut App) {
        self.update(cx, |fake| {
            fake.picker_open = open;
            let editing = match open {
                true => AgentEditing::Start,
                false => AgentEditing::Stop,
            };
            fake.workflows.as_mut().unwrap().edit_agent(editing);
        });
    }

    fn dismiss(&self, command: CommandId, cx: &mut App) {
        self.change(cx, |workflows| workflows.dismiss(command));
    }

    fn browse(&self, browsing: Browsing, cx: &mut App) {
        self.change(cx, |workflows| {
            testing::browse_workflows(workflows, browsing, Timestamp::now())
        });
    }

    fn follow_definitions(&self, cx: &mut App) {
        self.update(cx, |fake| fake.asked.push("definitions".into()));
    }

    fn approve(&self, hash: &str, cx: &mut App) {
        self.update(cx, |fake| fake.send(|workflows| workflows.approve(hash)));
    }

    fn remove_definition(&self, name: &str, cx: &mut App) {
        self.update(cx, |fake| {
            fake.send(|workflows| workflows.remove_definition(name))
        });
    }

    fn current_project(&self, _: &App) -> Option<ProjectId> {
        None
    }

    fn startable(&self, workflow: &str, cx: &mut App) -> Task<Result<Startable, Unready>> {
        if let Some(failure) = self.0.update(cx, |fake, _| fake.fails.take()) {
            return Task::ready(Err(Unready::Failed(failure)));
        }
        let workflows = self.0.read(cx).workflows.as_ref().unwrap();
        Task::ready(testing::startable(workflows, workflow, Timestamp::now()))
    }

    fn switch_schedule(&self, trigger: &WorkflowTriggerId, on: bool, cx: &mut App) {
        self.update(cx, |fake| {
            fake.send(|workflows| workflows.switch_schedule(trigger, on))
        });
    }

    fn delete_schedule(&self, trigger: &WorkflowTriggerId, cx: &mut App) {
        self.update(cx, |fake| {
            fake.send(|workflows| workflows.delete_schedule(trigger))
        });
    }

    fn follow_schedules(&self, cx: &mut App) {
        self.update(cx, |fake| fake.asked.push("schedules".into()));
    }

    fn carry_out(&self, command: Command, cx: &mut App) -> Task<Result<Done, Failure>> {
        let (failure, saving) = self.0.update(cx, |fake, _| {
            fake.carried_out.push(command.clone());
            let failure = fake.fails.take();
            let saves = failure.is_none() && matches!(command, Command::SaveTrigger(_));
            let workflows = fake.workflows.as_mut().filter(|_| saves);
            let saving =
                workflows.and_then(|workflows| testing::send_workflow_command(workflows, command));
            (failure, saving)
        });
        let fake = self.0.clone();
        cx.spawn(async move |cx| {
            cx.background_executor().timer(ANSWERS_IN).await;
            if let Some(failure) = failure {
                return Err(failure);
            }
            let saved = fake.update(cx, |fake, cx| {
                cx.notify();
                let workflows = fake.workflows.as_mut()?;
                testing::take_schedule_command(workflows, saving?, Timestamp::now())
            });
            Ok(saved.unwrap_or_else(|| {
                Done::Started(WorkflowStartResult {
                    run_id: WorkflowRunId("run-1".into()),
                    started: true,
                })
            }))
        })
    }
}

/// How wide the app's right panel is, beside the page.
const PANEL: f32 = 360.;

/// How wide the app's sidebar is at its narrowest, with the 1px border that is
/// counted in it.
const SIDEBAR: f32 = 261.;

/// The page and the app's right panel, which leaves the page as wide while it is
/// put away. Left of them is the app's sidebar while that shows.
struct Beside(Entity<WorkflowsPage>, Entity<Fake>);

impl Render for Beside {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // As in the app, no one else reads what the page gets here.
        let panel = self.1.update(cx, |fake, cx| {
            let (workflows, coordination) = (fake.workflows.as_ref(), fake.coordination.as_ref());
            self.0.update(cx, |page, cx| {
                page.render_inspector(workflows, coordination, window, cx)
            })
        });
        let in_sidebar = self.1.read(cx).list == ListPlace::Sidebar;
        let aside = in_sidebar.then(|| {
            let aside = div().h_full().flex_none().w(px(SIDEBAR)).border_r_1();
            aside.child(WorkflowsPage::aside(&self.0))
        });
        let page = div().h_full().flex_1().min_w_0().child(self.0.clone());
        let panel = div().h_full().flex_none().w(px(PANEL)).children(panel);
        let row = div().flex().size_full().children(aside);
        row.child(page).child(panel)
    }
}

/// The address of the server on screen.
struct OnScreen(&'static str);

impl Global for OnScreen {}

/// Another server, which has the same runs, workflows and schedules.
pub(super) fn other_server() -> Workflows {
    let now = Timestamp::now();
    let config = serde_json::json!({
        "providers": [],
        "environment": {
            "environmentId": "there",
            "capabilities": {
                "workflows": true,
                "workflowDefinitions": true,
                "workflowRunEditing": true,
            },
        },
    });
    let mut other = testing::shaped_workflows(now);
    other.config(&serde_json::from_value(config).unwrap());
    let definitions = Box::new(testing::workflow_definitions(now));
    other.receive(WorkflowEvent::Definitions(definitions));
    let schedules = Box::new(testing::workflow_schedules(now));
    other.receive(WorkflowEvent::Triggers(schedules));
    other
}

/// The page `width` wide in a window, focused as the app opens it.
struct Shown<'a> {
    fake: Entity<Fake>,
    /// What the server has that is not on screen, once there are two.
    away: Option<Workflows>,
    page: Entity<WorkflowsPage>,
    cx: &'a mut VisualTestContext,
}

impl<'a> Shown<'a> {
    fn new(width: f32, workflows: Option<Workflows>, cx: &'a mut TestAppContext) -> Self {
        let fake = cx.update(|cx| {
            gpui_kit::init(cx);
            // The app's own shortcut (`workflows.close`).
            cx.bind_keys([KeyBinding::new("escape", CloseWorkflows, Some(CONTEXT))]);
            cx.set_global(OnScreen("ws://home"));
            cx.new(|_| Fake::new(workflows))
        });
        let host = Rc::new(FakeHost(fake.clone()));
        let mut page = None;
        // The dialogs are drawn by the window's root.
        let (_, cx) = cx.add_window_view(|window, cx| {
            let shown = cx.new(|cx| WorkflowsPage::new(host, window, cx));
            shown.read(cx).focus.clone().focus(window, cx);
            page = Some(shown.clone());
            let beside = cx.new(|_| Beside(shown, fake.clone()));
            Root::new(beside, window, cx)
        });
        let page = page.unwrap();
        page.update(cx, |_, cx| {
            cx.observe(&fake, |_, _, cx| cx.notify()).detach();
        });
        let mut shown = Self {
            fake,
            away: None,
            page,
            cx,
        };
        shown.resize(width, 500.);
        shown
    }

    /// The page `width` wide, where `run` was opened, a run of some shape.
    fn at(width: f32, run: &str, cx: &'a mut TestAppContext) -> Self {
        let now = Timestamp::now();
        let mut shown = Self::new(width, Some(testing::shaped_workflows(now)), cx);
        let run = Some(WorkflowRunId(run.into()));
        shown.change(|workflows| testing::open_workflow_run(workflows, run, now));
        shown
    }

    /// Gives the page another size.
    fn resize(&mut self, width: f32, height: f32) {
        let list = self.fake.read_with(self.cx, |fake, _| fake.list);
        let beside = match list {
            ListPlace::Sidebar => PANEL + SIDEBAR,
            ListPlace::Page | ListPlace::Hidden => PANEL,
        };
        self.cx
            .simulate_resize(size(px(width + beside), px(height)));
        self.draw();
    }

    /// Draws until what the page measured and put off is taken in.
    fn draw(&mut self) {
        for _ in 0..3 {
            self.cx.update(|window, cx| window.draw(cx).clear(cx));
            self.cx.run_until_parked();
        }
    }

    /// Puts another server on screen, which has all the same, or the first one
    /// again.
    fn switch_server(&mut self) {
        let mut next = self.away.take().unwrap_or_else(other_server);
        self.cx.update(|_, cx| {
            let shown = cx.global_mut::<OnScreen>();
            shown.0 = match shown.0 {
                "ws://home" => "ws://there",
                _ => "ws://home",
            };
        });
        self.fake.update(self.cx, |fake, _| {
            for thread in &mut fake.shell.threads {
                let of_run = thread.workflow_run.as_mut().unwrap();
                of_run.environment_id = next.environment().unwrap().into();
            }
        });
        self.change(|workflows| std::mem::swap(workflows, &mut next));
        self.away = Some(next);
    }

    fn change(&mut self, change: impl FnOnce(&mut Workflows)) {
        self.fake.update(self.cx, |fake, cx| {
            change(fake.workflows.as_mut().unwrap());
            cx.notify();
        });
        self.draw();
    }

    fn press(&mut self, keys: &'static str) {
        for key in keys.split(' ') {
            self.cx.simulate_keystrokes(key);
            // A focused row is pressed once the key is let go.
            self.cx.simulate_event(KeyUpEvent {
                keystroke: Keystroke::parse(key).unwrap(),
            });
            self.draw();
        }
    }

    fn click(&mut self, selector: &'static str) {
        let bounds = self.cx.debug_bounds(selector);
        let center = bounds.unwrap_or_else(|| panic!("no {selector}")).center();
        self.cx.simulate_click(center, Modifiers::default());
        self.draw();
    }

    /// Opens the app's right panel, or puts it away.
    fn toggle_panel(&mut self) {
        self.page.update(self.cx, WorkflowsPage::toggle_inspector);
        self.draw();
    }

    /// Whether there is anything for that panel.
    fn has_panel(&mut self) -> bool {
        self.page.read_with(self.cx, |page, _| page.has_inspector())
    }

    /// Where what is beside the flow shows, which scrolls by itself.
    fn beside_flow(&mut self) -> Bounds<Pixels> {
        self.page
            .read_with(self.cx, |page, _| page.inspector.scroll().bounds())
    }

    /// Goes on with Tab to the button or the field `selector`.
    fn tab_to(&mut self, selector: &'static str) {
        let reached = (0..60).any(|_| {
            self.press("tab");
            let at = self.cx.debug_bounds(selector);
            at.is_some() && self.focused() == at
        });
        assert!(reached, "Tab does not come to {selector}");
    }

    /// Where the button or the field is that has the focus, as far as the open
    /// run has one.
    fn focused(&mut self) -> Option<Bounds<Pixels>> {
        let page = self.page.clone();
        self.cx.update(|window, cx| {
            let page = page.read(cx);
            let mut stops = [&page.stops, &page.fixed].into_iter();
            stops.find_map(|stops| Some(stops.focused(window, cx)?.1))
        })
    }

    fn shows(&mut self, selector: &'static str) -> bool {
        self.cx.debug_bounds(selector).is_some()
    }

    /// The numbers of the runs the list shows.
    fn listed(&mut self) -> Vec<usize> {
        const ROWS: [&str; 7] = [
            "workflow-run-run-1",
            "workflow-run-run-2",
            "workflow-run-run-3",
            "workflow-run-run-4",
            "workflow-run-run-5",
            "workflow-run-run-6",
            "workflow-run-run-7",
        ];
        (1..=7).filter(|run| self.shows(ROWS[run - 1])).collect()
    }

    fn open_run(&mut self) -> Option<String> {
        self.fake.read_with(self.cx, |fake, _| {
            let open = fake.workflows.as_ref()?.open_run()?;
            Some(open.id().to_string())
        })
    }

    /// The step picked in the open run.
    fn picked(&mut self) -> Option<String> {
        self.fake.read_with(self.cx, |fake, _| {
            let open = fake.workflows.as_ref()?.open_run()?;
            open.step().map(str::to_owned)
        })
    }

    fn sent(&mut self) -> Vec<Command> {
        self.fake.read_with(self.cx, |fake, _| {
            let sent = fake.sent.iter();
            sent.map(|(_, command)| command.clone()).collect()
        })
    }

    /// How the server answers the last command.
    fn answered(&mut self, result: Result<Done, Failure>) {
        let command = self.fake.read_with(self.cx, |fake, _| {
            let (command, _) = fake.sent.last().expect("nothing was sent");
            *command
        });
        self.change(|workflows| {
            testing::answer_workflow_command(workflows, command, result);
        });
    }

    fn asked(&mut self) -> Vec<String> {
        self.fake
            .update(self.cx, |fake, _| std::mem::take(&mut fake.asked))
    }
}

fn loaded() -> Option<Workflows> {
    Some(testing::workflows(Timestamp::now()))
}

const PROJECT: &str = "workflow-fold-project-sample";
const SCHEDULES: &str = "workflow-fold-schedules";
const ENDED: &str = "workflow-fold-ended";

#[gpui_kit::test]
fn what_goes_on_is_under_its_project_and_what_ended_is_folded(cx: &mut TestAppContext) {
    let mut shown = Shown::new(1000., loaded(), cx);
    shown.resize(1000., 1200.);
    assert_eq!(shown.listed(), [1, 2, 3]);
    let top = |shown: &mut Shown, run| shown.cx.debug_bounds(run).unwrap().top();
    // What needs the user is over what is under way.
    let rows = [
        "workflow-run-run-1",
        "workflow-run-run-3",
        "workflow-run-run-2",
    ];
    assert!(rows.map(|run| top(&mut shown, run)).is_sorted());
    shown.click(ENDED);
    assert_eq!(shown.listed(), [1, 2, 3, 4, 5]);
    shown.click(PROJECT);
    assert_eq!(shown.listed(), [4, 5]);
}

#[gpui_kit::test]
fn left_and_right_fold_what_is_under_a_line(cx: &mut TestAppContext) {
    const THREAD: &str = "sidebar-step-thread-first-answer";
    let mut shown = Shown::new(1000., loaded(), cx);
    shown.resize(1000., 1200.);
    // The first run, whose threads show.
    shown.press("down left");
    assert!(!shown.shows(THREAD) && shown.shows("workflow-run-run-1"));
    shown.press("right");
    assert!(shown.shows(THREAD));
    // From a thread to its run, and from there to the project, which folds.
    shown.press("down left left left");
    assert_eq!(shown.listed(), [1, 2, 3]);
    assert!(!shown.shows(THREAD));
    shown.press("left");
    assert!(shown.listed().is_empty());
    shown.press("right down enter");
    assert_eq!(shown.open_run().as_deref(), Some("run-1"));
}

#[gpui_kit::test]
fn the_arrows_move_through_the_runs_and_enter_opens_one(cx: &mut TestAppContext) {
    let mut shown = Shown::new(1000., loaded(), cx);
    // Past the threads of the first run's steps.
    shown.press("down left down");
    assert_eq!(shown.open_run(), None);
    shown.press("enter");
    assert_eq!(shown.open_run().as_deref(), Some("run-3"));
    assert!(shown.shows("workflow-step-second-answer"));
    // The list is still there, and the row still has the keys.
    shown.press("up enter");
    assert_eq!(shown.open_run().as_deref(), Some("run-1"));
    shown.press("escape");
    assert_eq!(shown.asked(), ["close"]);
}

#[gpui_kit::test]
fn a_focused_row_that_goes_leaves_the_keys_on_the_page(cx: &mut TestAppContext) {
    let mut shown = Shown::new(1000., loaded(), cx);
    shown.press("down");
    let mut runs = testing::workflow_runs(Timestamp::now());
    runs.revision += 1;
    runs.runs.retain(|run| run.run_id.as_str() != "run-1");
    shown.change(|workflows| workflows.receive(WorkflowEvent::Runs(Box::new(runs))));
    assert_eq!(shown.listed(), [2, 3]);
    shown.press("down enter");
    assert_eq!(shown.open_run().as_deref(), Some("run-3"));
}

#[gpui_kit::test]
fn a_narrow_page_shows_the_list_or_the_run(cx: &mut TestAppContext) {
    let mut shown = Shown::new(500., loaded(), cx);
    shown.click("workflow-run-run-1");
    assert!(shown.listed().is_empty());
    assert!(shown.shows("workflow-run-title"));
    // The arrows are on the steps now.
    shown.press("down enter");
    assert_eq!(shown.picked().as_deref(), Some("first-answer"));

    shown.press("escape");
    assert_eq!(shown.listed(), [1, 2, 3]);
    assert!(shown.asked().is_empty());
    shown.press("escape");
    assert_eq!(shown.asked(), ["close"]);

    // With room for both again, the run stands beside the list.
    shown.click("workflow-run-run-1");
    shown.resize(1000., 500.);
    assert_eq!(shown.listed(), [1, 2, 3]);
    assert!(shown.shows("workflow-run-title"));
}

#[gpui_kit::test]
fn a_run_opened_at_a_step_shows_that_step(cx: &mut TestAppContext) {
    // The run shows before the server sent it, as when its step's thread is
    // the first thing the user opens.
    let mut shown = Shown::new(1000., Some(Workflows::default()), cx);
    shown.change(|workflows| {
        let run = Some(WorkflowRunId("run-1".into()));
        testing::open_workflow_run(workflows, run, Timestamp::now());
        workflows.pick_step(Some("decide".into()));
    });
    // Its row is focused, so the next arrow goes on from it.
    shown.press("up enter");
    assert_eq!(shown.picked().as_deref(), Some("compare"));
    // A picked step is let go of the way it was picked.
    shown.press("enter");
    assert_eq!(shown.picked(), None);

    // Opened from elsewhere, a run that ended is in the list too.
    shown.change(|workflows| {
        *workflows = testing::workflows(Timestamp::now());
        let run = Some(WorkflowRunId("run-4".into()));
        testing::open_workflow_run(workflows, run, Timestamp::now());
    });
    shown.page.update(shown.cx, WorkflowsPage::arrive);
    shown.draw();
    assert_eq!(shown.listed(), [1, 2, 3, 4, 5]);
}

#[gpui_kit::test]
fn older_runs_come_at_the_end_of_what_ended(cx: &mut TestAppContext) {
    let mut shown = Shown::new(1000., loaded(), cx);
    // Tall enough for the end of the list.
    shown.resize(1000., 1200.);
    assert!(!shown.shows("workflows-older"));
    shown.click(ENDED);
    shown.click("workflows-older");
    assert_eq!(shown.listed(), [1, 2, 3, 4, 5, 6, 7]);
    assert!(!shown.shows("workflows-older"));
}

#[gpui_kit::test]
fn the_page_says_why_there_are_no_runs_or_why_they_may_be_old(cx: &mut TestAppContext) {
    let mut shown = Shown::new(1000., Some(Workflows::default()), cx);
    let said = |shown: &mut Shown| {
        (
            shown.shows("workflows-state"),
            shown.shows("workflows-notice"),
            !shown.listed().is_empty(),
        )
    };
    assert_eq!(said(&mut shown), (false, false, false), "loading");
    let gone = ConnectionStatus::Disconnected("The network went.".into());
    shown.change(|workflows| workflows.status(&gone));
    assert_eq!(said(&mut shown), (true, false, false));
    shown.change(|workflows| {
        workflows.status(&ConnectionStatus::Connected);
        workflows.receive(WorkflowEvent::Runs(Box::new(WorkflowRunsSnapshot {
            revision: 1,
            workflows: Vec::new(),
            runs: Vec::new(),
            history: None,
            history_revision: 0,
            questions: Vec::new(),
        })));
    });
    assert_eq!(said(&mut shown), (true, false, false));
    shown.change(|workflows| *workflows = testing::workflows(Timestamp::now()));
    shown.page.update(shown.cx, WorkflowsPage::arrive);
    shown.draw();
    assert_eq!(said(&mut shown), (false, false, true));
    shown.change(|workflows| workflows.status(&gone));
    assert_eq!(said(&mut shown), (false, true, true));
}

#[gpui_kit::test]
fn the_page_says_that_workflows_are_off_and_leads_to_the_switch(cx: &mut TestAppContext) {
    let turn = |shown: &mut Shown, on| {
        shown.fake.update(shown.cx, |fake, cx| {
            fake.on = on;
            cx.notify();
        });
        shown.draw();
    };

    let mut shown = Shown::new(1000., loaded(), cx);
    assert!(!shown.shows("workflows-notice"));
    // Runs from before stay, with why they do not go on.
    turn(&mut shown, false);
    assert!(shown.shows("workflows-notice") && !shown.listed().is_empty());
    shown.click("workflows-setting");
    assert_eq!(shown.asked(), ["setting"]);

    // Without any, the page says it in their place, once.
    shown.change(|workflows| {
        let mut runs = testing::workflow_runs(Timestamp::now());
        runs.runs.clear();
        runs.questions.clear();
        *workflows = Workflows::default();
        workflows.status(&ConnectionStatus::Connected);
        workflows.receive(WorkflowEvent::Runs(Box::new(runs)));
    });
    assert!(shown.shows("workflows-state") && !shown.shows("workflows-notice"));
    shown.click("workflows-setting");
    assert_eq!(shown.asked(), ["setting"]);
    turn(&mut shown, true);
    assert!(shown.shows("workflows-state") && !shown.shows("workflows-setting"));
}
