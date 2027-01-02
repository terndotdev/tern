//! Where a new thread works and on which branch: when its folder's branches are read,
//! what picking one does, and where the keys go as the picker closes.

use gpui_kit::{Context, Entity, TestAppContext, VisualTestContext, Window};
use serde_json::json;
use tern_backend::{Backend, Event, RecordedGit};
use tern_connections::servers::ServerKey;
use tern_git::branches::{Choice, Workspace as Place};
use tern_protocol::ids::{ProjectId, ThreadId};
use tern_protocol::server::ServerConfig;
use tern_protocol::shell::ShellStreamItem;
use tern_protocol::vcs::{ListRefsResult, VcsRef};
use tokio::sync::oneshot;

use crate::workspace::test_support::{self, FOLDER, SERVER, open_window, thread};
use crate::workspace::{Picker, Workspace};

const WORKTREE: &str = "/worktree";

fn run(test: &str) {
    test_support::run_in_scratch(&format!("{}::{test}", module_path!()));
}

fn project() -> ProjectId {
    ProjectId("project".into())
}

fn id(id: &str) -> ThreadId {
    ThreadId(id.into())
}

fn local(name: &str) -> VcsRef {
    VcsRef {
        name: name.into(),
        is_remote: false,
        remote_name: None,
        current: name == "main",
        is_default: name == "main",
        worktree_path: (name == "main").then(|| FOLDER.into()),
    }
}

/// A repository on `main` with the branch `feature`.
fn refs() -> ListRefsResult {
    ListRefsResult {
        refs: vec![local("main"), local("feature")],
        is_repo: true,
        total_count: 2,
    }
}

type Reply = oneshot::Sender<Result<ListRefsResult, String>>;

/// What the server is asked to check out: the folder and the branch, and whether that
/// is to be made first.
type Checkout = (String, String, bool);

struct Scene<'a> {
    workspace: Entity<Workspace>,
    recorded: Box<dyn FnMut() -> Vec<RecordedGit>>,
    checkouts: Vec<Checkout>,
    cx: &'a mut VisualTestContext,
}

/// A window on a new thread in the project, whose branches are being read.
fn desk(cx: &mut TestAppContext) -> (Scene<'_>, Reply) {
    let (workspace, cx) = open_window(cx);
    let (backend, recorded) = Backend::record_git();
    let mut desk = Scene {
        workspace,
        recorded: Box::new(recorded),
        checkouts: Vec::new(),
        cx,
    };
    desk.update(|this, window, _| {
        this.answer_by(backend);
        window.activate_window();
    });
    desk.draft();
    let reply = desk.reads_once(FOLDER);
    (desk, reply)
}

/// [`desk`] once the branches are there.
fn listed_desk(cx: &mut TestAppContext) -> Scene<'_> {
    let (mut desk, reply) = desk(cx);
    desk.answer(reply, Ok(refs()));
    desk
}

impl Scene<'_> {
    fn update<R>(
        &mut self,
        update: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) -> R,
    ) -> R {
        let workspace = self.workspace.clone();
        let done = self
            .cx
            .update(|window, cx| workspace.update(cx, |this, cx| update(this, window, cx)));
        self.draw();
        done
    }

    fn draw(&mut self) {
        for _ in 0..2 {
            self.cx.run_until_parked();
            self.cx.update(|window, cx| window.draw(cx).clear(cx));
        }
        self.cx.run_until_parked();
    }

    fn read<R>(&mut self, read: impl FnOnce(&Workspace) -> R) -> R {
        self.workspace.read_with(self.cx, |this, _| read(this))
    }

    fn draft(&mut self) {
        self.update(|this, _, cx| this.new_thread(project(), cx));
    }

    /// The reads of a folder's branches that went since the last time.
    fn reads(&mut self) -> Vec<(String, Reply)> {
        let mut reads = Vec::new();
        for asked in (self.recorded)() {
            match asked {
                RecordedGit::FindRefs(folder, reply) => reads.push((folder, reply)),
                RecordedGit::SwitchRef { cwd, ref_name } => {
                    self.checkouts.push((cwd, ref_name, false));
                }
                RecordedGit::CreateRef { cwd, ref_name } => {
                    self.checkouts.push((cwd, ref_name, true));
                }
                RecordedGit::Status { .. } | RecordedGit::Action(_) | RecordedGit::Call(_) => {}
            }
        }
        reads
    }

    #[track_caller]
    fn reads_once(&mut self, folder: &str) -> Reply {
        let mut reads = self.reads();
        assert_eq!(reads.len(), 1);
        let (read, reply) = reads.remove(0);
        assert_eq!(read, folder);
        reply
    }

    #[track_caller]
    fn reads_nothing(&mut self) {
        assert!(self.reads().is_empty());
    }

    /// `false` once nobody waits for the answer.
    fn answer(&mut self, reply: Reply, refs: Result<ListRefsResult, String>) -> bool {
        let taken = reply.send(refs).is_ok();
        self.draw();
        taken
    }

    fn receive(&mut self, event: Event) {
        self.update(|this, _, cx| this.receive(&ServerKey(SERVER.into()), event, cx));
    }

    fn checked_out(&mut self, result: Result<Option<&str>, &str>) {
        let result = result.map(|name| name.map(str::to_owned));
        self.receive(Event::CheckedOut(result.map_err(str::to_owned)));
    }

    #[track_caller]
    fn checks_out(&mut self, folder: &str, branch: &str, new: bool) {
        self.reads_nothing();
        let checkouts = std::mem::take(&mut self.checkouts);
        assert_eq!(checkouts, [(folder.into(), branch.into(), new)]);
    }

    /// Has the project have another folder, or another place for new threads.
    fn change_project(&mut self, folder: &str, mode: Option<&str>) {
        let sequence = self.read(|this| this.shell().sequence) + 1;
        let item: ShellStreamItem = serde_json::from_value(json!({
            "kind": "project.updated", "sequence": sequence, "project": {
                "id": "project", "title": "Project", "workspaceRoot": folder,
                "defaultThreadEnvMode": mode,
                "createdAt": "2026-12-01T12:00:00Z", "updatedAt": "2026-12-01T12:00:00Z"
            }
        }))
        .unwrap();
        self.receive(Event::Shell(item));
    }

    fn toggle_picker(&mut self) {
        self.update(|this, window, cx| this.toggle_branch_picker(window, cx));
    }

    fn type_branch(&mut self, name: &str) {
        self.cx.simulate_input(name);
        self.draw();
    }

    fn press(&mut self, keys: &str) {
        self.cx.simulate_keystrokes(keys);
        self.draw();
    }

    fn focus_composer(&mut self) {
        self.update(|this, window, cx| {
            let view = this.stage.conversations.main.clone();
            view.update(cx, |view, cx| view.focus_composer(window, cx));
        });
    }

    /// Whether the composer has the keys, by where what is typed goes.
    fn composer_has_keys(&mut self) -> bool {
        self.cx.update(|window, cx| {
            let has = window.focused(cx);
            let view = self.workspace.read(cx).stage.conversations.main.clone();
            view.update(cx, |view, cx| view.focus_composer(window, cx));
            let composer = window.focused(cx);
            match &has {
                Some(has) => window.focus(has, cx),
                None => window.blur(cx),
            }
            has.is_some() && has == composer
        })
    }

    fn choice(&mut self) -> Choice {
        self.read(|this| draft(this).choice().clone())
    }

    /// The branches the picker has to offer.
    fn branches(&mut self) -> Option<Vec<String>> {
        self.read(|this| {
            let refs = draft(this).refs()?;
            Some(refs.refs.iter().map(|branch| branch.name.clone()).collect())
        })
    }

    fn failure(&mut self) -> Option<String> {
        self.read(|this| Some(this.state.failure()?.reason.clone()))
    }

    fn offers_git(&mut self) -> bool {
        let workspace = self.workspace.clone();
        workspace.read_with(self.cx, |this, cx| this.draft_offers_git(cx))
    }

    fn is_open(&mut self) -> bool {
        let branches = self.read(|this| this.stage.pickers.branches.clone());
        branches.read_with(self.cx, |branches, _| branches.is_open())
    }
}

fn draft(this: &Workspace) -> &tern_git::draft::Draft {
    this.state.new_thread()
}

fn on(workspace: Place, branch: &str) -> Choice {
    Choice {
        workspace,
        branch: Some(branch.into()),
    }
}

#[test]
fn each_new_thread_reads_the_branches_and_starts_anew() {
    run("starts_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn starts_in_scratch(cx: &mut TestAppContext) {
    let (mut desk, first) = desk(cx);
    assert!(!desk.offers_git());
    desk.draft();
    let second = desk.reads_once(FOLDER);
    // Nobody waits for the read of the one before.
    assert!(!desk.answer(first, Ok(refs())));
    assert_eq!(desk.branches(), None);
    assert!(desk.answer(second, Ok(refs())));
    assert_eq!(desk.branches().unwrap(), ["main", "feature"]);
    assert!(desk.offers_git());

    let worktree = Choice {
        workspace: Place::Worktree(WORKTREE.into()),
        branch: None,
    };
    let chosen = worktree.clone();
    desk.update(|this, _, cx| this.set_draft_workspace(chosen, cx));
    let read = desk.reads_once(WORKTREE);
    assert_eq!((desk.choice(), desk.branches()), (worktree, None));
    // Going to a thread ends neither the choice nor the read. Another new thread does.
    desk.update(|this, _, cx| this.select(Some(id("a")), cx));
    assert!(!desk.offers_git());
    assert!(desk.answer(read, Ok(refs())));
    assert_eq!(desk.branches().unwrap(), ["main", "feature"]);
    desk.draft();
    desk.reads_once(FOLDER);
    assert_eq!((desk.choice(), desk.branches()), (Choice::default(), None));
}

#[test]
fn a_new_thread_works_where_its_project_says_until_the_user_chooses() {
    run("default_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn default_in_scratch(cx: &mut TestAppContext) {
    let mut desk = listed_desk(cx);
    assert_eq!(desk.choice().workspace, Place::Local);
    let config: ServerConfig = serde_json::from_value(json!({
        "providers": [],
        "environment": {
            "environmentId": "home", "capabilities": {"projectThreadDefaults": true},
        },
    }))
    .unwrap();
    desk.receive(Event::Config(config));
    desk.change_project(FOLDER, Some("worktree"));
    desk.reads_nothing();
    assert_eq!(desk.choice().workspace, Place::NewWorktree);

    // The project is in another folder, whose branches are others.
    desk.change_project("/moved", Some("worktree"));
    let read = desk.reads_once("/moved");
    assert_eq!(desk.branches(), None);
    let plain = ListRefsResult {
        refs: Vec::new(),
        is_repo: false,
        total_count: 0,
    };
    desk.answer(read, Ok(plain));
    assert_eq!(desk.choice().workspace, Place::Local);
    assert!(!desk.offers_git());

    desk.change_project(FOLDER, Some("worktree"));
    let read = desk.reads_once(FOLDER);
    desk.answer(read, Ok(refs()));
    desk.update(|this, _, cx| this.set_draft_workspace(Choice::default(), cx));
    desk.change_project(FOLDER, None);
    desk.change_project(FOLDER, Some("worktree"));
    assert_eq!(desk.choice().workspace, Place::Local);
}

#[test]
fn the_branch_picker_finds_picks_and_creates_and_gives_the_keys_back() {
    run("picks_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn picks_in_scratch(cx: &mut TestAppContext) {
    let mut desk = listed_desk(cx);
    desk.focus_composer();
    desk.toggle_picker();
    assert!(desk.is_open() && !desk.composer_has_keys());
    // Branches made outside tern show up too.
    let read = desk.reads_once(FOLDER);
    desk.answer(read, Ok(refs()));
    desk.press("escape");
    assert!(!desk.is_open() && desk.composer_has_keys());
    desk.reads_nothing();

    // The first it finds is checked out, and only then the thread works there.
    desk.toggle_picker();
    let read = desk.reads_once(FOLDER);
    desk.answer(read, Ok(refs()));
    desk.type_branch("feat");
    desk.press("enter");
    assert!(!desk.is_open() && desk.composer_has_keys());
    desk.checks_out(FOLDER, "feature", false);
    assert_eq!(desk.choice(), Choice::default());
    // Another waits for that.
    desk.toggle_picker();
    let read = desk.reads_once(FOLDER);
    desk.answer(read, Ok(refs()));
    desk.type_branch("new one");
    desk.press("enter");
    desk.reads_nothing();
    assert!(desk.checkouts.is_empty() && !desk.is_open());
    desk.checked_out(Ok(Some("feature")));
    assert_eq!(desk.choice(), on(Place::Local, "feature"));
    let read = desk.reads_once(FOLDER);
    desk.answer(read, Ok(refs()));

    // What was typed is gone as it opens again, and a name nothing has is created.
    desk.toggle_picker();
    let read = desk.reads_once(FOLDER);
    desk.answer(read, Ok(refs()));
    desk.type_branch("new one");
    desk.press("enter");
    desk.checks_out(FOLDER, "new-one", true);
    desk.checked_out(Ok(None));
    assert_eq!(desk.choice(), on(Place::Local, "new-one"));
    desk.reads_once(FOLDER);
    assert!(desk.composer_has_keys());
}

#[test]
fn an_open_picker_closes_with_the_new_thread_it_is_of() {
    run("closes_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn closes_in_scratch(cx: &mut TestAppContext) {
    let mut desk = listed_desk(cx);
    desk.toggle_picker();
    let read = desk.reads_once(FOLDER);
    desk.answer(read, Ok(refs()));
    assert!(desk.is_open());
    desk.draft();
    assert!(!desk.is_open());
    let read = desk.reads_once(FOLDER);
    desk.answer(read, Ok(refs()));
    // Its project is gone, and its branches with it.
    desk.toggle_picker();
    desk.reads_once(FOLDER);
    let sequence = desk.read(|this| this.shell().sequence) + 1;
    let gone = json!({
        "kind": "project.removed", "sequence": sequence, "projectId": "project",
    });
    desk.receive(Event::Shell(serde_json::from_value(gone).unwrap()));
    assert!(!desk.is_open());
    assert_eq!(desk.branches(), None);
    desk.reads_nothing();
}

#[test]
fn the_shortcut_of_the_workspace_picker_gives_the_keys_back() {
    run("workspace_picker_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn workspace_picker_in_scratch(cx: &mut TestAppContext) {
    let mut desk = listed_desk(cx);
    desk.focus_composer();
    for pick in [false, true] {
        desk.update(|this, window, cx| this.toggle_picker(Picker::Workspace, window, cx));
        assert!(!desk.composer_has_keys());
        assert_eq!(
            desk.read(|this| this.state.open_picker()),
            Some(Picker::Workspace)
        );
        if pick {
            // The second place is a new worktree.
            desk.press("down");
            desk.press("down");
            desk.press("enter");
        } else {
            desk.press("escape");
        }
        assert_eq!(desk.read(|this| this.state.open_picker()), None);
        assert!(desk.composer_has_keys());
    }
    assert_eq!(desk.choice().workspace, Place::NewWorktree);
    // The branches of the same folder are read again for it.
    desk.reads_once(FOLDER);
}

#[test]
fn a_checkout_that_fails_says_so_wherever_the_user_is() {
    run("fails_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn fails_in_scratch(cx: &mut TestAppContext) {
    let mut desk = listed_desk(cx);
    let check_out = |desk: &mut Scene| {
        desk.toggle_picker();
        let read = desk.reads_once(FOLDER);
        desk.answer(read, Ok(refs()));
        desk.type_branch("feature");
        desk.press("enter");
        desk.checks_out(FOLDER, "feature", false);
    };
    check_out(&mut desk);
    desk.checked_out(Err("files in the way"));
    assert!(desk.failure().unwrap().contains("files in the way"));
    assert_eq!(desk.choice(), Choice::default());
    let read = desk.reads_once(FOLDER);
    desk.answer(read, Ok(refs()));

    check_out(&mut desk);
    desk.update(|this, _, cx| {
        this.select(Some(id("a")), cx);
        this.forget_failure(cx);
    });
    desk.checked_out(Err("still in the way"));
    assert!(desk.failure().unwrap().contains("still in the way"));
    desk.reads_nothing();

    // Another new thread hears nothing of it.
    desk.draft();
    let read = desk.reads_once(FOLDER);
    desk.answer(read, Ok(refs()));
    check_out(&mut desk);
    desk.update(|this, _, cx| this.forget_failure(cx));
    desk.draft();
    let read = desk.reads_once(FOLDER);
    desk.answer(read, Ok(refs()));
    desk.checked_out(Err("too late"));
    assert_eq!(desk.failure(), None);
    desk.reads_nothing();

    // Unless that checks one out too: the server's answer does not say which checkout it
    // is of, so the first ends the second. That is a fault, kept as it is until the
    // answer says so.
    check_out(&mut desk);
    desk.checked_out(Err("of the one before"));
    assert!(desk.failure().unwrap().contains("of the one before"));
}

#[test]
fn the_worktree_of_the_latest_thread_can_be_used_again() {
    run("previous_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn previous_in_scratch(cx: &mut TestAppContext) {
    let mut desk = listed_desk(cx);
    desk.update(|this, _, cx| this.use_previous_worktree(cx));
    assert_eq!(desk.choice(), Choice::default());
    desk.update(|this, _, cx| {
        this.change_shell(
            |shell| {
                let mut row = thread("b");
                row.worktree_path = Some(WORKTREE.into());
                shell.threads[1] = row;
            },
            cx,
        );
        this.use_previous_worktree(cx);
    });
    assert_eq!(desk.choice().workspace, Place::Worktree(WORKTREE.into()));
    let read = desk.reads_once(WORKTREE);
    // The line stays while they are read, as the folder is known to be a worktree.
    assert!(desk.offers_git());
    desk.answer(read, Ok(refs()));
    // The default branch takes the thread back to the project's folder.
    desk.toggle_picker();
    desk.reads_once(WORKTREE);
    desk.type_branch("main");
    desk.press("enter");
    assert_eq!(desk.choice(), on(Place::Local, "main"));
    desk.reads_once(FOLDER);
}
