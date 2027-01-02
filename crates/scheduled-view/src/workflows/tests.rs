//! The page under the pointer and the keyboard, on fake runs.

use std::collections::HashSet;
use std::rc::Rc;
use std::time::Duration;

// Named, not globbed: a glob brings in the kit's `test` macro in place of the
// built-in one its expansion uses.
use gpui_kit::component::button::Button;
use gpui_kit::component::{Disableable as _, Root};
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Bounds, Context, Entity, Global,
    InteractiveElement as _, IntoElement, KeyBinding, KeyUpEvent, Keystroke, Modifiers,
    ParentElement as _, Pixels, Render, Styled as _, TestAppContext, VisualTestContext, Window,
    div, px, size,
};
use jiff::Timestamp;
use tern_backend::{ConnectionStatus, WorkflowEvent};
use tern_core::{Shared, Shell, Unique};
use tern_protocol::ids::{ProjectId, ThreadId, WorkflowRunId};
use tern_protocol::server::WorkflowAutonomy;
use tern_protocol::workflow::{WorkflowRunsSnapshot, WorkflowStartResult};
use tern_scheduled::coordination::Coordination;
use tern_scheduled::testing;
use tern_scheduled::workflows::doing::{Act, Doing, FormAnswer, FormAsks};
use tern_scheduled::workflows::launch::Unready;
use tern_scheduled::workflows::shown::{ShownWorkflows, WorkflowsOf};
use tern_scheduled::workflows::sidebar::Folds;
use tern_scheduled::workflows::state::agents::AgentEditing;
use tern_scheduled::workflows::state::{CommandId, Workflows};
use tern_scheduled::workflows::{Command, Done, Failure};

use tern_ui::Sends;
use tokio::sync::oneshot;

use super::{
    Around, CONTEXT, CloseWorkflows, Content, Drawn, Link, ListPlace, PageAsk, Project,
    WorkflowsPage,
};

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
    followed: Unique,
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
            followed: Unique::fresh(),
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

impl Fake {
    /// Which server is on screen.
    fn of(&self) -> Option<WorkflowsOf> {
        let environment = self.workflows.as_ref()?.environment();
        Some(WorkflowsOf {
            followed: self.followed,
            environment: environment.map(str::to_owned),
        })
    }

    fn shown(&self) -> Option<ShownWorkflows> {
        let coordination = self.coordination.clone().unwrap_or_else(|| {
            let mut none = Coordination::default();
            none.config(&testing::coordination_config(false));
            none
        });
        Some(ShownWorkflows {
            of: self.of()?,
            workflows: Shared::new(self.workflows.clone()?),
            coordination: Shared::new(coordination),
            steps: Shared::new(self.shell.clone()),
            muted: Shared::new(self.muted.clone()),
            is_on: self.on,
            autonomy: self.autonomy,
            thread: self.thread.clone(),
            folds: self.folds.clone(),
        })
    }

    fn change(&mut self, change: impl FnOnce(&mut Workflows)) {
        change(self.workflows.as_mut().unwrap());
    }

    /// Does what the page asked of the server `of`, as the app would.
    fn take(
        &mut self,
        (of, ask): (Option<WorkflowsOf>, PageAsk),
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if of != self.of() {
            if let PageAsk::Form { asks, answer } = ask {
                let _ = answer.send(asks.offline());
            }
            return;
        }
        match ask {
            PageAsk::Do(doing) => self.on_page(doing),
            PageAsk::Form { asks, answer } => self.form_asks(asks, answer, cx),
            PageAsk::OpenAgentPicker(open) => self.open_picker(open),
            PageAsk::ToggleMute(run) => {
                if !self.muted.remove(&run) {
                    self.muted.insert(run);
                }
            }
            PageAsk::Fold { fold, open } => self.folds.set(fold, open),
            PageAsk::OpenThread(thread) => self.asked.push(thread.thread_id.to_string()),
            PageAsk::ShowServer(_) | PageAsk::ShowPage => {}
            PageAsk::OpenSetting => self.asked.push("setting".into()),
            PageAsk::Close => self.asked.push("close".into()),
        }
        cx.notify();
    }

    fn open_picker(&mut self, open: bool) {
        self.picker_open = open;
        let editing = match open {
            true => AgentEditing::Start,
            false => AgentEditing::Stop,
        };
        self.change(|workflows| workflows.edit_agent(editing));
    }

    fn on_page(&mut self, doing: Doing) {
        let now = Timestamp::now();
        match doing {
            Doing::OpenRun(run) => self.open_run(run),
            Doing::OpenWorkers(coordinator) => {
                self.open_run(None);
                self.coordination.as_mut().unwrap().open(Some(coordinator));
            }
            Doing::PickStep(step) => self.change(|workflows| workflows.pick_step(step)),
            Doing::Reload => self.asked.push("reload".into()),
            Doing::LoadOlder => {
                self.change(|workflows| testing::load_older_workflow_runs(workflows, now));
            }
            Doing::FollowDefinitions => self.asked.push("definitions".into()),
            Doing::FollowSchedules => self.asked.push("schedules".into()),
            Doing::Browse(browsing) => {
                self.change(|workflows| testing::browse_workflows(workflows, browsing, now));
            }
            Doing::WriteReason { question, reason } => {
                self.change(|workflows| workflows.write_reason(&question, reason));
            }
            Doing::EditAgent(editing) => self.change(|workflows| workflows.edit_agent(editing)),
            Doing::Act(act) => {
                if let Act::Delete { threads, .. } = &act {
                    self.dropped = threads.clone();
                }
                self.send(|workflows| act.command(workflows));
            }
            Doing::Dismiss(command) => self.change(|workflows| workflows.dismiss(command)),
        }
    }

    fn open_run(&mut self, run: Option<WorkflowRunId>) {
        self.change(|workflows| testing::open_workflow_run(workflows, run, Timestamp::now()));
        if let Some(coordination) = &mut self.coordination {
            coordination.open(None);
        }
    }

    fn form_asks(
        &mut self,
        asks: FormAsks,
        answer: oneshot::Sender<FormAnswer>,
        cx: &mut Context<Self>,
    ) {
        let failure = self.fails.take();
        let command = match asks {
            FormAsks::Do(command) => *command,
            FormAsks::WhatItTakes(workflow) => {
                let workflows = self.workflows.as_ref().unwrap();
                let takes = match failure {
                    Some(failure) => Err(Unready::Failed(failure)),
                    None => testing::startable(workflows, &workflow, Timestamp::now()),
                };
                let _ = answer.send(FormAnswer::Takes(takes));
                return;
            }
        };
        self.carried_out.push(command.clone());
        let saves = failure.is_none() && matches!(command, Command::SaveTrigger(_));
        let workflows = self.workflows.as_mut().filter(|_| saves);
        let saving =
            workflows.and_then(|workflows| testing::send_workflow_command(workflows, command));
        cx.spawn(async move |fake, cx| {
            cx.background_executor().timer(ANSWERS_IN).await;
            let saved = fake.update(cx, |fake, cx| {
                cx.notify();
                let workflows = fake.workflows.as_mut()?;
                testing::take_schedule_command(workflows, saving?, Timestamp::now())
            });
            let started = || {
                Done::Started(WorkflowStartResult {
                    run_id: WorkflowRunId("run-1".into()),
                    started: true,
                })
            };
            let done = match failure {
                Some(failure) => Err(failure),
                None => Ok(saved.ok().flatten().unwrap_or_else(started)),
            };
            let _ = answer.send(FormAnswer::Done(done));
        })
        .detach();
    }
}

/// The way of the page and of the bar over a step to `fake` and to what they show of it.
pub(super) fn link(
    fake: &Entity<Fake>,
    content: &Entity<Content>,
    window: AnyWindowHandle,
    cx: &mut App,
) -> Rc<Link> {
    let of = fake.read(cx).of();
    let named = of.clone();
    let asks = Sends::new(
        fake.downgrade(),
        window,
        move |ask| (named.clone(), ask),
        Fake::take,
    );
    let picks = fake.clone();
    let agent_picker = move |cx: &App| {
        let fake = picks.clone();
        let button = Button::new("agent-picker")
            .debug_selector(|| "agent-picker".into())
            .label("Picker")
            .disabled(!fake.read(cx).workflows.as_ref()?.can_pick_agent())
            .on_click(move |_, _, cx| {
                fake.update(cx, |fake, cx| {
                    fake.open_picker(true);
                    cx.notify();
                });
            });
        Some(button.into_any_element())
    };
    let drawn = Rc::new(Drawn {
        agent_picker: Box::new(agent_picker),
        badge: |_, _| None,
    });
    Rc::new(Link::new(
        of,
        content.clone(),
        launcher::tasks(cx),
        asks,
        drawn,
    ))
}

/// Gives `content` what `fake` has now, as the app does after each change.
pub(super) fn show(fake: &Entity<Fake>, content: &Entity<Content>, cx: &mut App) {
    let fake = fake.read(cx);
    let (shown, list_place) = (fake.shown(), fake.list);
    content.update(cx, |content, cx| {
        content.surround(Around {
            is_local: true,
            servers: Vec::new(),
            list_place,
            projects: vec![Project {
                key: "sample".into(),
                name: "Sample project".into(),
                is_none: false,
                ids: vec![ProjectId(testing::PROJECT.into())],
            }],
            current_project: None,
        });
        content.show(shown, cx);
    });
}

/// How wide the app's right panel is, beside the page.
const PANEL: f32 = 360.;

/// How wide the app's sidebar is at its narrowest, with the 1px border that is
/// counted in it.
const SIDEBAR: f32 = 261.;

/// The page and the app's right panel, which leaves the page as wide while it is
/// put away. Left of them is the app's sidebar while that shows.
struct Beside {
    page: Entity<WorkflowsPage>,
    fake: Entity<Fake>,
    content: Entity<Content>,
}

impl Beside {
    /// Shows what `fake` has now, whose server can be another one.
    fn show(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        show(&self.fake, &self.content, cx);
        let link = link(&self.fake, &self.content, window.window_handle(), cx);
        if self.page.read(cx).app.of() != link.of() {
            self.page.update(cx, |page, cx| page.ask_by(&link, cx));
        }
    }
}

impl Render for Beside {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let panel = self
            .page
            .update(cx, |page, cx| page.render_inspector(window, cx));
        let in_sidebar = self.fake.read(cx).list == ListPlace::Sidebar;
        let aside = in_sidebar.then(|| {
            let aside = div().h_full().flex_none().w(px(SIDEBAR)).border_r_1();
            aside.child(WorkflowsPage::aside(&self.page))
        });
        let page = div().h_full().flex_1().min_w_0().child(self.page.clone());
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
    on_server("there", testing::shaped_workflows(Timestamp::now()))
}

/// The runs of `other` as those of the server `environment`, with its workflows and schedules.
fn on_server(environment: &str, mut other: Workflows) -> Workflows {
    let now = Timestamp::now();
    let config = serde_json::json!({
        "providers": [],
        "environment": {
            "environmentId": environment,
            "capabilities": {
                "workflows": true,
                "workflowDefinitions": true,
                "workflowRunEditing": true,
            },
        },
    });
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
    beside: Entity<Beside>,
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
        let mut made = None;
        // The dialogs are drawn by the window's root.
        let (_, cx) = cx.add_window_view(|window, cx| {
            let content = cx.new(|_| Content::default());
            let link = link(&fake, &content, window.window_handle(), cx);
            let page = cx.new(|cx| WorkflowsPage::new(link, window, cx));
            page.read(cx).focus.clone().focus(window, cx);
            let beside = cx.new(|cx| {
                let mut beside = Beside {
                    page: page.clone(),
                    fake: fake.clone(),
                    content,
                };
                beside.show(window, cx);
                cx.observe_in(&fake, window, |beside: &mut Beside, _, window, cx| {
                    beside.show(window, cx);
                })
                .detach();
                beside
            });
            made = Some((page, beside.clone()));
            Root::new(beside, window, cx)
        });
        let (page, beside) = made.unwrap();
        let mut shown = Self {
            fake,
            away: None,
            page,
            beside,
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

    /// Has the server send what `change` makes of it, and draws one frame of that.
    fn first_frame(&mut self, change: impl FnOnce(&mut Fake), arrives: bool) {
        let (page, fake, beside) = (self.page.clone(), self.fake.clone(), self.beside.clone());
        self.cx.update(|window, cx| {
            fake.update(cx, |fake, _| change(fake));
            beside.update(cx, |beside, cx| beside.show(window, cx));
            if arrives {
                page.update(cx, WorkflowsPage::arrive);
            }
            window.draw(cx).clear(cx);
        });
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
            launcher::show_offered(cx);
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
