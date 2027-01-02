use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Context, Entity, TestAppContext, VisualTestContext};
use serde_json::json;
use tern_backend::{Backend, Event, RecordedCall};
use tern_composer::command::Setting;
use tern_connections::servers::ServerKey;
use tern_core::{RpcError, Shell};
use tern_protocol::command::WorkspaceStrategy;
use tern_protocol::ids::{ProjectId, ThreadId};
use tern_protocol::project::{CREATE_FROM_THREAD, ENSURE_SCRATCH};
use tern_protocol::shell::ShellStreamItem;

use crate::prefs::{self, Language};
use crate::workspace::test_support::{self, SERVER, open_window};
use crate::workspace::{Target, Workspace, t};

const SCRATCH: &str = "/tern/scratch";

fn run(test: &str) {
    test_support::run_in_scratch(&format!("{}::{test}", module_path!()));
}

/// The server says what it can do: new threads get a worktree, and those
/// without a project work in `scratch`, or cannot start.
fn configure(this: &mut Workspace, scratch: Option<&str>, cx: &mut Context<Workspace>) {
    let config = json!({
        "providers": [],
        "environment": {
            "environmentId": "home",
            "capabilities": {"newThreadDefaults": true},
        },
        "settings": {"defaultThreadEnvMode": "worktree"},
        "scratchWorkspaceRoot": scratch,
    });
    let config = serde_json::from_value(config).unwrap();
    this.receive(&ServerKey(SERVER.into()), Event::Config(config), cx);
}

/// The server's list gains its No project.
fn list(this: &mut Workspace, cx: &mut Context<Workspace>) {
    let project = json!({
        "id": "none", "title": "No project", "workspaceRoot": SCRATCH,
        "createdAt": "2026-12-01T12:00:00Z", "updatedAt": "2026-12-01T12:00:00Z",
    });
    let item = ShellStreamItem::ProjectUpdated {
        sequence: 9,
        project: Box::new(serde_json::from_value(project).unwrap()),
    };
    this.receive(&ServerKey(SERVER.into()), Event::Shell(item), cx);
}

/// Whether the button `id` shows.
fn shows(id: &'static str, cx: &mut VisualTestContext) -> bool {
    cx.update(|window, cx| {
        window.render_frame(cx);
        window.try_find(id).is_some()
    })
}

fn no_project() -> ProjectId {
    ProjectId("none".into())
}

/// A window on a server that keeps the calls it gets, which the test answers
/// itself.
fn open(
    cx: &mut TestAppContext,
) -> (
    Entity<Workspace>,
    impl FnMut() -> Vec<RecordedCall>,
    &mut VisualTestContext,
) {
    let (workspace, cx) = open_window(cx);
    let (backend, calls) = Backend::record_calls();
    workspace.update(cx, |this, _| {
        this.answer_by(backend);
    });
    (workspace, calls, cx)
}

/// Has the server answer the one question for its No project with `result`.
fn answer(
    calls: &mut impl FnMut() -> Vec<RecordedCall>,
    result: Result<serde_json::Value, RpcError>,
    cx: &mut VisualTestContext,
) {
    let asked = calls().into_iter();
    let mut asked = asked.filter(|call| call.method == ENSURE_SCRATCH);
    asked.next().expect("the window asked").answer(result);
    assert!(asked.next().is_none(), "it asks once");
    cx.run_until_parked();
}

/// What the server answers once it has its No project.
fn made() -> Result<serde_json::Value, RpcError> {
    Ok(json!({ "projectId": no_project().0 }))
}

#[test]
fn a_thread_without_a_project_opens_once_the_server_lists_its_project() {
    run("opens_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn opens_in_scratch(cx: &mut TestAppContext) {
    let (workspace, mut calls, cx) = open(cx);
    let offer = "or-start-without-project";
    workspace.update(cx, |this, cx| {
        this.new_thread(ProjectId("project".into()), cx)
    });
    assert!(!shows(offer, cx));
    workspace.update(cx, |this, cx| {
        configure(this, Some(SCRATCH), cx);
        let mode = Setting::RuntimeMode("approval-required".into());
        this.pick_setting(Target::Draft(ProjectId("project".into())), mode, cx);
    });
    assert!(shows(offer, cx));
    cx.update(|window, cx| window.click(offer, cx));
    workspace.update(cx, |this, _| {
        // The new thread on screen stays until the other can take its place.
        assert_eq!(this.state.draft(), Some(&ProjectId("project".into())));
        assert!(this.state.awaits_no_project());
    });
    answer(&mut calls, made(), cx);
    workspace.update(cx, |this, cx| {
        assert_eq!(this.state.draft(), Some(&ProjectId("project".into())));
        list(this, cx);
        assert_eq!(this.state.draft(), Some(&no_project()));
        assert!(!this.state.awaits_no_project());
        let chosen = this.state.chosen().unwrap().runtime_mode.as_deref();
        assert_eq!(chosen, Some("approval-required"));

        // It works in a folder of its own, so there is no workspace or
        // branch to choose, whatever new threads start with.
        assert!(!this.draft_offers_git(cx));
        assert_eq!(this.state.new_thread().folder(), None);
        // Nor does it look into the folders of the other threads.
        assert_eq!(this.composer_folder(), None);
        assert_eq!(
            tern_git::branches::strategy(
                this.state.new_thread().choice(),
                this.state.new_thread().refs()
            ),
            Some(WorkspaceStrategy::Root { branch: None })
        );
    });
    // It has no project to go without.
    assert!(!shows(offer, cx));
    workspace.update(cx, |this, cx| {
        // The next one needs no answer.
        this.select(Some(ThreadId("a".into())), cx);
        this.new_thread_without_project(false, cx);
        assert_eq!(this.state.draft(), Some(&no_project()));
        assert_eq!(this.state.chosen(), Some(&Default::default()));
    });
}

#[test]
fn nothing_opens_over_what_the_user_went_to_meanwhile() {
    run("left_meanwhile_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn left_meanwhile_in_scratch(cx: &mut TestAppContext) {
    let (workspace, mut calls, cx) = open(cx);
    workspace.update(cx, |this, cx| {
        configure(this, Some(SCRATCH), cx);
        this.select(Some(ThreadId("a".into())), cx);
        this.new_thread_without_project(false, cx);
        this.select(Some(ThreadId("b".into())), cx);
    });
    answer(&mut calls, made(), cx);
    workspace.update(cx, |this, cx| {
        list(this, cx);
        assert_eq!(this.state.selected(), Some(&ThreadId("b".into())));
        assert_eq!(this.state.draft(), None);
    });
}

#[test]
fn a_server_without_projects_offers_what_it_can() {
    run("empty_server_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn empty_server_in_scratch(cx: &mut TestAppContext) {
    let (workspace, mut calls, cx) = open(cx);
    workspace.update(cx, |this, cx| {
        let clear = |shell: &mut Shell| {
            shell.projects.clear();
            shell.threads.clear();
        };
        this.change_shell(clear, cx);
        // An older server names no folder.
        configure(this, None, cx);
        this.new_thread_here(cx);
        assert!(!this.state.awaits_no_project());
    });
    assert!(shows("add-first-project", cx));
    assert!(!shows("start-without-project", cx));

    workspace.update(cx, |this, cx| {
        configure(this, Some(SCRATCH), cx);
        this.new_thread_here(cx);
        assert!(this.state.awaits_no_project());
    });
    assert!(shows("start-without-project", cx));
    answer(&mut calls, made(), cx);
    workspace.update(cx, |this, cx| {
        list(this, cx);
        assert_eq!(this.state.draft(), Some(&no_project()));
        // Its No project alone does not make it a server with projects.
        this.select(None, cx);
        assert!(this.has_no_projects());
    });
}

#[test]
fn a_refusal_says_what_to_do() {
    run("refused_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn refused_in_scratch(cx: &mut TestAppContext) {
    let (workspace, mut calls, cx) = open(cx);
    workspace.update(cx, |this, cx| {
        // The command is there on every server, and says why it cannot.
        configure(this, None, cx);
        this.new_thread_without_project(false, cx);
    });
    let unknown = json!("Unknown request tag: projects.ensureScratch");
    answer(&mut calls, Err(RpcError::Defect(unknown)), cx);
    workspace.update(cx, |this, cx| {
        assert!(!this.state.awaits_no_project());
        let said = this.state.failure().unwrap().reason.clone();
        assert_eq!(said, t(cx).server_needs_projects);
    });
}

#[test]
fn the_no_project_is_called_what_the_language_does() {
    run("renamed_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn renamed_in_scratch(cx: &mut TestAppContext) {
    let (workspace, _calls, cx) = open(cx);
    let title = |cx: &mut VisualTestContext| {
        workspace.read_with(cx, |this, _| {
            let mut projects = this.shell().projects.iter();
            let project = projects.find(|project| project.id == no_project());
            project.map(|project| project.title.clone())
        })
    };
    cx.update(|_, cx| prefs::set_language(Language::Korean, cx));
    // The list may come before the server says which project it is.
    workspace.update(cx, |this, cx| {
        list(this, cx);
        configure(this, Some(SCRATCH), cx);
    });
    assert_eq!(title(cx).as_deref(), Some("프로젝트 없음"));
    cx.update(|_, cx| prefs::set_language(Language::English, cx));
    cx.run_until_parked();
    assert_eq!(title(cx).as_deref(), Some("No project"));
}

#[test]
fn a_thread_that_cannot_become_a_project_says_why() {
    run("turned_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn turned_in_scratch(cx: &mut TestAppContext) {
    let (workspace, mut calls, cx) = open(cx);
    workspace.update(cx, |this, cx| {
        this.turn_thread_into_project(ServerKey(SERVER.into()), ThreadId("a".into()), cx);
    });
    let asked = calls().into_iter();
    let mut asked = asked.filter(|call| call.method == CREATE_FROM_THREAD);
    let call = asked.next().expect("the window asked");
    assert_eq!(call.input, json!({ "threadId": "a" }));
    let busy = "\"b\" is still working. Finish or stop it first.";
    call.answer(Err(RpcError::Failed(json!({ "message": busy }))));
    cx.run_until_parked();
    workspace.update(cx, |this, cx| {
        let said = this.state.failure().unwrap().reason.clone();
        assert_eq!(said, (t(cx).could_not_turn_into_project)(busy));
    });
}
