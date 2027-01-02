//! What becomes of the stashes of a thread's folder in the window, on a scratch
//! repository and the real `git`, as the server runs on this computer.

use std::path::{Path, PathBuf};
use std::process::Command;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    App, Context, Entity, Modifiers, TestAppContext, VisualTestContext, Window, px, size,
};
use serde_json::json;
use tern_backend::{Backend, Event, RecordedGit};
use tern_connections::servers::ServerKey;
use tern_core::Shell;
use tern_core::panel::{PanelTab, ToolTab};
use tern_git::cli;
use tern_git::stash::{Done, Failure, Op};
use tern_protocol::ids::ThreadId;
use tern_protocol::vcs::VcsStatus;

use crate::workspace::Workspace;
use crate::workspace::test_support::{self, open_window, thread};

/// A server on this computer.
const HERE: &str = "ws://127.0.0.1:4999";
const SOURCE_CONTROL: PanelTab = PanelTab::Tool(ToolTab::SourceControl);

fn run(test: &str) {
    test_support::run_in_scratch(&format!("{}::{test}", module_path!()));
}

fn id(id: &str) -> ThreadId {
    ThreadId(id.into())
}

/// A repository with one commit, in the scratch folder the test runs in.
struct Repository {
    git: PathBuf,
    folder: PathBuf,
}

impl Repository {
    fn new(name: &str) -> Self {
        let folder = std::env::current_dir().unwrap().join(name);
        std::fs::create_dir(&folder).unwrap();
        let repository = Self {
            git: cli::locate(None).unwrap(),
            folder,
        };
        repository.git(&["init", "--quiet"]);
        for (key, value) in [
            ("user.name", "Test"),
            ("user.email", "test@example.invalid"),
        ] {
            repository.git(&["config", key, value]);
        }
        repository.write("first");
        repository.git(&["add", "file"]);
        repository.git(&["commit", "--quiet", "--message", "First"]);
        repository
    }

    fn folder(&self) -> &str {
        self.folder.to_str().unwrap()
    }

    fn git(&self, args: &[&str]) {
        let mut git = Command::new(&self.git);
        let done = git.args(args).current_dir(&self.folder).output().unwrap();
        assert!(done.status.success(), "git {args:?}: {done:?}");
    }

    fn write(&self, text: &str) {
        std::fs::write(self.folder.join("file"), text).unwrap();
    }

    fn text(&self) -> String {
        std::fs::read_to_string(self.folder.join("file")).unwrap()
    }

    /// Stashes a change to the file, as another program would.
    fn stash(&self, message: &str) {
        self.write(message);
        self.git(&["stash", "push", "--quiet", "--message", message]);
    }

    /// The messages of its stashes, the latest first.
    fn stashes(&self) -> Vec<String> {
        messages(&cli::list(&self.git, self.folder()).unwrap())
    }
}

fn messages(list: &[tern_git::stash::Stash]) -> Vec<String> {
    list.iter().map(|stash| stash.message.clone()).collect()
}

struct Scene<'a> {
    workspace: Entity<Workspace>,
    recorded: Box<dyn FnMut() -> Vec<RecordedGit>>,
    cx: &'a mut VisualTestContext,
}

/// A window on the thread `a` in `repository`, where `b` works too, while `c` works in
/// `other`.
fn desk<'a>(repository: &Repository, other: &Path, cx: &'a mut TestAppContext) -> Scene<'a> {
    let (workspace, cx) = open_window(cx);
    cx.simulate_resize(size(px(1400.), px(900.)));
    let (backend, recorded) = Backend::record_git();
    let mut desk = Scene {
        workspace,
        recorded: Box::new(recorded),
        cx,
    };
    let mut away = thread("c");
    away.worktree_path = Some(other.to_str().unwrap().into());
    let project = json!({
        "id": "project", "title": "Project", "workspaceRoot": repository.folder(),
        "createdAt": "2026-12-01T12:00:00Z", "updatedAt": "2026-12-01T12:00:00Z"
    });
    let shell = Shell {
        projects: vec![serde_json::from_value(project).unwrap()],
        threads: vec![thread("a"), thread("b"), away],
        synchronized: true,
        ..Shell::default()
    };
    desk.update(|this, _, cx| {
        let here = ServerKey(HERE.into());
        this.add_server(&here, backend, shell, cx);
        this.switch_to(&here, cx);
        this.select(Some(id("a")), cx);
    });
    desk
}

impl Scene<'_> {
    /// Does `update` as the user would, and has all that comes of it end.
    fn update<R>(
        &mut self,
        update: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) -> R,
    ) -> R {
        let workspace = self.workspace.clone();
        let done = self
            .cx
            .update(|window, cx| workspace.update(cx, |this, cx| update(this, window, cx)));
        self.settle();
        done
    }

    fn settle(&mut self) {
        self.cx.run_until_parked();
        self.cx.update(|window, cx| window.draw(cx).clear(cx));
        self.cx.run_until_parked();
    }

    fn read<R>(&mut self, read: impl FnOnce(&Workspace) -> R) -> R {
        self.workspace.read_with(self.cx, |this, _| read(this))
    }

    fn select(&mut self, thread: &str) {
        self.update(|this, _, cx| this.select(Some(id(thread)), cx));
    }

    /// Answers the reads of a folder's status that went, and says how many did. The
    /// folder has changes to stash.
    fn answer_status(&mut self) -> usize {
        let mut answered = 0;
        for asked in (self.recorded)() {
            let RecordedGit::Status {
                request,
                cwd,
                local_only: false,
            } = asked
            else {
                continue;
            };
            answered += 1;
            let result = Ok(VcsStatus {
                is_repo: true,
                ref_name: Some("main".into()),
                has_working_tree_changes: true,
                ..VcsStatus::default()
            });
            self.update(|this, _, cx| {
                let status = Event::GitStatus {
                    request,
                    cwd,
                    local_only: false,
                    result,
                };
                this.receive(&ServerKey(HERE.into()), status, cx);
            });
        }
        answered
    }

    /// Clicks on a button, which one in a row shows only under the pointer.
    fn click(&mut self, id: &'static str) {
        let find = |window: &mut Window, _: &mut App| window.find(id).bounds().center();
        let at = self.cx.update(find);
        self.cx.simulate_mouse_move(at, None, Modifiers::default());
        self.settle();
        self.cx.update(|window, cx| window.click(id, cx));
    }

    fn open(&mut self) {
        self.update(|this, _, cx| this.open_source_control(cx));
    }

    fn shows_tab(&mut self) -> bool {
        self.read(|this| this.panel().tabs().contains(&SOURCE_CONTROL))
    }

    /// The messages of the stashes the window has read, if it has.
    fn listed(&mut self) -> Option<Vec<String>> {
        self.read(|this| Some(messages(stashes(this).list()?.as_ref().unwrap())))
    }

    /// How the last command ended here, as the tab says it.
    fn report(&mut self) -> Option<(Op, Result<Done, Failure>)> {
        self.read(|this| {
            let shown = stashes(this);
            let (folder, op, result) = shown.report()?;
            (shown.folder() == Some(folder)).then(|| (op.clone(), result.clone()))
        })
    }
}

fn stashes(this: &Workspace) -> &tern_git::stash::Stashes {
    this.state.stashes()
}

#[test]
fn the_stashes_are_read_as_source_control_opens() {
    run("opens_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn opens_in_scratch(cx: &mut TestAppContext) {
    let (repository, other) = (Repository::new("one"), Repository::new("two"));
    repository.stash("One");
    other.stash("Two");
    let mut desk = desk(&repository, &other.folder, cx);
    desk.answer_status();
    assert_eq!(desk.listed(), None);
    desk.open();
    assert_eq!(desk.listed().unwrap(), ["One"]);

    // Another thread there keeps what was read, whichever tabs it has.
    repository.stash("Later");
    desk.select("b");
    assert_eq!(desk.listed().unwrap(), ["One"]);
    desk.select("a");
    assert_eq!(desk.listed().unwrap(), ["One"]);
    // Opening it again reads again.
    desk.open();
    assert_eq!(desk.listed().unwrap(), ["Later", "One"]);

    // Another folder has its own, once the tab is open there.
    desk.select("c");
    assert_eq!(desk.listed(), None);
    desk.open();
    assert_eq!(desk.listed().unwrap(), ["Two"]);
    desk.select("a");
    assert_eq!(desk.listed().unwrap(), ["Later", "One"]);
    desk.update(|this, _, cx| this.select(None, cx));
    assert_eq!(desk.listed(), None);
}

#[test]
fn a_stash_the_user_makes_is_listed_and_reported() {
    run("stashes_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn stashes_in_scratch(cx: &mut TestAppContext) {
    let repository = Repository::new("one");
    let mut desk = desk(&repository, Path::new("/none"), cx);
    // Nothing is asked before the status says that there is something to stash.
    desk.update(|this, window, cx| this.ask_stash(window, cx));
    assert!(
        desk.cx
            .update(|window, _| window.try_find("stash").is_none())
    );
    desk.answer_status();

    repository.write("changed");
    desk.update(|this, window, cx| this.ask_stash(window, cx));
    desk.click("stash");
    desk.settle();
    assert_eq!(
        (repository.text(), repository.stashes().len()),
        ("first".into(), 1)
    );
    assert!(desk.shows_tab());
    assert_eq!(desk.listed().unwrap(), repository.stashes());
    assert!(matches!(
        desk.report(),
        Some((Op::Push { .. }, Ok(Done::Stashed)))
    ));
    assert_eq!(desk.answer_status(), 1);

    // Bringing it back keeps it, and dropping it asks first and moves no file.
    desk.click("stash-0-Apply");
    desk.settle();
    assert_eq!(
        (repository.text(), repository.stashes().len()),
        ("changed".into(), 1)
    );
    assert!(matches!(desk.report(), Some((_, Ok(Done::Applied)))));
    assert_eq!(desk.answer_status(), 1);
    desk.click("stash-0-Drop");
    desk.settle();
    assert_eq!(repository.stashes().len(), 1);
    desk.click("ok");
    desk.settle();
    assert!(repository.stashes().is_empty());
    assert_eq!(desk.listed().unwrap(), repository.stashes());
    assert!(matches!(desk.report(), Some((_, Ok(Done::Dropped)))));
    assert_eq!(desk.answer_status(), 0);
    desk.click("refresh-stashes");
    desk.settle();
    assert_eq!(desk.report(), None);
    assert_eq!(desk.answer_status(), 1);
}

#[test]
fn a_command_goes_on_and_is_reported_where_it_ran() {
    run("leaves_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn leaves_in_scratch(cx: &mut TestAppContext) {
    let (repository, other) = (Repository::new("one"), Repository::new("two"));
    let mut desk = desk(&repository, &other.folder, cx);
    desk.answer_status();
    repository.stash("One");
    desk.open();
    // The user goes to another folder before it ends.
    let workspace = desk.workspace.clone();
    desk.click("stash-0-Apply");
    desk.cx.update(|_, cx| {
        workspace.update(cx, |this, cx| {
            assert!(stashes(this).running().is_some());
            this.select(Some(id("c")), cx);
            assert!(stashes(this).running().is_some());
        });
    });
    desk.settle();
    assert_eq!(repository.text(), "One");
    assert!(!desk.shows_tab());
    assert_eq!(desk.report().map(|(_, result)| result), None);
    // One for the folder the user went to, and one as files moved.
    assert_eq!(desk.answer_status(), 2);
    assert!(desk.read(|this| stashes(this).running().is_none()));
    // It says there how it went.
    desk.select("a");
    assert!(desk.shows_tab());
    assert!(matches!(desk.report(), Some((_, Ok(Done::Applied)))));
}

// The dialog names what it is about. It used to act on whatever thread showed as the user
// confirmed, which could be in another folder.
#[test]
fn what_a_dialog_asks_about_is_done_where_it_was_opened() {
    run("confirms_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn confirms_in_scratch(cx: &mut TestAppContext) {
    let (repository, other) = (Repository::new("one"), Repository::new("two"));
    let mut desk = desk(&repository, &other.folder, cx);
    desk.answer_status();
    for each in [&repository, &other] {
        each.write("changed");
    }
    desk.update(|this, window, cx| this.ask_stash(window, cx));
    desk.select("c");
    desk.answer_status();
    desk.click("stash");
    desk.settle();
    assert_eq!(
        (repository.text(), other.text()),
        ("first".into(), "changed".into())
    );
    assert!(!desk.shows_tab());
    assert!(desk.report().is_none());
    desk.select("a");
    assert!(desk.shows_tab());
    assert!(matches!(desk.report(), Some((_, Ok(Done::Stashed)))));

    desk.answer_status();
    other.stash("Theirs");
    desk.click("stash-0-Drop");
    desk.settle();
    desk.select("c");
    desk.click("ok");
    desk.settle();
    assert!(repository.stashes().is_empty());
    assert_eq!(other.stashes(), ["Theirs"]);
}

#[test]
fn the_changes_of_a_stash_show_until_it_is_gone() {
    run("shows_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn shows_in_scratch(cx: &mut TestAppContext) {
    let (repository, other) = (Repository::new("one"), Repository::new("two"));
    repository.stash("One");
    repository.stash("Two");
    let mut desk = desk(&repository, &other.folder, cx);
    desk.answer_status();
    desk.open();
    let list = desk.read(|this| stashes(this).list().unwrap().clone().unwrap());
    let [two, one] = &list[..] else {
        panic!("two stashes");
    };
    let shown = |desk: &mut Scene| {
        let panel = desk.read(|this| {
            this.views()
                .unwrap()
                .changes
                .as_ref()
                .map(|(panel, _)| panel.clone())
        });
        panel.and_then(|panel| {
            panel.read_with(desk.cx, |panel, _| panel.shown_stash().map(str::to_owned))
        })
    };
    desk.update(|this, _, cx| this.show_stash(two, cx));
    assert_eq!(shown(&mut desk).as_ref(), Some(&two.oid));
    // It stays with its thread while another folder shows.
    desk.select("c");
    assert_eq!(shown(&mut desk), None);
    desk.select("a");
    assert_eq!(shown(&mut desk).as_ref(), Some(&two.oid));
    // Another program drops the one below it, and then it.
    repository.git(&["stash", "drop", "--quiet", "stash@{1}"]);
    desk.open();
    assert_eq!(shown(&mut desk).as_ref(), Some(&two.oid));
    repository.git(&["stash", "drop", "--quiet"]);
    desk.open();
    assert_eq!(shown(&mut desk), None);
    assert_ne!(one.oid, two.oid);
}
