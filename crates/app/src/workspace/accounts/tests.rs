use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui_kit::component::Root;
use gpui_kit::{AppContext as _, Context, TestAppContext, px, size};
use serde_json::json;
use tern_backend::{Backend, Recorded};
use tern_connections::servers::ServerKey;
use tern_connections::{local_server, saved};
use tern_core::Shell;
use tern_protocol::command::Command;
use tern_protocol::ids::{RunId, ThreadId};
use tern_protocol::server::ServerConfig;
use tern_protocol::shell::ShellThreadStatus;
use tern_protocol::shell::ThreadShell;
use tern_protocol::terminal::AttachEvent;
use tern_protocol::usage_limits::{CheckClaudeAccountInput, CheckedClaudeAccount};
use tern_providers::claude_usage::CheckFailure;
use tokio::sync::oneshot;

use tern_providers::claude_accounts::{Accounts, Home};
use tern_providers::claude_add::{self as add, Phase};

use super::{
    AccountError, Choice, Why, add_claude_account, check_claude_accounts, claude_run,
    finish_adding_claude, logic, profiles, store, switch_claude_account,
};
use crate::prefs;
use crate::workspace::{Links, Workspace};

mod window;

/// The driver of Claude Code providers.
const CLAUDE: &str = "claudeAgent";

#[test]
fn switching_moves_claude_to_the_accounts_folder() {
    crate::workspace::test_support::run_in_scratch(concat!(module_path!(), "::switch_in_scratch"));
}

fn thread(id: &str, instance: &str, status: &str, error_class: Option<&str>) -> ThreadShell {
    serde_json::from_value(json!({
        "id": id, "projectId": "project", "title": id,
        "modelSelection": { "instanceId": instance, "model": "fake-model" },
        "runtimeMode": "full-access", "interactionMode": "default",
        "lineage": { "relationshipToParent": null }, "status": status,
        "createdAt": "2026-12-01T12:00:00Z", "updatedAt": "2026-12-01T12:00:00Z",
        "latestRunId": format!("run-{id}"), "lastErrorClass": error_class
    }))
    .unwrap()
}

fn provider(instance: &str, driver: &str) -> serde_json::Value {
    json!({
        "instanceId": instance, "driver": driver, "enabled": true, "installed": true,
        "status": "ready", "models": []
    })
}

fn config() -> ServerConfig {
    serde_json::from_value(json!({
        "providers": [
            provider(CLAUDE, CLAUDE), provider("separate-claude", CLAUDE),
            provider("codex", "codex")
        ],
        "settings": { "providerInstances": {
            "separate-claude": { "driver": CLAUDE, "config": { "homePath": "/fake-other-home" } }
        } }
    }))
    .unwrap()
}

fn add_server(
    this: &mut Workspace,
    key: &ServerKey,
    threads: Vec<ThreadShell>,
    cx: &mut Context<Workspace>,
) -> impl FnMut() -> Vec<Recorded> + use<> {
    let (backend, received) = Backend::record_requests();
    let shell = Shell {
        threads,
        synchronized: true,
        ..Default::default()
    };
    this.add_server(key, backend, shell, cx);
    received
}

/// The commands among `recorded`.
fn dispatched(recorded: &[Recorded]) -> Vec<&Command> {
    recorded
        .iter()
        .filter_map(|recorded| match recorded {
            Recorded::Dispatch(command) => Some(command),
            _ => None,
        })
        .collect()
}

/// The homes `recorded` saved, by instance.
fn homes_saved(recorded: &[Recorded]) -> Vec<(String, Option<String>)> {
    recorded
        .iter()
        .filter_map(|recorded| match recorded {
            Recorded::Settings(input) => {
                let mutation = input.provider_instance_mutation.as_ref()?;
                Some((
                    mutation["instanceId"].as_str()?.to_owned(),
                    mutation["instance"]["config"]["homePath"]
                        .as_str()
                        .map(str::to_owned),
                ))
            }
            _ => None,
        })
        .collect()
}

fn account(id: &str) -> String {
    json!({ "oauthAccount": { "accountUuid": id, "emailAddress": format!("{id}@example.com") } })
        .to_string()
}

/// A fake `claude` that signs its folder out on `auth logout`, as Claude
/// Code does, or refuses to when `works` is false.
#[cfg(windows)]
fn fake_claude(scratch: &Path, works: bool) -> String {
    let path = scratch.join(if works {
        "claude-ok.cmd"
    } else {
        "claude-broken.cmd"
    });
    let script = if works {
        "@if not \"%1 %2\"==\"auth logout\" exit /b 2\r\n@echo {}> \"%CLAUDE_CONFIG_DIR%\\.claude.json\"\r\n"
    } else {
        "@echo fake: could not sign out 1>&2\r\n@exit /b 1\r\n"
    };
    fs::write(&path, script).unwrap();
    path.display().to_string()
}

/// A fake `claude` that signs its folder out on `auth logout`, as Claude
/// Code does, or refuses to when `works` is false.
#[cfg(unix)]
fn fake_claude(scratch: &Path, works: bool) -> String {
    use std::os::unix::fs::PermissionsExt as _;

    let path = scratch.join(if works { "claude-ok" } else { "claude-broken" });
    let script = if works {
        "#!/bin/sh\n[ \"$1 $2\" = 'auth logout' ] || exit 2\nprintf '{}' > \"$CLAUDE_CONFIG_DIR/.claude.json\"\n"
    } else {
        "#!/bin/sh\necho 'fake: could not sign out' >&2\nexit 1\n"
    };
    fs::write(&path, script).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    path.display().to_string()
}

/// The name of the one folder that was made.
fn only_folder() -> String {
    let mut folders = fs::read_dir(profiles::profiles_dir().unwrap()).unwrap();
    let folder = folders.next().unwrap().unwrap();
    assert!(folders.next().is_none());
    folder.file_name().into_string().unwrap()
}

/// A new account folder signed in to `id`.
fn folder_for(id: &str, default_home: &Path) -> (String, PathBuf) {
    let name = profiles::make_folder(default_home).unwrap();
    let path = profiles::profile_path(&name).unwrap();
    fs::write(path.join(".claude.json"), account(id)).unwrap();
    (name, path)
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn switch_in_scratch(cx: &mut TestAppContext) {
    let scratch = PathBuf::from(std::env::var_os("TERN_TEST_CLAUDE_FILES").unwrap());
    assert_eq!(
        std::env::current_dir().unwrap().canonicalize().unwrap(),
        scratch.canonicalize().unwrap()
    );
    assert_eq!(std::env::var_os("HOME").unwrap(), scratch.join("home"));
    assert_eq!(std::env::var("TERN_KEYCHAIN").unwrap(), "off");
    // The default home is the scratch `CLAUDE_CONFIG_DIR`, with the user's
    // own skills and memory in it.
    let default_home = scratch.join("claude");
    assert_eq!(std::env::var_os("CLAUDE_CONFIG_DIR").unwrap(), default_home);
    fs::create_dir(default_home.join("skills")).unwrap();
    fs::write(default_home.join("CLAUDE.md"), "be").unwrap();
    fs::write(default_home.join(".claude.json"), account("before")).unwrap();

    // A folder shares the user's content and the sessions, and keeps its
    // own sign-in.
    let (after_folder, after_path) = folder_for("after", &default_home);
    for shared in ["skills", "projects", "file-history"] {
        assert_eq!(
            after_path.join(shared).canonicalize().unwrap(),
            default_home.join(shared).canonicalize().unwrap(),
            "{shared}"
        );
    }
    fs::write(after_path.join("CLAUDE.md"), "be kind").unwrap();
    assert!(default_home.join("projects").is_dir(), "made to be shared");
    assert!(
        after_path.join("agents").symlink_metadata().is_err(),
        "none to share"
    );
    assert!(!after_path.join(".claude.json").is_symlink());

    let mut accounts = Accounts::default();
    let identity = |id: &str| logic::identity(&account(id)).unwrap();
    accounts.default_signed_in(Some(&identity("before")));
    accounts.add_in_folder(&identity("after"), &after_folder);
    accounts.add_in_folder(&identity("missing"), "account-gone");
    accounts.signed_out("missing");
    store::save(&accounts).unwrap();

    // Folders left by a tern that quit while adding: one signed in to an
    // account not kept yet, one signed in to nobody.
    let (left_folder, _) = folder_for("left", &default_home);
    let empty = profiles::make_folder(&default_home).unwrap();
    assert!(store::settle_leftovers(&mut accounts));
    assert_eq!(accounts.get("left").unwrap().folder(), Some(&*left_folder));
    assert!(!profiles::profile_path(&empty).unwrap().exists());
    assert!(after_path.exists(), "an account's own folder stays");
    assert!(!store::settle_leftovers(&mut accounts));
    accounts.remove("left");
    profiles::remove_folder(&left_folder).unwrap();
    store::save(&accounts).unwrap();

    cx.update(|cx| {
        gpui_kit::component::init(cx);
        prefs::install(
            prefs::Prefs {
                dismissed_local: [local_server::home_origin(local_server::DEFAULT_PORT)].into(),
                ..Default::default()
            },
            cx,
        );
    });
    let mut workspace = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        let view = cx.new(|cx| Workspace::new(saved::Saved::default(), window, cx));
        cx.set_global(Links(view.downgrade()));
        workspace = Some(view.clone());
        Root::new(view, window, cx)
    });
    let workspace = workspace.unwrap();
    cx.run_until_parked();
    let local = ServerKey("ws://127.0.0.1:3774".into());
    let remote = ServerKey("wss://fake-remote.invalid".into());
    let limit = Some("usage_limit");
    let (mut local_requests, mut remote_requests) = cx.update(|_, cx| {
        workspace.update(cx, |this, cx| {
            assert!(this.servers().is_empty());
            assert!(!prefs::get(cx).auto_switch_claude);
            let local_requests = add_server(
                this,
                &local,
                vec![
                    thread("paused", CLAUDE, "failed", limit),
                    thread("already-resumed", CLAUDE, "failed", limit),
                    thread("during-switch", CLAUDE, "running", None),
                    thread("late-stop", CLAUDE, "running", None),
                    thread("codex-limit", "codex", "failed", limit),
                    thread("separate-home", "separate-claude", "failed", limit),
                    thread("other-error", CLAUDE, "failed", Some("provider_error")),
                ],
                cx,
            );
            this.claude_runs_changed(&local, cx);
            // A shell can arrive before its provider config.
            this.set_config(&local, config(), cx);
            let stopped = vec![thread("remote", CLAUDE, "failed", limit)];
            let remote_requests = add_server(this, &remote, stopped, cx);
            this.set_config(&remote, config(), cx);
            this.claude_runs_changed(&remote, cx);
            (local_requests, remote_requests)
        })
    });
    // The watch finds Claude in the default home.
    cx.background_executor
        .advance_clock(tern_providers::claude_sign_in::POLL);
    cx.run_until_parked();
    cx.update(|_, cx| {
        let this = workspace.read(cx);
        assert_eq!(this.state.claude_signed_in(), Some("before"));
    });

    for (target, error) in [
        ("before", AccountError::AlreadyActive),
        ("missing", AccountError::NeedsSignIn),
    ] {
        cx.update(|_, cx| switch_claude_account(target.into(), cx));
        cx.run_until_parked();
        cx.update(|_, cx| {
            let this = workspace.read(cx);
            assert_eq!(this.state.shown_accounts().error, Some(error));
            assert!(!this.claude.switching.sign_in_is_stale(jiff::Timestamp::MIN));
        });
        assert!(homes_saved(&local_requests()).is_empty());
    }

    cx.update(|_, cx| {
        switch_claude_account("after".into(), cx);
        workspace.update(cx, |this, cx| {
            assert!(this.state.accounts_busy());
            let stopped = thread("during-switch", CLAUDE, "failed", limit);
            this.change_shell_of(&local, |shell| shell.threads[2] = stopped, cx);
            this.claude_runs_changed(&local, cx);
        });
    });
    cx.run_until_parked();
    // Only the instance in the accounts' homes moves, to the folder.
    let switched = local_requests();
    assert_eq!(
        homes_saved(&switched),
        [(
            CLAUDE.to_owned(),
            Some(after_path.to_string_lossy().into_owned())
        )]
    );
    assert!(
        switched
            .iter()
            .any(|recorded| matches!(recorded, Recorded::RecheckSignIn(id) if id == CLAUDE))
    );
    // The turn running is left alone.
    assert!(dispatched(&switched).is_empty());
    cx.update(|_, cx| {
        workspace.update(cx, |this, cx| {
            assert_eq!(this.state.claude_signed_in(), Some("after"));
            assert!(this.state.shown_accounts().error.is_none());
            // A look that began before the switch.
            this.claude_signed_in(Some("before".into()), None, jiff::Timestamp::MIN, cx);
            assert_eq!(this.state.claude_signed_in(), Some("after"));
            let change = |shell: &mut Shell| {
                let rows = &mut shell.threads;
                rows[1].status = ShellThreadStatus::Running;
                rows[1].latest_run_id = Some(RunId("resumed-run".into()));
                rows[3] = thread("late-stop", CLAUDE, "failed", limit);
                rows.push(thread("new-after-switch", CLAUDE, "failed", limit));
            };
            this.change_shell_of(&local, change, cx);
            this.claude_runs_changed(&local, cx);
            this.claude_runs_changed(&local, cx);
        });
    });
    // The default home is never written.
    assert_eq!(
        fs::read_to_string(default_home.join(".claude.json")).unwrap(),
        account("before")
    );

    cx.run_until_parked();
    cx.background_executor
        .advance_clock(logic::RESUME_AFTER - Duration::from_secs(1));
    cx.run_until_parked();
    assert!(dispatched(&local_requests()).is_empty());
    cx.background_executor.advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    let recorded = local_requests();
    let mut resumed: Vec<_> = dispatched(&recorded)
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
    assert_eq!(resumed, ["during-switch", "late-stop", "paused"]);
    assert!(remote_requests().is_empty());
    // The watch now reads the folder Claude runs in.
    cx.background_executor
        .advance_clock(tern_providers::claude_sign_in::POLL);
    cx.run_until_parked();
    cx.update(|_, cx| {
        let this = workspace.read(cx);
        assert_eq!(this.state.claude_signed_in(), Some("after"));
        assert!(this.state.shown_accounts().error.is_none());
    });

    // A turn that began before the switch and stops on its limit long after
    // it stopped on the account left: it carries on with the one in use, and
    // until it ends that account stays.
    cx.update(|_, cx| {
        workspace.update(cx, |this, cx| {
            let long = thread("long", CLAUDE, "running", None);
            let run = claude_run(&local, long.id.clone(), RunId("run-long".into()));
            this.change_shell_of(&local, |shell| shell.threads.push(long), cx);
            this.claude.switching.switched(
                Why::AfterAdding,
                Some("other"),
                [run].into(),
                jiff::Timestamp::now(),
            );
            assert!(this.claude_run_left_on("other"));
            let stopped = thread("long", CLAUDE, "failed", limit);
            let change = |shell: &mut Shell| *shell.threads.last_mut().unwrap() = stopped;
            this.change_shell_of(&local, change, cx);
            this.claude_runs_changed(&local, cx);
            assert!(!this.claude_run_left_on("other"));
        });
    });
    assert!(matches!(
        dispatched(&local_requests())[..],
        [Command::MessageDispatch { thread_id, .. }] if thread_id.0 == "long"
    ));

    // Removing: never the account in use or the default one, and a folder
    // only once Claude Code has signed it out.
    let (ok, broken) = (fake_claude(&scratch, true), fake_claude(&scratch, false));
    let mut list = store::load();
    let (third_folder, third_path) = folder_for("third", &default_home);
    list.add_in_folder(&identity("third"), &third_folder);
    for (id, error) in [
        ("after", AccountError::InUse),
        ("before", AccountError::DefaultHome),
    ] {
        assert_eq!(store::remove(&mut list, Some("after"), id, &ok), Err(error));
    }
    let failed = store::remove(&mut list, Some("after"), "third", &broken);
    assert!(
        matches!(&failed, Err(AccountError::LogoutFailed(said)) if said.contains("could not sign out")),
        "{failed:?}"
    );
    assert!(third_path.is_dir());
    assert!(list.get("third").is_some());
    store::remove(&mut list, Some("after"), "third", &ok).unwrap();
    assert!(!third_path.exists());
    assert!(list.get("third").is_none());
    // Only the link went, not what it pointed to.
    assert!(default_home.join("skills").is_dir());
    assert_eq!(
        fs::read_to_string(default_home.join("CLAUDE.md")).unwrap(),
        "be kind"
    );
    // An account signed out of its folder outside tern can be removed too.
    store::remove(&mut list, Some("after"), "missing", &broken).unwrap();

    // A folder signed in to an account kept already goes again.
    let (twice, twice_path) = folder_for("before", &default_home);
    assert_eq!(
        store::keep_added(&mut list, &twice, &ok).map(|identity| identity.id),
        Err(AccountError::AlreadyKept)
    );
    assert!(!twice_path.exists());
    assert_eq!(list.get("before").unwrap().home, Home::Default);

    // A reading queued before a rename must keep the current label, and an
    // account edit queued before the reading must keep its new model window.
    let mut usage = store::load();
    let limits = serde_json::from_value(json!({
        "checkedAt": "2026-12-11T10:00:00Z",
        "windows": [{
            "id": "opus", "kind": "weekly", "label": "Weekly · Opus", "usedPercent": 80
        }]
    }))
    .unwrap();
    assert!(usage.record_comparison("after", &limits));
    let mut edit = store::load();
    store::rename(&mut edit, "after", "Work").unwrap();
    store::save_usage(usage.get("after").unwrap()).unwrap();
    assert_eq!(store::load().get("after").unwrap().name(), "Work");
    store::rename(&mut edit, "after", "Studio").unwrap();
    let saved = store::load();
    let after = saved.get("after").unwrap();
    assert_eq!(after.name(), "Studio");
    assert_eq!(
        after.comparison_limits.as_ref().unwrap().windows[0].id,
        "opus"
    );
}

#[test]
fn a_refresh_reads_every_account_once_and_switching_goes_by_it() {
    crate::workspace::test_support::run_in_scratch(concat!(module_path!(), "::refresh_in_scratch"));
}

type Asked = (
    CheckClaudeAccountInput,
    oneshot::Sender<Result<CheckedClaudeAccount, String>>,
);

/// The accounts `recorded` asked the server to check, by home.
fn checks_asked(recorded: Vec<Recorded>) -> Vec<Asked> {
    let mut asked: Vec<Asked> = recorded
        .into_iter()
        .filter_map(|recorded| match recorded {
            Recorded::CheckClaudeAccount(input, reply) => Some((input, reply)),
            _ => None,
        })
        .collect();
    asked.sort_by(|(a, _), (b, _)| a.home_path.cmp(&b.home_path));
    asked
}

/// The server's answer for the account `id`, read at `at`.
fn read(id: &str, at: &str, windows: &[(&str, &str, f64)]) -> Result<CheckedClaudeAccount, String> {
    let windows: Vec<_> = windows
        .iter()
        .map(|(id, kind, used)| {
            json!({ "id": id, "kind": kind, "label": id, "usedPercent": used,
                    "resetsAt": "2099-01-01T00:00:00Z" })
        })
        .collect();
    Ok(serde_json::from_value(json!({
        "email": format!("{id}@example.com"),
        "limits": { "checkedAt": at, "windows": windows },
    }))
    .unwrap())
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn refresh_in_scratch(cx: &mut TestAppContext) {
    let scratch = PathBuf::from(std::env::var_os("TERN_TEST_CLAUDE_FILES").unwrap());
    assert_eq!(std::env::var_os("HOME").unwrap(), scratch.join("home"));
    assert_eq!(std::env::var("TERN_KEYCHAIN").unwrap(), "off");
    let default_home = scratch.join("claude");
    fs::write(default_home.join(".claude.json"), account("mine")).unwrap();
    let identity = |id: &str| logic::identity(&account(id)).unwrap();
    let mut accounts = Accounts::default();
    accounts.default_signed_in(Some(&identity("mine")));
    let (full_folder, full) = folder_for("full", &default_home);
    let (free_folder, free) = folder_for("free", &default_home);
    accounts.add_in_folder(&identity("full"), &full_folder);
    accounts.add_in_folder(&identity("free"), &free_folder);
    accounts.add_in_folder(&identity("gone"), "account-gone");
    accounts.signed_out("gone");
    store::save(&accounts).unwrap();
    let (full, free) = (full.display().to_string(), free.display().to_string());

    cx.update(|cx| {
        gpui_kit::component::init(cx);
        prefs::install(
            prefs::Prefs {
                dismissed_local: [local_server::home_origin(local_server::DEFAULT_PORT)].into(),
                auto_switch_claude: true,
                ..Default::default()
            },
            cx,
        );
    });
    let mut workspace = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        let view = cx.new(|cx| Workspace::new(saved::Saved::default(), window, cx));
        cx.set_global(Links(view.downgrade()));
        workspace = Some(view.clone());
        Root::new(view, window, cx)
    });
    let workspace = workspace.unwrap();
    cx.run_until_parked();
    let local = ServerKey("ws://127.0.0.1:3774".into());
    let mut requests = cx.update(|_, cx| {
        workspace.update(cx, |this, cx| {
            let requests = add_server(this, &local, Vec::new(), cx);
            this.set_config(&local, config(), cx);
            this.activate(&local, cx);
            requests
        })
    });
    cx.background_executor
        .advance_clock(tern_providers::claude_sign_in::POLL);
    cx.run_until_parked();
    assert!(checks_asked(requests()).is_empty(), "only a press asks");

    let mut press = |cx: &mut gpui_kit::VisualTestContext| {
        cx.update(|_, cx| check_claude_accounts(cx));
        // A second press while the first runs asks nothing more.
        cx.update(|_, cx| check_claude_accounts(cx));
        cx.run_until_parked();
        let mut asked = checks_asked(requests());
        assert!(asked.iter().all(|(input, _)| input.instance_id == CLAUDE));
        assert_eq!(asked.len(), 2, "once for each account not in use");
        if asked[0].0.home_path.as_deref() != Some(&*full) {
            asked.swap(0, 1);
        }
        assert_eq!(asked[0].0.home_path.as_deref(), Some(&*full));
        assert_eq!(asked[1].0.home_path.as_deref(), Some(&*free));
        let (_, of_free) = asked.pop().unwrap();
        let (_, of_full) = asked.pop().unwrap();
        (of_full, of_free)
    };
    let window = |cx: &mut gpui_kit::VisualTestContext, id: &str, window: &str| {
        cx.update(|_, cx| {
            let list = workspace.read(cx).state.claude_accounts().unwrap();
            let limits = list.get(id).unwrap().limits.as_ref().unwrap();
            let window = limits.windows.iter().find(|w| w.id == window).unwrap();
            (window.used_percent, window.checked_at.clone())
        })
    };
    let failure = |cx: &mut gpui_kit::VisualTestContext, id: &str| {
        cx.update(|_, cx| {
            let state = &workspace.read(cx).state;
            let checks = state.shown_accounts().checks;
            assert!(!checks.running());
            let list = state.claude_accounts().unwrap();
            checks.failure(list.get(id).unwrap())
        })
    };
    const SESSION: &str = "five_hour";
    const WEEKLY: &str = "seven_day";

    // One press reads every account.
    let first = "2026-12-01T10:00:00Z";
    let (of_full, of_free) = press(cx);
    let reading = [(SESSION, "session", 30.), (WEEKLY, "weekly", 100.)];
    of_full.send(read("full", first, &reading)).unwrap();
    let reading = [(SESSION, "session", 50.), (WEEKLY, "weekly", 60.)];
    of_free.send(read("free", first, &reading)).unwrap();
    cx.run_until_parked();
    assert_eq!(window(cx, "full", WEEKLY), (100., None));
    assert_eq!(window(cx, "free", WEEKLY), (60., None));
    assert_eq!((failure(cx, "full"), failure(cx, "free")), (None, None));

    // A window left out keeps its reading and its time; an answer with none
    // changes nothing.
    let second = "2026-12-01T10:05:00Z";
    let (of_full, of_free) = press(cx);
    of_full.send(read("full", second, &[])).unwrap();
    of_free
        .send(read("free", second, &[(SESSION, "session", 55.)]))
        .unwrap();
    cx.run_until_parked();
    assert_eq!(window(cx, "full", WEEKLY), (100., None));
    assert_eq!(failure(cx, "full"), Some(CheckFailure::Unavailable));
    assert_eq!(window(cx, "free", SESSION), (55., None));
    assert_eq!(window(cx, "free", WEEKLY), (60., Some(first.into())));
    assert_eq!(failure(cx, "free"), None);

    // An older reading is left out, and so is another account's.
    let (of_full, of_free) = press(cx);
    of_full
        .send(read("stranger", second, &[(WEEKLY, "weekly", 1.)]))
        .unwrap();
    of_free
        .send(read("free", first, &[(SESSION, "session", 2.)]))
        .unwrap();
    cx.run_until_parked();
    assert_eq!(failure(cx, "full"), Some(CheckFailure::SignedOut));
    assert_eq!(window(cx, "full", WEEKLY), (100., None));
    assert_eq!(window(cx, "free", SESSION), (55., None));

    // At the limit of the account in use, Claude goes past the account read
    // full to the one with room.
    cx.update(|_, cx| {
        workspace.update(cx, |this, cx| {
            let mut config = config();
            config.providers[0].usage_limits = Some(
                serde_json::from_value(json!({
                    "checkedAt": jiff::Timestamp::now().to_string(),
                    "windows": [{ "id": SESSION, "kind": "session", "label": "Session",
                                  "usedPercent": 100, "resetsAt": "2099-01-01T00:00:00Z" }]
                }))
                .unwrap(),
            );
            this.set_config(&local, config, cx);
            this.claude_limits_arrived(&local, cx);
        });
    });
    cx.run_until_parked();
    cx.update(|_, cx| {
        let signed_in = workspace.read(cx).state.claude_signed_in();
        assert_eq!(signed_in, Some("free"));
    });
}

#[test]
fn the_first_claude_account_signs_in_from_the_settings() {
    crate::workspace::test_support::run_in_scratch(concat!(
        module_path!(),
        "::first_sign_in_in_scratch"
    ));
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn first_sign_in_in_scratch(cx: &mut TestAppContext) {
    let scratch = PathBuf::from(std::env::var_os("TERN_TEST_CLAUDE_FILES").unwrap());
    assert_eq!(std::env::var_os("HOME").unwrap(), scratch.join("home"));
    assert_eq!(std::env::var("TERN_KEYCHAIN").unwrap(), "off");
    // A fresh computer: nothing in the default home, and no account kept.
    let default_home = scratch.join("claude");
    cx.update(|cx| {
        gpui_kit::init(cx);
        prefs::install(
            prefs::Prefs {
                dismissed_local: [local_server::home_origin(local_server::DEFAULT_PORT)].into(),
                ..Default::default()
            },
            cx,
        );
        crate::workspace::install_providers(cx);
    });
    let mut workspace = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        let view = cx.new(|cx| Workspace::new(saved::Saved::default(), window, cx));
        cx.set_global(Links(view.downgrade()));
        workspace = Some(view.clone());
        Root::new(view, window, cx)
    });
    let workspace = workspace.unwrap();
    cx.run_until_parked();
    let local = ServerKey("ws://127.0.0.1:3774".into());
    let _requests = cx.update(|window, cx| {
        workspace.update(cx, |this, cx| {
            let requests = add_server(this, &local, Vec::new(), cx);
            this.set_config(&local, config(), cx);
            this.activate(&local, cx);
            this.show_providers(cx);
            this.open_claude_accounts(window, cx);
            requests
        })
    });
    let draw = |cx: &mut gpui_kit::VisualTestContext| {
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.run_until_parked();
    };
    draw(cx);
    cx.update(|_, cx| add_claude_account(cx));
    draw(cx);
    let (folder, terminal, id) = cx.update(|_, cx| {
        let this = workspace.read(cx);
        let id = this.state.adding_terminal().unwrap();
        let view = this.stage.terminals.setup.view(id).unwrap();
        (
            only_folder(),
            view.clone(),
            this.state.setup_terminal(id).unwrap().name.clone(),
        )
    });
    let thread = ThreadId(add::TERMINAL_THREAD.to_owned());
    let receive = |event, cx: &mut gpui_kit::VisualTestContext| {
        cx.update(|_, cx| {
            workspace.update(cx, |this, cx| {
                this.receive_terminal(&local, thread.clone(), id.clone(), event, cx)
            })
        });
    };
    let snapshot = tern_terminal::testing::snapshot(thread.clone(), &id);
    receive(AttachEvent::Snapshot { snapshot }, cx);
    cx.update(|window, cx| terminal.update(cx, |view, cx| view.focus(window, cx)));
    draw(cx);
    // A window narrowed to where the terminal has room for one column, with
    // Hangul on its screen, must not take the app down.
    let prompt = "~/문서 > claude auth login\r\n".to_owned();
    receive(AttachEvent::Output { data: prompt }, cx);
    for width in [400., 1200.] {
        cx.simulate_resize(size(px(width), px(800.)));
        draw(cx);
    }
    let path = profiles::profile_path(&folder).unwrap();
    assert!(default_home.join("projects").is_dir());
    fs::write(path.join(".claude.json"), account("first")).unwrap();
    for _ in 0..8 {
        cx.background_executor
            .advance_clock(tern_providers::claude_sign_in::POLL);
        draw(cx);
    }
    cx.update(|_, cx| {
        let adding = workspace.read(cx).state.shown_adding().unwrap();
        let added = "first".into();
        assert_eq!(adding.phase, Phase::Finished { added });
    });
    cx.update(|_, cx| finish_adding_claude(Choice::Switch, cx));
    draw(cx);
    cx.update(|_, cx| {
        let state = &workspace.read(cx).state;
        assert_eq!(state.shown_adding(), None);
        assert_eq!(state.claude_signed_in(), Some("first"));
        assert_eq!(state.shown_accounts().error, None);
    });
}
