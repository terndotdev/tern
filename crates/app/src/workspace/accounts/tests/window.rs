//! What the window does with the Claude accounts, by what the servers say and what shows:
//! two servers on this computer, which share the accounts, and one elsewhere.

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;

use gpui_kit::Entity;
use gpui_kit::VisualTestContext;
use tern_backend::{ConnectionStatus, Event};
use tern_providers::claude_shown::ShownAccounts;
use tern_providers_view::host::AddShown;

use super::*;
use crate::state::{AccountRequest, AccountStep, Input, Reading, Save};
use crate::workspace::test_support::snapshot;

const HERE: &str = "ws://127.0.0.1:3774";
/// Another one on this computer.
const BESIDE: &str = "ws://localhost:3775";
const AWAY: &str = "wss://away.invalid";
const SECOND: Duration = Duration::from_secs(1);
const LIMIT: Option<&str> = Some("usage_limit");
/// Later than any clock that runs this, so what was read stands.
const FAR: &str = "2099-01-01T00:00:00Z";

fn run(test: &str) {
    crate::workspace::test_support::run_in_scratch(&format!("{}::{test}", module_path!()));
}

struct Server {
    key: ServerKey,
    threads: Vec<ThreadShell>,
    recorded: Box<dyn FnMut() -> Vec<Recorded>>,
}

/// What a server was asked, as far as the accounts are concerned.
#[derive(Debug, Default, PartialEq)]
struct Went {
    /// The accounts whose folders Claude is to run in from now on.
    homes: Vec<String>,
    /// How often its sign-in is to be checked again.
    rechecks: usize,
    /// The threads whose stopped run goes on.
    resumed: Vec<String>,
}

impl Went {
    fn switched_to(account: &str) -> Self {
        Self {
            homes: vec![account.into()],
            rechecks: 1,
            resumed: Vec::new(),
        }
    }

    fn resumed(threads: &[&str]) -> Self {
        Self {
            resumed: threads.iter().map(|&thread| thread.into()).collect(),
            ..Self::default()
        }
    }
}

struct Desk<'a> {
    workspace: Entity<Workspace>,
    /// The folder of each account that is not the default one.
    folders: HashMap<String, PathBuf>,
    default_home: PathBuf,
    servers: HashMap<&'static str, Server>,
    cx: &'a mut VisualTestContext,
}

/// Limits of an account whose session is `used` up, read now.
fn limits(used: f64) -> serde_json::Value {
    json!({
        "checkedAt": jiff::Timestamp::now().to_string(),
        "windows": [{ "id": "five_hour", "kind": "session", "label": "Session",
                      "usedPercent": used, "resetsAt": FAR }]
    })
}

/// A window with accounts that have used that much, of which the first is the default one,
/// and with the three servers, whose Claude runs in the accounts' homes.
fn desk<'a>(accounts: &[(&str, f64)], automatic: bool, cx: &'a mut TestAppContext) -> Desk<'a> {
    let scratch = PathBuf::from(std::env::var_os("TERN_TEST_CLAUDE_FILES").unwrap());
    assert_eq!(std::env::var_os("HOME").unwrap(), scratch.join("home"));
    assert_eq!(std::env::var("TERN_KEYCHAIN").unwrap(), "off");
    let default_home = scratch.join("claude");
    assert_eq!(std::env::var_os("CLAUDE_CONFIG_DIR").unwrap(), default_home);
    let mut kept = Accounts::default();
    let mut folders = HashMap::new();
    for (index, (id, used)) in accounts.iter().enumerate() {
        let identity = logic::identity(&account(id)).unwrap();
        if index == 0 {
            fs::write(default_home.join(".claude.json"), account(id)).unwrap();
            kept.default_signed_in(Some(&identity));
        } else {
            let (name, path) = folder_for(id, &default_home);
            kept.add_in_folder(&identity, &name);
            folders.insert((*id).to_owned(), path);
        }
        let used = serde_json::from_value(limits(*used)).unwrap();
        assert!(kept.record(id, &used));
    }
    store::save(&kept).unwrap();
    cx.update(|cx| {
        gpui_kit::init(cx);
        let prefs = prefs::Prefs {
            dismissed_local: [local_server::home_origin(local_server::DEFAULT_PORT)].into(),
            auto_switch_claude: automatic,
            ..Default::default()
        };
        prefs::install(prefs, cx);
    });
    let mut workspace = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        let view = cx.new(|cx| Workspace::new(saved::Saved::default(), window, cx));
        cx.set_global(Links(view.downgrade()));
        workspace = Some(view.clone());
        Root::new(view, window, cx)
    });
    let mut desk = Desk {
        workspace: workspace.unwrap(),
        folders,
        default_home,
        servers: HashMap::new(),
        cx,
    };
    desk.cx.run_until_parked();
    for origin in [HERE, BESIDE, AWAY] {
        let key = ServerKey(origin.into());
        let recorded = desk.cx.update(|_, cx| {
            desk.workspace
                .update(cx, |this, cx| add_server(this, &key, Vec::new(), cx))
        });
        let server = Server {
            key,
            threads: Vec::new(),
            recorded: Box::new(recorded),
        };
        desk.servers.insert(origin, server);
        desk.set(origin, &[]);
        desk.receive(origin, Event::Config(desk.config(None)));
    }
    desk.look();
    assert_eq!(desk.signed_in().as_deref(), Some(accounts[0].0));
    for origin in [HERE, BESIDE, AWAY] {
        desk.went(origin);
    }
    desk
}

impl Desk<'_> {
    /// The config of a server whose Claude reports `limits`.
    fn config(&self, limits: Option<serde_json::Value>) -> ServerConfig {
        let mut config = serde_json::to_value(json!({
            "providers": [provider(CLAUDE, CLAUDE)],
            "settings": { "providerInstances": {} },
        }))
        .unwrap();
        if let Some(limits) = limits {
            config["providers"][0]["usageLimits"] = limits;
        }
        serde_json::from_value(config).unwrap()
    }

    fn receive(&mut self, origin: &str, event: Event) {
        let key = self.servers[origin].key.clone();
        self.cx.update(|_, cx| {
            self.workspace
                .update(cx, |this, cx| this.receive(&key, event, cx))
        });
        self.cx.run_until_parked();
    }

    /// Has the threads of a server be as these say, by their status and what failed, and
    /// keeps its others.
    fn set(&mut self, origin: &'static str, threads: &[(&str, &str, Option<&str>)]) {
        for event in self.rows(origin, threads) {
            self.receive(origin, event);
        }
    }

    fn rows(&mut self, origin: &str, threads: &[(&str, &str, Option<&str>)]) -> [Event; 2] {
        let rows = &mut self.servers.get_mut(origin).unwrap().threads;
        for (id, status, failed) in threads {
            let row = thread(id, CLAUDE, status, *failed);
            match rows.iter_mut().find(|row| row.id.0 == *id) {
                Some(shown) => *shown = row,
                None => rows.push(row),
            }
        }
        let shell = Shell {
            threads: rows.clone(),
            ..Shell::default()
        };
        let synchronized = serde_json::from_value(json!({ "kind": "synchronized" })).unwrap();
        [Event::Shell(snapshot(shell)), Event::Shell(synchronized)]
    }

    fn wait(&mut self, wait: Duration) {
        self.cx.executor().advance_clock(wait);
        self.cx.run_until_parked();
    }

    /// Lets the sign-in watch look.
    fn look(&mut self) {
        self.wait(tern_providers::claude_sign_in::POLL);
    }

    fn went(&mut self, origin: &str) -> Went {
        let recorded = (self.servers.get_mut(origin).unwrap().recorded)();
        let of_folder = |home: Option<String>| {
            let home = PathBuf::from(home?);
            let mut folders = self.folders.iter();
            let (account, _) = folders.find(|(_, folder)| **folder == home)?;
            Some(account.clone())
        };
        let homes = homes_saved(&recorded).into_iter();
        let homes = homes.map(|(_, home)| of_folder(home).unwrap_or_else(|| "default".into()));
        let rechecks = recorded
            .iter()
            .filter(|recorded| matches!(recorded, Recorded::RecheckSignIn(_)));
        let mut resumed: Vec<String> = dispatched(&recorded)
            .into_iter()
            .map(|command| match command {
                Command::MessageDispatch {
                    thread_id,
                    manual_continuation_of_run_id: Some(run),
                    ..
                } => {
                    assert_eq!(run.0, format!("run-{}", thread_id.0));
                    thread_id.0.clone()
                }
                command => panic!("unexpected command: {command:?}"),
            })
            .collect();
        resumed.sort();
        Went {
            homes: homes.collect(),
            rechecks: rechecks.count(),
            resumed,
        }
    }

    fn ask(&mut self, asked: AccountAsk) {
        ask(&self.workspace, asked, self.cx);
        self.cx.run_until_parked();
    }

    fn switch(&mut self, account: &str) {
        self.ask(AccountAsk::Switch(account.into()));
    }

    fn shown<R>(&mut self, read: impl FnOnce(&ShownAccounts) -> R) -> R {
        self.workspace.read_with(self.cx, |this, cx| {
            read(this.stage.pages.providers.read(cx).accounts())
        })
    }

    fn signed_in(&mut self) -> Option<String> {
        self.shown(|shown| shown.signed_in.clone())
    }

    fn error(&mut self) -> Option<AccountError> {
        self.shown(|shown| shown.error.clone())
    }

    /// The accounts in their order, as the list names them.
    fn names(&mut self) -> Vec<String> {
        self.shown(|shown| {
            let accounts = shown.accounts.iter();
            accounts.map(|account| account.name().to_owned()).collect()
        })
    }

    fn adding(&mut self) -> Option<AddShown> {
        self.workspace.read_with(self.cx, |this, cx| {
            this.stage.pages.providers.read(cx).adding().cloned()
        })
    }

    fn notice(&mut self) -> Option<String> {
        self.workspace
            .read_with(self.cx, |this, _| Some(this.state.notice()?.says.clone()))
    }

    /// The folders tern made, by name.
    fn made(&self) -> Vec<PathBuf> {
        let folders = fs::read_dir(profiles::profiles_dir().unwrap()).unwrap();
        folders.map(|entry| entry.unwrap().path()).collect()
    }

    /// The folder that was made since `before`.
    fn new_folder(&self, before: &[PathBuf]) -> PathBuf {
        let made = self.made();
        let mut new = made.into_iter().filter(|folder| !before.contains(folder));
        let folder = new.next().unwrap();
        assert!(new.next().is_none());
        folder
    }
}

fn sign_in(folder: &Path, id: &str) {
    fs::write(folder.join(".claude.json"), account(id)).unwrap();
}

#[test]
fn a_limit_moves_every_server_on_this_computer_and_what_it_stopped_goes_on_once() {
    run("limit_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn limit_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(&[("one", 10.), ("two", 10.)], true, cx);
    for (origin, thread) in [(HERE, "a"), (BESIDE, "b"), (AWAY, "c")] {
        desk.set(origin, &[(thread, "running", None)]);
    }
    // One elsewhere has accounts of its own.
    desk.set(AWAY, &[("c", "failed", LIMIT)]);
    assert_eq!(desk.signed_in().as_deref(), Some("one"));

    desk.set(HERE, &[("a", "failed", LIMIT)]);
    assert_eq!(desk.signed_in().as_deref(), Some("two"));
    assert!(desk.notice().unwrap().contains("two@example.com"));
    for origin in [HERE, BESIDE] {
        assert_eq!(desk.went(origin), Went::switched_to("two"), "{origin}");
    }
    // The turn of the other server ran on through the switch, and stops on the account
    // it began on.
    desk.wait(SECOND);
    desk.set(BESIDE, &[("b", "failed", LIMIT)]);
    desk.wait(SECOND * 3);
    assert_eq!(desk.went(HERE), Went::default());
    desk.wait(SECOND);
    assert_eq!(desk.went(HERE), Went::resumed(&["a"]));
    desk.wait(SECOND);
    assert_eq!(desk.went(BESIDE), Went::resumed(&["b"]));

    // The rows say so again until the turns begin.
    for (origin, thread) in [(HERE, "a"), (BESIDE, "b")] {
        desk.set(origin, &[(thread, "failed", LIMIT)]);
    }
    desk.wait(SECOND * 20);
    for origin in [HERE, BESIDE, AWAY] {
        assert_eq!(desk.went(origin), Went::default(), "{origin}");
    }
    assert_eq!(desk.signed_in().as_deref(), Some("two"));
}

#[test]
fn another_switch_by_hand_puts_off_what_waits_and_resumes_it_once() {
    run("by_hand_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn by_hand_in_scratch(cx: &mut TestAppContext) {
    let accounts = [("one", 100.), ("two", 10.), ("three", 10.)];
    let mut desk = desk(&accounts, false, cx);
    desk.set(HERE, &[("a", "failed", LIMIT), ("long", "running", None)]);
    desk.set(AWAY, &[("c", "failed", LIMIT)]);
    desk.wait(SECOND * 20);
    assert_eq!(desk.went(HERE), Went::default(), "the setting is off");

    desk.switch("two");
    assert_eq!(desk.went(HERE), Went::switched_to("two"));
    // A turn that ran on through it stops just after.
    desk.wait(SECOND);
    desk.set(HERE, &[("long", "failed", LIMIT)]);
    desk.wait(SECOND * 2);
    desk.switch("three");
    assert_eq!(desk.went(HERE), Went::switched_to("three"));
    desk.wait(SECOND * 4);
    assert_eq!(desk.went(HERE), Went::default(), "it is put off");
    desk.wait(SECOND);
    assert_eq!(desk.went(HERE), Went::resumed(&["a", "long"]));
    desk.wait(SECOND * 20);
    for origin in [HERE, BESIDE] {
        let went = desk.went(origin);
        assert_eq!(went.resumed, Vec::<String>::new(), "{origin}");
    }
    assert_eq!(desk.went(AWAY), Went::default());
}

#[test]
fn a_run_that_waits_goes_on_only_if_it_is_still_the_one_that_stopped() {
    run("gone_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn gone_in_scratch(cx: &mut TestAppContext) {
    let accounts = [("one", 100.), ("two", 10.), ("three", 10.)];
    let mut desk = desk(&accounts, false, cx);
    let stopped = ["deleted", "begun", "archived", "stays"];
    desk.set(HERE, &stopped.map(|thread| (thread, "failed", LIMIT)));
    desk.set(BESIDE, &[("b", "failed", LIMIT)]);
    desk.switch("two");
    desk.went(HERE);
    desk.went(BESIDE);
    let rows = &mut desk.servers.get_mut(HERE).unwrap().threads;
    rows.retain(|row| row.id.0 != "deleted");
    for row in rows {
        match row.id.0.as_str() {
            "begun" => row.latest_run_id = Some(RunId("another".into())),
            "archived" => row.archived_at = Some("2026-12-01T12:00:00Z".into()),
            _ => {}
        }
    }
    desk.set(HERE, &[]);
    let gone = ConnectionStatus::Disconnected("gone".into());
    desk.receive(BESIDE, Event::Status(gone));
    desk.wait(SECOND * 6);
    assert_eq!(desk.went(HERE), Went::resumed(&["stays"]));
    // It is not made up for once the server is back.
    desk.receive(BESIDE, Event::Status(ConnectionStatus::Connected));
    desk.wait(SECOND * 20);
    assert_eq!(desk.went(BESIDE), Went::default());

    // Signing in elsewhere outside tern takes back what waits.
    desk.switch("three");
    desk.went(HERE);
    let folder = desk.folders["three"].clone();
    desk.look();
    sign_in(&folder, "two");
    desk.look();
    assert_eq!(desk.signed_in().as_deref(), Some("two"));
    desk.wait(SECOND * 20);
    let went = desk.went(HERE);
    assert_eq!((went.rechecks, went.resumed.len()), (1, 0));
}

#[test]
fn with_every_account_full_the_runs_wait_until_the_one_in_use_has_room() {
    run("all_full_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn all_full_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(&[("one", 10.), ("two", 100.)], true, cx);
    desk.set(HERE, &[("a", "running", None)]);
    desk.set(BESIDE, &[("b", "running", None)]);
    let full = desk.config(Some(limits(100.)));
    desk.receive(HERE, Event::Config(full));
    for (origin, thread) in [(HERE, "a"), (BESIDE, "b")] {
        desk.set(origin, &[(thread, "failed", LIMIT)]);
    }
    assert!(desk.shown(|shown| matches!(shown.all_limited, Some(Some(_)))));
    let told = desk.notice();
    assert!(told.is_some());
    desk.wait(SECOND * 20);
    assert_eq!(desk.went(HERE), Went::default());

    // What one server reads is so for both.
    let free = desk.config(Some(limits(1.)));
    desk.receive(HERE, Event::Config(free));
    assert_eq!(desk.went(HERE), Went::resumed(&["a"]));
    assert_eq!(desk.went(BESIDE), Went::resumed(&["b"]));
    assert_ne!(desk.notice(), told);
    assert_eq!(desk.shown(|shown| shown.all_limited), None);
    assert_eq!(desk.signed_in().as_deref(), Some("one"));
    desk.wait(SECOND * 20);
    assert_eq!(desk.went(HERE), Went::default());
}

#[test]
fn a_switch_by_hand_says_that_the_turns_running_go_on_until_they_ended() {
    run("running_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn running_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(&[("one", 10.), ("two", 10.)], false, cx);
    let running = |desk: &mut Desk| {
        let name = desk.shown(|shown| shown.running_notice.clone());
        name.map(|name| name.text)
    };
    desk.set(AWAY, &[("c", "running", None)]);
    desk.switch("two");
    assert_eq!(running(&mut desk), None, "it has accounts of its own");
    assert_eq!(desk.notice(), None);
    desk.set(BESIDE, &[("b", "running", None)]);
    desk.switch("one");
    assert_eq!(running(&mut desk).as_deref(), Some("one@example.com"));
    let said = desk.notice();
    assert!(said.as_ref().unwrap().contains("one@example.com"));
    desk.set(BESIDE, &[("b", "completed", None)]);
    assert_eq!(running(&mut desk), None);
    assert_eq!(desk.notice(), said);
}

#[test]
fn adding_an_account_can_be_stopped_until_its_folder_names_one() {
    run("cancel_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn cancel_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(&[("one", 10.), ("two", 10.)], false, cx);
    let before = desk.made();
    let binary = fake_claude(desk.default_home.parent().unwrap(), true);
    let mut config = desk.config(None);
    let saved = json!({ "driver": CLAUDE, "config": { "binaryPath": binary } });
    let instances = &mut config.settings.provider_instances;
    instances.insert(CLAUDE.into(), saved);
    desk.receive(HERE, Event::Config(config));

    // The folder goes, and nothing is kept of it.
    desk.ask(AccountAsk::Add);
    let folder = desk.new_folder(&before);
    let adding = desk.adding().unwrap();
    assert_eq!(adding.adding.phase, Phase::SigningIn);
    assert!(adding.terminal.is_some());
    desk.ask(AccountAsk::CancelAdding);
    assert!(desk.adding().is_none());
    desk.wait(SECOND);
    assert!(!folder.exists());

    // One that names an account by then is kept, after what runs.
    desk.ask(AccountAsk::Add);
    let folder = desk.new_folder(&before);
    sign_in(&folder, "three");
    desk.ask(AccountAsk::CancelAdding);
    desk.wait(SECOND);
    assert!(folder.exists());
    let names = ["one", "two", "three"].map(|id| format!("{id}@example.com"));
    assert_eq!(desk.names(), names);

    // The shell that ends stops it as the user would.
    let before = desk.made();
    desk.ask(AccountAsk::Add);
    let folder = desk.new_folder(&before);
    let (key, terminal) = desk.workspace.read_with(desk.cx, |this, _| {
        let terminal = this.state.adding_terminal().unwrap();
        let terminal = this.state.setup_terminal(terminal).unwrap();
        (terminal.server.clone(), terminal.name.clone())
    });
    let exited = AttachEvent::Exited { exit_code: Some(0) };
    let thread = ThreadId(add::TERMINAL_THREAD.to_owned());
    desk.cx.update(|_, cx| {
        desk.workspace.update(cx, |this, cx| {
            this.receive_terminal(&key, thread, terminal, exited, cx)
        })
    });
    desk.cx.run_until_parked();
    assert!(desk.adding().is_none());
    desk.wait(SECOND);
    assert!(!folder.exists());

    // Once the folder names one, it is kept whatever the user does, and an account that
    // is signed in elsewhere is not kept twice.
    desk.ask(AccountAsk::Add);
    let folder = desk.new_folder(&before);
    sign_in(&folder, "two");
    desk.look();
    let keeping = Phase::Keeping {
        added: "two".into(),
    };
    assert_eq!(desk.adding().unwrap().adding.phase, keeping);
    desk.ask(AccountAsk::CancelAdding);
    assert!(folder.exists());
    desk.wait(SECOND * 2);
    assert!(!folder.exists());
    let account = "two".to_owned();
    assert_eq!(desk.error(), Some(AccountError::AlreadyKept { account }));
    assert_eq!(desk.names(), names);
}

#[test]
fn an_account_is_named_moved_and_removed_one_step_after_the_other() {
    run("steps_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn steps_in_scratch(cx: &mut TestAppContext) {
    let accounts = [("one", 10.), ("two", 10.), ("three", 10.)];
    let mut desk = desk(&accounts, false, cx);
    let binary = fake_claude(desk.default_home.parent().unwrap(), true);
    let mut config = desk.config(None);
    let saved = json!({ "driver": CLAUDE, "config": { "binaryPath": binary } });
    let instances = &mut config.settings.provider_instances;
    instances.insert(CLAUDE.into(), saved);
    desk.receive(HERE, Event::Config(config));
    // A second step while one is under way is not taken up.
    for label in ["Work", "Studio"] {
        let (account, label) = ("two".into(), label.into());
        ask(
            &desk.workspace,
            AccountAsk::Rename { account, label },
            desk.cx,
        );
    }
    desk.cx.run_until_parked();
    let mail = |id: &str| format!("{id}@example.com");
    assert_eq!(desk.names(), [mail("one"), "Work".into(), mail("three")]);
    desk.ask(AccountAsk::Move {
        account: "three".into(),
        slot: 0,
    });
    assert_eq!(desk.names(), [mail("three"), mail("one"), "Work".into()]);
    assert_eq!(store::load().accounts[0].id, "three");

    // An account that a turn from before a switch still runs on stays until it ends.
    desk.switch("two");
    desk.set(HERE, &[("a", "running", None)]);
    desk.switch("three");
    desk.ask(AccountAsk::Remove("two".into()));
    assert_eq!(desk.error(), Some(AccountError::StillRunning));
    for (account, error) in [
        ("three", AccountError::InUse),
        ("one", AccountError::DefaultHome),
    ] {
        desk.ask(AccountAsk::Remove(account.into()));
        assert_eq!(desk.error(), Some(error));
    }
    desk.set(HERE, &[("a", "completed", None)]);
    let folder = desk.folders["two"].clone();
    assert!(folder.exists());
    desk.ask(AccountAsk::Remove("two".into()));
    assert_eq!(desk.error(), None);
    assert!(!folder.exists());
    assert_eq!(desk.names(), [mail("three"), mail("one")]);
}

#[test]
fn an_account_that_is_signed_out_signs_in_again_to_its_place() {
    run("again_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn again_in_scratch(cx: &mut TestAppContext) {
    let accounts = [("one", 10.), ("two", 10.), ("three", 10.)];
    let mut desk = desk(&accounts, false, cx);
    // Its folder was signed out outside tern, which shows as Claude is to go there.
    let folder = desk.folders["two"].clone();
    fs::write(folder.join(".claude.json"), "{}").unwrap();
    desk.switch("two");
    assert_eq!(desk.error(), Some(AccountError::NeedsSignIn));
    assert_eq!(desk.signed_in().as_deref(), Some("one"));
    assert_eq!(desk.went(HERE), Went::default());

    let before = desk.made();
    desk.ask(AccountAsk::SignInAgain("two".into()));
    let folder = desk.new_folder(&before);
    let again = desk.adding().unwrap().adding.again.unwrap();
    assert_eq!(again.text, "two@example.com");
    sign_in(&folder, "two");
    desk.look();
    desk.wait(SECOND * 2);
    let finished = Phase::Finished {
        added: "two".into(),
    };
    assert_eq!(desk.adding().unwrap().adding.phase, finished);
    let names = ["one", "two", "three"].map(|id| format!("{id}@example.com"));
    assert_eq!(desk.names(), names);
    desk.folders.insert("two".into(), folder);
    desk.ask(AccountAsk::FinishAdding(Choice::Switch));
    assert!(desk.adding().is_none());
    assert_eq!(desk.signed_in().as_deref(), Some("two"));
    for origin in [HERE, BESIDE] {
        assert_eq!(desk.went(origin), Went::switched_to("two"));
    }
    assert_eq!(desk.went(AWAY), Went::default());
}

#[test]
fn signing_in_again_keeps_the_folder_claude_runs_in() {
    run("here_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn here_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(&[("one", 10.), ("two", 10.)], false, cx);
    desk.switch("two");
    let folder = desk.folders["two"].clone();
    let path = folder.to_string_lossy().into_owned();
    let binary = fake_claude(desk.default_home.parent().unwrap(), true);
    let mut config = desk.config(None);
    let saved = json!({ "driver": CLAUDE, "config": { "binaryPath": binary, "homePath": path } });
    config
        .settings
        .provider_instances
        .insert(CLAUDE.into(), saved);
    desk.receive(HERE, Event::Config(config));
    desk.look();
    for origin in [HERE, BESIDE] {
        desk.went(origin);
    }
    let (made, names) = (desk.made(), desk.names());
    let here = || AccountAsk::SignInHere {
        instance: CLAUDE.into(),
    };
    let named = |folder: &Path| profiles::identity_in(&folder.join(".claude.json")).unwrap();

    // To the same account: what it had stays, and the servers look at it again.
    desk.ask(here());
    assert!(desk.adding().unwrap().terminal.is_some());
    sign_in(&folder, "two");
    desk.ask(AccountAsk::CancelAdding);
    desk.wait(SECOND);
    assert_eq!(desk.error(), None);
    assert_eq!(named(&folder).unwrap().id, "two");
    assert_eq!(desk.went(HERE).rechecks, 1);

    // To another one, which the folder is not for: it is signed out there, and the folder
    // stays as Claude runs in it.
    desk.ask(here());
    sign_in(&folder, "other");
    desk.ask(AccountAsk::CancelAdding);
    desk.wait(SECOND);
    let Some(AccountError::SignedInToAnother { other }) = desk.error() else {
        panic!("it is another account");
    };
    assert_eq!(other.text, "other@example.com");
    assert_eq!(named(&folder), None);
    assert_eq!((desk.made(), desk.names()), (made, names));
    let list = store::load();
    assert_eq!(
        list.get("two").unwrap().folder(),
        folder.file_name().unwrap().to_str()
    );
}

// The window looks every other second for as long as tern runs.
#[test]
fn a_look_at_the_sign_in_draws_the_window_only_for_what_is_new() {
    run("look_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn look_in_scratch(cx: &mut TestAppContext) {
    let mut desk = desk(&[("one", 10.), ("two", 10.)], true, cx);
    let drawn = Rc::new(Cell::new(0));
    let count = drawn.clone();
    let workspace = desk.workspace.clone();
    let _observed = desk
        .cx
        .update(|_, cx| cx.observe(&workspace, move |_, _| count.set(count.get() + 1)));
    for _ in 0..3 {
        desk.look();
    }
    assert_eq!(drawn.take(), 0);
    sign_in(&desk.default_home.clone(), "four");
    desk.look();
    assert!(drawn.take() > 0);
    assert_eq!(desk.signed_in().as_deref(), Some("four"));
    assert_eq!(desk.names().len(), 3);

    // The window draws its footer itself.
    for says in [
        Input::Notice(Some("one".into())),
        Input::Failed("two".into()),
        Input::Notice(None),
        Input::FailureGone,
    ] {
        desk.workspace
            .update(desk.cx, |this, cx| this.take_again(says, cx));
        desk.cx.run_until_parked();
        assert!(drawn.take() > 0);
    }
}

#[test]
fn a_list_that_takes_long_to_write_does_not_undo_the_ones_after_it() {
    run("writes_in_scratch");
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn writes_in_scratch(cx: &mut TestAppContext) {
    let desk = desk(&[("one", 10.), ("two", 10.)], false, cx);
    let old = store::load();
    let named = || store::load().get("two").unwrap().name().to_owned();
    let mut new = old.clone();
    new.rename("two", "Work");
    let (step, list, plan) = (Box::new(old.clone()), Box::new(new.clone()), Box::new(new));
    let (_asked, ticket) = tern_core::Asked::new();
    let rename = AccountStep::Rename {
        account: "two".into(),
        label: "Work".into(),
    };
    let plan = Reading::Plan(plan);
    for request in [
        AccountRequest::Step {
            list: step,
            step: rename,
            ticket,
        },
        Save::List(list).into(),
        Save::Reading {
            signed_in: None,
            what: plan,
        }
        .into(),
    ] {
        let write = {
            let old = old.clone();
            move || store::save(&old).unwrap()
        };
        let slow = desk.cx.update(|_, cx| {
            desk.workspace.update(cx, |this, cx| {
                let slow = this.runs.account_writes.in_turn(write);
                this.ask_of_accounts(request, cx);
                slow
            })
        });
        desk.cx.run_until_parked();
        assert_ne!(named(), "Work", "it waits for the list before it");
        desk.cx.executor().spawn(slow).detach();
        desk.cx.run_until_parked();
        assert_eq!(named(), "Work");
        store::save(&old).unwrap();
    }
}
