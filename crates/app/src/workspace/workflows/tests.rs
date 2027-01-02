use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use gpui_kit::component::WindowExt as _;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    App, Bounds, Context, Entity, MouseButton, OwnedMenuItem, Pixels, TestAppContext,
    VisualTestContext, Window,
};
use jiff::Timestamp;
use serde_json::json;
use tern_backend::{Backend, ConnectionStatus, Event, Recorded, WorkflowEvent};
use tern_connections::servers::ServerKey;
use tern_core::Shell;
use tern_l10n::Locale;
use tern_protocol::command::Command;
use tern_protocol::ids::{ThreadId, WorkflowQuestionId, WorkflowRunId};
use tern_protocol::shell::{ThreadShell, WorkflowOrigin};
use tern_protocol::workflow::WorkflowRunRef;
use tern_scheduled::testing::{subagent_thread, workflow_run, workflow_runs};
use tern_scheduled::workflows::doing::{Act, Doing};
use tern_scheduled::workflows::server::{Answer, Answered};
use tern_scheduled::workflows::{Command as Request, Done, Failure};
use tern_scheduled_view::thread_panel::{Host as _, WorkflowsHost as _};
use tern_scheduled_view::workflows::PageAsk;
use tern_sidebar_view::footer::{Page, Shown};
use tern_ui::text::ChosenLocale;

use crate::state::WorkflowsChange;
use crate::workspace::test_support::{
    self, SERVER, open_window, receive_workflows, turn_workflows,
};
use crate::workspace::{Links, Workspace, thread_title};
use crate::{OpenWorkflows, keymap};

const OTHER: &str = "wss://other.invalid";

fn run(test: &str) {
    test_support::run_in_scratch(&format!("{}::{test}", module_path!()));
}

/// The run and the step the thread `a` works for.
fn step() -> WorkflowOrigin {
    WorkflowOrigin {
        environment_id: "home".into(),
        run_id: WorkflowRunId("run-1".into()),
        workflow: "second-opinion".into(),
        step: "compare".into(),
    }
}

/// Makes `thread` the thread of `step`.
fn make_step(thread: &mut ThreadShell, step: WorkflowOrigin) {
    thread.lineage.workflow_step = Some(true);
    thread.workflow_run = Some(step);
}

/// A window on the thread `a`, a step of a run of its server, beside a second
/// server.
fn open_on_step(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut VisualTestContext) {
    let (workspace, cx) = open_window(cx);
    cx.update(|_, cx| {
        workspace.update(cx, |this, cx| {
            this.change_shell(|shell| make_step(&mut shell.threads[0], step()), cx);
            receive_workflows(this, &ServerKey(SERVER.into()), cx);
            let (backend, _) = Backend::record_requests();
            this.add_server(&ServerKey(OTHER.into()), backend, Shell::default(), cx);
            this.select(Some(ThreadId("a".into())), cx);
        });
    });
    (workspace, cx)
}

/// The run open on the server at `key`, and the step picked in it.
fn open_at(this: &Workspace, key: &str) -> Option<(String, Option<String>)> {
    let server = this.servers().get(&ServerKey(key.into()))?;
    let open = server.workflows().open_run()?;
    Some((open.id().to_string(), open.step().map(str::to_owned)))
}

fn draw(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

/// Asks this as the page of the server on screen does.
pub(in crate::workspace) fn ask(
    workspace: &Entity<Workspace>,
    ask: PageAsk,
    window: &mut Window,
    cx: &mut App,
) {
    workspace.update(cx, |this, cx| {
        let of = this.state.workflows_of();
        this.on_workflows_page((of, ask), window, cx);
    });
}

pub(in crate::workspace) fn does(
    workspace: &Entity<Workspace>,
    doing: Doing,
    window: &mut Window,
    cx: &mut App,
) {
    ask(workspace, PageAsk::Do(doing), window, cx);
}

#[test]
fn a_step_opens_its_run_and_leaving_lets_it_go() {
    run("step_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn step_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_on_step(cx);
    let opened = Some(("run-1".into(), Some("compare".into())));
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            assert!(this.render_workflows_section(cx).is_some());
            this.show_workflow_step(step(), window, cx);
            assert_eq!(this.shown(), Shown::Workflows);
            assert_eq!(open_at(this, SERVER), opened);

            // Another thread takes the page's place.
            this.select(Some(ThreadId("b".into())), cx);
            assert_eq!(this.shown(), Shown::Thread);
            assert_eq!(open_at(this, SERVER), None);
            assert!(this.render_workflows_section(cx).is_none());

            // The same id on another machine is another run.
            let away = WorkflowOrigin {
                environment_id: "away".into(),
                ..step()
            };
            this.change_shell(|shell| make_step(&mut shell.threads[1], away), cx);
            assert!(this.render_workflows_section(cx).is_none());
        });
    });
}

#[test]
fn only_the_thread_of_a_step_leads_to_its_run_and_not_its_subagents() {
    run("subagent_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn subagent_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_on_step(cx);
    workspace.update(cx, |this, cx| {
        let subagent = subagent_thread("subagent", &this.shell().threads[0]);
        this.change_shell(|shell| shell.threads.push(subagent), cx);
        let mut leads = |thread: &str| {
            this.select(Some(ThreadId(thread.into())), cx);
            let section = this.render_workflows_section(cx).is_some();
            (section, this.render_step_bar(cx).is_some())
        };
        assert_eq!(leads("a"), (true, true));
        assert_eq!(leads("subagent"), (false, false));
    });
}

#[test]
fn a_steps_thread_goes_by_its_name_in_the_windows_language() {
    run("named_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn named_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_on_step(cx);
    let id = ThreadId("a".into());
    workspace.update(cx, |this, cx| {
        let title = "Is it slow?: compare";
        this.change_shell(|shell| shell.threads[0].title = title.into(), cx);
    });
    cx.update(|_, cx| {
        cx.set_global(Links(workspace.downgrade()));
        let linked = |cx: &App| workspace.read(cx).listed_threads(cx);
        for (locale, title) in [
            (Locale::English, "Comparison: Is it slow?"),
            (Locale::Korean, "답변 비교: Is it slow?"),
        ] {
            cx.set_global(ChosenLocale(Some(locale)));
            assert_eq!(thread_title(&id, cx).as_deref(), Some(title));
            assert_eq!(linked(cx)[0].title, title);
        }
    });
}

#[test]
fn a_run_puts_its_steps_threads_on_the_pages_rows_until_it_ends() {
    run("on_the_rows_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn on_the_rows_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    let (home, other) = (ServerKey(SERVER.into()), ServerKey(OTHER.into()));
    workspace.update(cx, |this, cx| {
        this.change_shell(|shell| make_step(&mut shell.threads[0], step()), cx);
        let (backend, _) = Backend::record_requests();
        this.add_server(&other, backend, Shell::default(), cx);
    });
    cx.update(|_, cx| {
        cx.set_global(Links(workspace.downgrade()));
        let steps = |cx: &App| workspace.read(cx).listed_steps();
        let step = HashSet::from([ThreadId("a".into())]);
        assert_eq!(steps(cx), HashSet::new(), "the runs are on their way");

        workspace.update(cx, |this, cx| receive_workflows(this, &home, cx));
        assert_eq!(steps(cx), step);
        // The pages show the threads of the active server.
        workspace.update(cx, |this, cx| this.switch_to(&other, cx));
        assert_eq!(steps(cx), HashSet::new());
        workspace.update(cx, |this, cx| this.switch_to(&home, cx));
        assert_eq!(steps(cx), step);

        let mut runs = workflow_runs(Timestamp::now());
        runs.revision += 1;
        for run in &mut runs.runs {
            run.ended_at = Some(run.updated_at.clone());
        }
        workspace.update(cx, |this, cx| {
            let runs = WorkflowEvent::Runs(Box::new(runs));
            this.receive(&home, Event::Workflows(runs), cx);
        });
        assert_eq!(steps(cx), HashSet::new());
    });
}

#[test]
fn pages_take_one_anothers_place_and_go_back_to_the_conversation() {
    run("pages_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn pages_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_on_step(cx);
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            let conversation = cx.focus_handle();
            conversation.focus(window, cx);
            let pages = [
                (Page::Archive, Shown::Archive),
                (Page::Issues, Shown::Issues),
                (Page::Archive, Shown::Archive),
            ];
            for (page, shown) in pages {
                this.open_page(page, window, cx);
                assert_eq!(this.shown(), shown);
                assert!(!conversation.is_focused(window));
                this.toggle_workflows(window, cx);
                assert_eq!(this.shown(), Shown::Workflows);
                assert!(!conversation.is_focused(window));
            }
            this.toggle_workflows(window, cx);
            assert_eq!(this.shown(), Shown::Thread);
            assert!(conversation.is_focused(window));

            // The scheduled tasks stay in the settings, and the workflows
            // come out from under them.
            this.show_scheduled_tasks(window, cx);
            assert_eq!(this.shown(), Shown::Settings);
            this.toggle_workflows(window, cx);
            assert_eq!(this.shown(), Shown::Workflows);
            this.show_scheduled_tasks(window, cx);
            this.toggle_workflows(window, cx);
            assert_eq!(this.shown(), Shown::Workflows);
            this.close_workflows(window, cx);
            assert_eq!(this.shown(), Shown::Thread);
            assert!(conversation.is_focused(window));
        });
    });
}

#[test]
fn the_page_goes_on_to_the_next_servers_runs() {
    run("servers_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn servers_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_on_step(cx);
    let (home, other) = (ServerKey(SERVER.into()), ServerKey(OTHER.into()));
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.show_workflow_step(step(), window, cx);
        });
        window.draw(cx).clear(cx);
        workspace.update(cx, |this, cx| {
            this.switch_to(&other, cx);
            assert_eq!(this.shown(), Shown::Workflows);
            assert_eq!(open_at(this, SERVER), None, "nothing follows it now");
        });
        window.draw(cx).clear(cx);
        workspace.update(cx, |this, cx| {
            // The runs of the server left are still taken in.
            let mut runs = workflow_runs(Timestamp::now());
            runs.revision += 1;
            runs.runs.truncate(1);
            let runs = WorkflowEvent::Runs(Box::new(runs));
            this.receive(&home, Event::Workflows(runs), cx);
            let kept = this.servers().get(&home).unwrap().workflows();
            assert_eq!(kept.list(tern_scheduled::workflows::Filter::All).len(), 1);

            this.drop_server(&other, cx);
            assert_eq!(this.shown(), Shown::Workflows);
            this.drop_server(&home, cx);
            assert_eq!(this.shown(), Shown::Thread, "the connect form shows");
        });
    });
}

#[test]
fn the_right_panel_has_what_there_is_to_know_beside_the_flow() {
    run("panel_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn panel_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_on_step(cx);
    let draw = |cx: &mut VisualTestContext| {
        for _ in 0..3 {
            cx.update(|window, cx| window.draw(cx).clear(cx));
            cx.run_until_parked();
        }
        let at = ["workflow-flow", "workflow-inspector"].map(|part| cx.debug_bounds(part));
        at.map(|at| at.map(|at: Bounds<Pixels>| (at.left(), at.right())))
    };
    let press_button = |cx: &mut VisualTestContext| {
        let button = cx.debug_bounds("toggle-right-panel").unwrap();
        cx.simulate_click(button.center(), Default::default());
    };
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.open_workflow_run(step().run_id, window, cx);
            let run = WorkflowEvent::Run(Box::new(workflow_run(Timestamp::now())));
            this.receive(&ServerKey(SERVER.into()), Event::Workflows(run), cx);
        });
    });
    // It asks something, so the panel is open.
    let [Some(flow), Some(panel)] = draw(cx) else {
        panic!("the flow or the panel does not show");
    };
    assert!(flow.1 <= panel.0);
    press_button(cx);
    assert_eq!(draw(cx), [Some((flow.0, panel.1)), None]);
    press_button(cx);
    assert_eq!(draw(cx), [Some(flow), Some(panel)]);

    // With no run open there is nothing for it, and the button does nothing.
    workspace.update(cx, |this, cx| {
        this.change_workflows(WorkflowsChange::User(Doing::OpenRun(None)), cx);
    });
    draw(cx);
    press_button(cx);
    assert_eq!(draw(cx), [None, None]);
}

#[test]
fn an_answer_goes_to_the_server_the_question_is_on() {
    run("answer_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn answer_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_on_step(cx);
    let question = WorkflowQuestionId("question-1".into());
    let home = ServerKey(SERVER.into());
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.show_workflow_step(step(), window, cx);
        });
        let write = |question, reason| Doing::WriteReason { question, reason };
        let answer = |question, choice| Doing::Act(Act::Answer { question, choice });
        let simpler = "It is simpler".into();
        does(&workspace, write(question.clone(), simpler), window, cx);
        let first = "first".into();
        does(&workspace, answer(question.clone(), first), window, cx);
        workspace.update(cx, |this, cx| {
            assert!(
                this.servers()
                    .get(&home)
                    .unwrap()
                    .workflows()
                    .is_deciding(&question)
            );
            // It is taken in for its own server, whichever shows by then.
            this.switch_to(&ServerKey(OTHER.into()), cx);
        });
    });
    cx.run_until_parked();
    workspace.read_with(cx, |this, _| {
        let workflows = this.servers().get(&home).unwrap().workflows();
        assert!(!workflows.is_deciding(&question));
        // The fake server has no connection.
        let failed = workflows.failed_answer(&question).unwrap();
        assert_eq!(failed.failure(), Some(&Failure::Offline));
        let kept = workflows.draft(&question).unwrap();
        assert_eq!(kept.reason(), "It is simpler");
    });
}

#[test]
fn a_command_that_failed_is_told_of_once_where_the_user_is() {
    run("failed_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn failed_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_on_step(cx);
    let [paused, other] = ["run-3", "run-2"].map(|run| WorkflowRunId(run.into()));
    let resume = |window: &mut Window, cx: &mut App| {
        let resume = Doing::Act(Act::Resume(paused.clone()));
        does(&workspace, resume, window, cx);
    };
    // How many notes are over the window, and what the page has to tell of.
    let told = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        cx.update(|window, cx| {
            let servers = workspace.read(cx).servers();
            let home = servers.get(&ServerKey(SERVER.into())).unwrap();
            let kept = home.workflows().commands().len();
            (window.notifications(cx).len(), kept)
        })
    };

    // The fake server has no connection. The page is not open.
    cx.update(resume);
    assert_eq!(told(cx), (1, 0));
    // It is on another run.
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.open_workflow_run(other, window, cx);
        });
        resume(window, cx);
    });
    assert_eq!(told(cx), (2, 0));
    // It is on this one, and says so there.
    cx.update(|window, cx| {
        let open = Doing::OpenRun(Some(paused.clone()));
        does(&workspace, open, window, cx);
        resume(window, cx);
    });
    assert_eq!(told(cx), (2, 1));
    // The user goes to another server meanwhile.
    cx.update(|window, cx| {
        resume(window, cx);
        workspace.update(cx, |this, cx| this.switch_to(&ServerKey(OTHER.into()), cx));
    });
    assert_eq!(told(cx), (3, 0));
}

#[test]
fn a_question_that_outlasts_the_page_is_still_of_its_server() {
    run("outlasts_in_scratch");
}

/// Both servers have the same runs.
#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn outlasts_in_scratch(cx: &mut TestAppContext) {
    const RUN: &str = "workflow-run-run-4";
    let (workspace, cx) = open_on_step(cx);
    let ended = WorkflowRunId("run-4".into());
    cx.update(|_, cx| {
        turn_workflows(true, &workspace, cx);
        workspace.update(cx, |this, cx| {
            receive_workflows(this, &ServerKey(OTHER.into()), cx);
        });
    });
    // Asks whether to delete the run, and says so once `leave` had the page go.
    let confirm_after = |leave: fn(&mut Workspace, &mut Context<Workspace>),
                         cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            workspace.update(cx, |this, cx| {
                this.open_workflow_run(ended.clone(), window, cx);
            });
        });
        draw(cx);
        let row = cx.debug_bounds(RUN).expect("the run is listed").center();
        cx.simulate_mouse_down(row, MouseButton::Right, Default::default());
        cx.simulate_mouse_up(row, MouseButton::Right, Default::default());
        draw(cx);
        cx.update(|window, cx| {
            let mut menu = window.within("popup-menu");
            let mut items = (0..20usize).map_while(|at| Some((at, menu.try_find(at)?)));
            let delete = items.find(|(_, item)| item.label().is_some_and(|it| it == "Delete…"));
            let (delete, _) = delete.expect("the run can be deleted");
            menu.click(delete, cx);
        });
        draw(cx);
        workspace.update(cx, leave);
        draw(cx);
        cx.simulate_keystrokes("enter");
        draw(cx);
        cx.update(|window, cx| {
            assert!(!window.has_active_dialog(cx));
            window.notifications(cx).len()
        })
    };
    // The fake server has no connection, which the window says of what was sent to it.
    let to_a_thread = |this: &mut Workspace, cx: &mut Context<Workspace>| {
        this.select(Some(ThreadId("b".into())), cx);
        assert!(this.stage.pages.workflows().is_none());
    };
    assert_eq!(confirm_after(to_a_thread, cx), 1);
    let to_the_other = |this: &mut Workspace, cx: &mut Context<Workspace>| {
        this.switch_to(&ServerKey(OTHER.into()), cx);
    };
    assert_eq!(confirm_after(to_the_other, cx), 1, "nothing more was sent");
}

#[test]
fn what_was_asked_for_another_server_does_nothing_here() {
    run("other_server_in_scratch");
}

/// Both servers have the same runs, as after one took in a backup of the other.
#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn other_server_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_on_step(cx);
    let paused = WorkflowRunId("run-3".into());
    let resume = Request::Resume(WorkflowRunRef {
        run_id: paused.clone(),
    });
    let (to, answered) = (OTHER, Rc::new(RefCell::new(None)));
    cx.update(|window, cx| {
        let link = workspace.update(cx, |this, cx| {
            receive_workflows(this, &ServerKey(to.into()), cx);
            this.open_workflows(window, cx);
            this.stage.pages.workflows_link.clone().unwrap()
        });
        // They come once the update that asks is over, with the other server on screen.
        link.resume(&paused, cx);
        link.open_run(Some(paused.clone()), cx);
        let sends = link.carry_out(resume, cx);
        let answered = answered.clone();
        cx.spawn(async move |_| *answered.borrow_mut() = Some(sends.await))
            .detach();
        workspace.update(cx, |this, cx| this.switch_to(&ServerKey(to.into()), cx));
    });
    cx.run_until_parked();
    // The form hears that it was not sent.
    assert_eq!(*answered.borrow(), Some(Err(Failure::Offline)));
    workspace.read_with(cx, |this, _| {
        for (_, server) in this.servers().iter() {
            assert!(server.workflows().commands().is_empty());
            assert!(server.workflows().open_run().is_none());
        }
        assert!(this.stage.pages.forms.is_empty());
    });
}

#[test]
fn the_page_leaves_a_run_that_was_deleted_and_the_picked_threads_go() {
    run("deleted_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn deleted_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_on_step(cx);
    let (backend, mut requests) = Backend::record_requests();
    let config = json!({
        "providers": [],
        "environment": {
            "environmentId": "home",
            "capabilities": { "workflows": true, "workflowRunEditing": true },
        },
    });
    let config = serde_json::from_value(config).unwrap();
    // Has the server do what the page asks.
    let delete = |this: &mut Workspace, id: &str, threads, cx: &mut Context<Workspace>| {
        let run = WorkflowRunId(id.into());
        let delete = WorkflowsChange::User(Doing::Act(Act::Delete { run, threads }));
        this.change_workflows(delete, cx);
        let server = this.servers().active().unwrap();
        let command = server.workflows().commands().last().unwrap().id();
        let answer = Answered::Sent(Answer {
            command,
            result: Ok(Done::Deleted),
        });
        let server = server.id();
        this.change_workflows(WorkflowsChange::Answered { server, answer }, cx);
    };
    cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            this.answer_by(backend);
            this.receive(&ServerKey(SERVER.into()), Event::Config(config), cx);
            this.open_workflow_run(WorkflowRunId("run-5".into()), window, cx);
            // Another one goes, which leaves this where it is.
            delete(this, "run-4", vec![ThreadId("b".into())], cx);
            assert_eq!(open_at(this, SERVER), Some(("run-5".into(), None)));
            delete(this, "run-5", Vec::new(), cx);
            assert_eq!(open_at(this, SERVER), None);
            assert_eq!(this.shown(), Shown::Workflows);
        });
    });
    let sent = requests().into_iter().filter_map(|request| match request {
        Recorded::Dispatch(Command::ThreadDelete { thread_id, .. }) => Some(thread_id.0),
        _ => None,
    });
    assert_eq!(sent.collect::<Vec<_>>(), ["b"]);
}

/// Whether the menu bar and the palette open the page.
fn is_offered(workspace: &Entity<Workspace>, cx: &App) -> [bool; 2] {
    let menus = cx.get_menus().unwrap();
    let mut items = menus.iter().flat_map(|menu| &menu.items);
    let in_menus = items.any(|item| match item {
        OwnedMenuItem::Action { action, .. } => action.partial_eq(&OpenWorkflows),
        _ => false,
    });
    let commands = workspace.read(cx).palette_commands(cx);
    let mut commands = commands.iter();
    [
        in_menus,
        commands.any(|command| command.action.partial_eq(&OpenWorkflows)),
    ]
}

#[test]
fn the_page_is_offered_only_where_the_server_runs_workflows() {
    run("offered_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn offered_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_on_step(cx);
    let is_on = |cx: &App| {
        let shown = workspace.read(cx).state.shown_workflows();
        shown.expect("the page shows").is_on
    };
    cx.update(|window, cx| {
        assert_eq!(is_offered(&workspace, cx), [false; 2]);
        turn_workflows(true, &workspace, cx);
        assert_eq!(is_offered(&workspace, cx), [true; 2]);
        workspace.update(cx, |this, cx| this.open_workflows(window, cx));
        assert!(is_on(cx));

        // The other server has not said.
        workspace.update(cx, |this, cx| this.switch_to(&ServerKey(OTHER.into()), cx));
        assert_eq!(is_offered(&workspace, cx), [false; 2]);
        workspace.update(cx, |this, cx| this.switch_to(&ServerKey(SERVER.into()), cx));
        assert_eq!(is_offered(&workspace, cx), [true; 2]);

        // The page says so itself, with the way to the setting.
        turn_workflows(false, &workspace, cx);
        assert_eq!(is_offered(&workspace, cx), [false; 2]);
        workspace.update(cx, |this, cx| this.show_workflow_step(step(), window, cx));
        assert!(!is_on(cx));
        ask(&workspace, PageAsk::OpenSetting, window, cx);
        assert_eq!(workspace.read(cx).shown(), Shown::Settings);
    });
}

const SECTION: &str = "settings-section-Workflows";

/// What of the workflows' settings is on screen: their own section in the
/// list, what it holds, and the switch in Labs.
fn settings_shown(cx: &mut VisualTestContext) -> [bool; 3] {
    cx.run_until_parked();
    let [holds, switch] = cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let ids = ["workflows-agents-start", "workflows-enabled"];
        ids.map(|id| window.try_find(id).is_some())
    });
    [cx.debug_bounds(SECTION).is_some(), holds, switch]
}

#[test]
fn the_settings_have_the_workflows_section_only_while_they_are_on() {
    run("section_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn section_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_on_step(cx);
    cx.update(|window, cx| {
        keymap::apply(cx);
        window.activate_window();
        ask(&workspace, PageAsk::OpenSetting, window, cx);
    });
    let turn = |on, cx: &mut VisualTestContext| {
        cx.update(|_, cx| turn_workflows(on, &workspace, cx));
        settings_shown(cx)
    };
    let open = |cx: &mut VisualTestContext| {
        let row = cx.debug_bounds(SECTION).unwrap().center();
        cx.simulate_click(row, Default::default());
        settings_shown(cx)
    };
    const LABS: [bool; 3] = [false, false, true];
    const LABS_WHILE_ON: [bool; 3] = [true, false, true];
    const WORKFLOWS: [bool; 3] = [true, true, false];

    // Not before the server said so, nor while they are off.
    assert_eq!(settings_shown(cx), LABS);
    assert_eq!(turn(false, cx), LABS);
    // Turning them on brings the section, and leaves the user where they are.
    assert_eq!(turn(true, cx), LABS_WHILE_ON);
    assert_eq!(open(cx), WORKFLOWS);

    // It goes with them, to where they are turned on again, and does not take the
    // user back by itself.
    assert_eq!(turn(false, cx), LABS);
    assert_eq!(turn(true, cx), LABS_WHILE_ON);

    // Another server that has not said, or has them off, has none either.
    assert_eq!(open(cx), WORKFLOWS);
    let switch = |to: &str, cx: &mut VisualTestContext| {
        let to = ServerKey(to.into());
        workspace.update(cx, |this, cx| this.switch_to(&to, cx));
        settings_shown(cx)
    };
    assert_eq!(switch(OTHER, cx), LABS);
    assert_eq!(switch(SERVER, cx), LABS_WHILE_ON);

    // What had the focus went with the section, and Esc still leaves the settings.
    assert_eq!(open(cx), WORKFLOWS);
    cx.update(|window, cx| window.click("workflows-confirm-publishing", cx));
    assert_eq!(turn(false, cx), LABS);
    cx.simulate_keystrokes("escape");
    assert_eq!(
        workspace.read_with(cx, |this, _| this.shown()),
        Shown::Thread
    );
}

#[test]
fn the_settings_stay_until_a_server_that_is_paired_again_sends_its_own() {
    run("paired_again_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn paired_again_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_on_step(cx);
    let home = ServerKey(SERVER.into());
    let offered = |cx: &mut VisualTestContext| cx.update(|_, cx| is_offered(&workspace, cx));
    const WORKFLOWS: [bool; 3] = [true, true, false];
    cx.update(|window, cx| {
        turn_workflows(true, &workspace, cx);
        ask(&workspace, PageAsk::OpenSetting, window, cx);
    });
    settings_shown(cx);
    let row = cx.debug_bounds(SECTION).unwrap().center();
    cx.simulate_click(row, Default::default());
    assert_eq!(settings_shown(cx), WORKFLOWS);

    // They are off and on again before the window draws.
    cx.update(|_, cx| {
        turn_workflows(false, &workspace, cx);
        turn_workflows(true, &workspace, cx);
    });
    assert_eq!(settings_shown(cx), WORKFLOWS);

    let lost = Event::Status(ConnectionStatus::Disconnected("The network went.".into()));
    workspace.update(cx, |this, cx| this.receive(&home, lost, cx));
    assert_eq!(settings_shown(cx), WORKFLOWS);
    assert_eq!(offered(cx), [true; 2]);

    workspace.update(cx, |this, cx| {
        let (backend, _) = Backend::record_requests();
        let started = Ok((backend, tokio::sync::mpsc::unbounded_channel()));
        this.finish_start(home.clone(), "new".into(), started, cx);
        assert!(this.servers().active().unwrap().config().is_none());
    });
    assert_eq!(settings_shown(cx), WORKFLOWS);
    assert_eq!(offered(cx), [true; 2]);

    let config = serde_json::from_value(json!({ "providers": [] })).unwrap();
    workspace.update(cx, |this, cx| {
        this.receive(&home, Event::Config(config), cx)
    });
    assert_eq!(settings_shown(cx), [false, false, true]);
    assert_eq!(offered(cx), [false; 2]);
}
