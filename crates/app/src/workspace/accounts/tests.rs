use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use gpui_kit::component::Root;
use gpui_kit::{AppContext as _, Context, TestAppContext};
use jiff::Timestamp;
use serde_json::json;
use tern_backend::{Backend, ConnectionStatus};
use tern_connections::servers::ServerKey;
use tern_connections::{local_server, saved};
use tern_core::Shell;
use tern_protocol::command::Command;
use tern_protocol::ids::RunId;
use tern_protocol::server::ServerConfig;
use tern_protocol::shell::ShellThreadStatus;
use tern_protocol::shell::ThreadShell;
use tern_scheduled_view::host::ScheduledState;

use super::{AccountError, Accounts, CLAUDE, logic, store, switch_claude_account};
use crate::prefs;
use crate::workspace::{Links, Server, Workspace};

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn manual_switch_resumes_held_runs() {
    let directory = std::env::temp_dir().join(format!(
        "tern-manual-switch-{}-{}",
        std::process::id(),
        Timestamp::now().as_nanosecond()
    ));
    fs::create_dir(&directory).unwrap();
    let scratch = Scratch(directory);
    let mut command = tokio::process::Command::new(std::env::current_exe().unwrap());
    let (_, module) = module_path!().split_once("::").unwrap();
    command
        .args([
            "--exact",
            &format!("{module}::switch_in_scratch"),
            "--ignored",
        ])
        .current_dir(&scratch.0)
        .env_clear()
        .env("TERN_TEST_CLAUDE_FILES", &scratch.0)
        .env("TERN_KEYCHAIN", "off")
        .env("USER", "tern-test")
        .kill_on_drop(true);
    for (key, dir) in [
        ("HOME", "home"),
        ("XDG_CONFIG_HOME", "config"),
        ("XDG_DATA_HOME", "data"),
        ("XDG_CACHE_HOME", "cache"),
        ("XDG_STATE_HOME", "state"),
        ("XDG_RUNTIME_DIR", "runtime"),
        ("TMPDIR", "tmp"),
        ("T3CODE_HOME", "tern"),
        ("CLAUDE_CONFIG_DIR", "claude"),
    ] {
        let path = scratch.0.join(dir);
        fs::create_dir(&path).unwrap();
        command.env(key, path);
    }
    // The child runs the same test binary, with the same native libraries.
    if let Some(libraries) = std::env::var_os("LD_LIBRARY_PATH") {
        command.env("LD_LIBRARY_PATH", libraries);
    }
    let output = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            tokio::time::timeout(Duration::from_secs(30), command.output())
                .await
                .expect("isolated account switch test timed out")
                .unwrap()
        });
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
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

fn fake_server(
    threads: Vec<ThreadShell>,
    cx: &mut Context<Workspace>,
) -> (Server, impl FnMut() -> Vec<Command> + use<>) {
    let (backend, received) = Backend::record_dispatches();
    (
        Server {
            token: "fake-session".into(),
            backend,
            status: ConnectionStatus::Connected,
            shell: Shell {
                threads,
                synchronized: true,
                ..Default::default()
            },
            notifier: Default::default(),
            limited_runs: Default::default(),
            config: None,
            usage_reports: Default::default(),
            device_state: Default::default(),
            device_state_loaded: false,
            terminals: Default::default(),
            scheduled: ScheduledState::Loading,
            provider_setup: Default::default(),
            setup_watched: Vec::new(),
            card_refreshing: Default::default(),
            limits_refresh: Default::default(),
            limits_timer: None,
            reset_at: None,
            _reset_timer: None,
            _follow: cx.spawn(async |_, _| {}),
        },
        received,
    )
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
    assert_eq!(
        std::env::var_os("CLAUDE_CONFIG_DIR").unwrap(),
        scratch.join("claude")
    );
    assert_eq!(std::env::var("TERN_KEYCHAIN").unwrap(), "off");
    let identity = scratch.join("claude/.claude.json");
    let credential = scratch.join("claude/fake-credential.json");
    let account = |id: &str| json!({ "oauthAccount": { "accountUuid": id } }).to_string();
    let sign_in =
        |id: &str| json!({ "claudeAiOauth": { "accessToken": format!("fake-{id}") } }).to_string();
    fs::write(&identity, account("before")).unwrap();
    fs::write(&credential, sign_in("before")).unwrap();
    let mut accounts = Accounts::default();
    for id in ["before", "after", "missing"] {
        accounts.keep(&logic::identity(&account(id)).unwrap());
    }
    store::save(&accounts).unwrap();
    saved::secrets("-claude-accounts", "claude-credentials.json")
        .set("after", &sign_in("after"))
        .unwrap();

    cx.update(|cx| {
        gpui_kit::component::init(cx);
        prefs::install(
            prefs::Prefs {
                dismissed_local: [local_server::home_origin(local_server::DEFAULT_PORT)].into(),
                work_board_open: false,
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
    let local = ServerKey("ws://127.0.0.1:3774".into());
    let remote = ServerKey("wss://fake-remote.invalid".into());
    let limit = Some("usage_limit");
    let (mut local_commands, mut remote_commands) = cx.update(|_, cx| {
        workspace.update(cx, |this, cx| {
            assert!(this.servers.is_empty());
            assert!(!prefs::get(cx).auto_switch_claude);
            let (server, local_commands) = fake_server(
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
            this.servers.insert(local.clone(), server);
            this.claude_runs_changed(&local, cx);
            // A shell can arrive before its provider config.
            this.servers.get_mut(&local).unwrap().config = Some(config());
            let (mut server, remote_commands) =
                fake_server(vec![thread("remote", CLAUDE, "failed", limit)], cx);
            server.config = Some(config());
            this.servers.insert(remote.clone(), server);
            this.claude_runs_changed(&remote, cx);
            (local_commands, remote_commands)
        })
    });

    for (target, error) in [
        ("before", AccountError::AlreadyActive),
        ("missing", AccountError::Missing),
    ] {
        cx.update(|_, cx| switch_claude_account(target.into(), cx));
        cx.run_until_parked();
        cx.background_executor.advance_clock(logic::RESUME_AFTER);
        cx.run_until_parked();
        cx.update(|_, cx| {
            let this = workspace.read(cx);
            assert_eq!(this.claude.error.as_ref(), Some(&error));
            assert!(this.claude.left_limit.is_none());
            assert_eq!(fs::read_to_string(&identity).unwrap(), account("before"));
        });
        assert!(local_commands().is_empty());
    }

    cx.update(|_, cx| {
        switch_claude_account("after".into(), cx);
        workspace.update(cx, |this, cx| {
            assert!(this.claude.busy);
            this.servers.get_mut(&local).unwrap().shell.threads[2] =
                thread("during-switch", CLAUDE, "failed", limit);
            this.claude_runs_changed(&local, cx);
        });
    });
    cx.run_until_parked();
    cx.update(|_, cx| {
        workspace.update(cx, |this, cx| {
            assert_eq!(this.claude.signed_in.as_deref(), Some("after"));
            assert!(this.claude.error.is_none());
            let switch = this.claude.left_limit.as_ref().unwrap().at;
            this.claude_signed_in(
                Some("before".into()),
                switch - jiff::SignedDuration::from_secs(1),
                cx,
            );
            assert_eq!(this.claude.signed_in.as_deref(), Some("after"));
            let rows = &mut this.servers.get_mut(&local).unwrap().shell.threads;
            rows[1].status = ShellThreadStatus::Running;
            rows[1].latest_run_id = Some(RunId("resumed-run".into()));
            rows[3] = thread("late-stop", CLAUDE, "failed", limit);
            rows.push(thread("new-after-switch", CLAUDE, "failed", limit));
            this.claude_runs_changed(&local, cx);
            this.claude_runs_changed(&local, cx);
        });
    });
    let current = logic::identity(&fs::read_to_string(&identity).unwrap()).unwrap();
    assert_eq!(current.id, "after");
    let current: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&credential).unwrap()).unwrap();
    assert_eq!(current["claudeAiOauth"]["accessToken"], "fake-after");

    cx.run_until_parked();
    cx.background_executor
        .advance_clock(logic::RESUME_AFTER - Duration::from_secs(1));
    cx.run_until_parked();
    assert!(local_commands().is_empty());
    cx.background_executor.advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    let mut resumed: Vec<_> = local_commands()
        .into_iter()
        .map(|command| match command {
            Command::MessageDispatch {
                thread_id,
                manual_continuation_of_run_id: Some(run),
                ..
            } => {
                assert_eq!(run.0, format!("run-{}", thread_id.0));
                thread_id.0
            }
            command => panic!("unexpected command: {command:?}"),
        })
        .collect();
    resumed.sort();
    assert_eq!(resumed, ["during-switch", "late-stop", "paused"]);
    assert!(remote_commands().is_empty());
    cx.background_executor.advance_clock(logic::RESUME_AFTER);
    cx.run_until_parked();
    assert!(local_commands().is_empty());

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
