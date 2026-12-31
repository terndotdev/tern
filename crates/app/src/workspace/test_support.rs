//! Run workspace tests that load preferences in a fresh process with a private home.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use gpui_kit::component::Root;
use gpui_kit::{App, AppContext as _, Context, Entity, TestAppContext, VisualTestContext};
use jiff::Timestamp;
use serde_json::json;
use tern_backend::{Backend, ConnectionStatus, Event, WorkflowEvent};
use tern_connections::servers::ServerKey;
use tern_connections::{local_server, saved};
use tern_core::Shell;
use tern_devices::DeviceKey;
use tern_devices::server::DeviceEvent;
use tern_protocol::device::{
    DevicePlatform, DeviceServiceState, DeviceSession, DeviceSummary, HostStatus,
};
use tern_protocol::ids::ThreadId;
use tern_protocol::server::{ServerSettings, WorkflowAutonomy};
use tern_protocol::shell::ThreadShell;
use tern_scheduled::testing::workflow_runs;
use tern_scheduled_view::host::ScheduledState;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

use super::events::Incoming;
use super::{Server, Workspace};
use crate::prefs;

pub(super) const SERVER: &str = "wss://fake.invalid";
pub(super) const FOLDER: &str = "/project";

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub(super) fn run_in_scratch(test: &str) {
    // Tests that start at the same moment still get a folder each.
    static STARTED: AtomicUsize = AtomicUsize::new(0);
    let directory = std::env::temp_dir().join(format!(
        "tern-workspace-{}-{}-{}",
        std::process::id(),
        STARTED.fetch_add(1, Ordering::Relaxed),
        Timestamp::now().as_nanosecond()
    ));
    fs::create_dir(&directory).unwrap();
    let scratch = Scratch(directory);
    let mut command = tokio::process::Command::new(std::env::current_exe().unwrap());
    let (_, test) = test.split_once("::").unwrap();
    command
        .args(["--exact", test, "--ignored"])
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
        ("LOCALAPPDATA", "local"),
        ("TMPDIR", "tmp"),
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
                .expect("isolated workspace test timed out")
                .unwrap()
        });
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// A connected server that holds `shell` and whose requests go to `backend`.
pub(super) fn fake_server(backend: Backend, shell: Shell, cx: &mut Context<Workspace>) -> Server {
    Server {
        token: "fake-session".into(),
        backend,
        status: ConnectionStatus::Connected,
        shell,
        notifier: Default::default(),
        notifier_timer: None,
        workflow_notifier: Default::default(),
        worker_notifier: Default::default(),
        limited_runs: Default::default(),
        config: None,
        usage_prompt: None,
        settings_revision: Default::default(),
        usage_reports: Default::default(),
        device_state: Default::default(),
        device_state_loaded: false,
        terminals: Default::default(),
        scheduled: ScheduledState::Loading,
        workflows: Default::default(),
        coordination: Default::default(),
        provider_setup: Default::default(),
        setup_watched: Vec::new(),
        card_refreshing: Default::default(),
        limits_refresh: Default::default(),
        limits_timer: None,
        reset_at: None,
        _reset_timer: None,
        _follow: cx.spawn(async |_, _| {}),
    }
}

/// Has the server at `key` say what it can do and which workflow runs it has,
/// those of [`workflow_runs`].
pub(super) fn receive_workflows(
    this: &mut Workspace,
    key: &ServerKey,
    cx: &mut Context<Workspace>,
) {
    let config = json!({
        "providers": [],
        "environment": {
            "environmentId": "home",
            "capabilities": {"workflows": true, "workflowRunEditing": true},
        },
    });
    let config = serde_json::from_value(config).unwrap();
    let runs = WorkflowEvent::Runs(Box::new(workflow_runs(Timestamp::now())));
    this.receive(key, Event::Status(ConnectionStatus::Connected), cx);
    this.receive(key, Event::Config(config), cx);
    this.receive(key, Event::Workflows(runs), cx);
}

/// Has the server at [`SERVER`] say whether it runs workflows.
pub(super) fn turn_workflows(on: bool, workspace: &Entity<Workspace>, cx: &mut App) {
    let settings = ServerSettings {
        workflows_enabled: on,
        workflow_autonomy: Some(WorkflowAutonomy::default()),
        ..ServerSettings::default()
    };
    workspace.update(cx, |this, cx| {
        this.receive(&ServerKey(SERVER.into()), Event::Settings(settings), cx)
    });
}

/// An idle thread of the project.
pub(super) fn thread(id: &str) -> ThreadShell {
    serde_json::from_value(json!({
        "id": id, "projectId": "project", "title": id,
        "modelSelection": { "instanceId": "codex", "model": "fake-model" },
        "runtimeMode": "full-access", "interactionMode": "default",
        "lineage": { "relationshipToParent": null }, "status": "idle",
        "createdAt": "2026-12-01T12:00:00Z", "updatedAt": "2026-12-01T12:00:00Z"
    }))
    .unwrap()
}

/// A window on a server with a project and the threads `a` and `b`.
pub(super) fn open_window(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut VisualTestContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        prefs::install(
            prefs::Prefs {
                dismissed_local: [local_server::home_origin(local_server::DEFAULT_PORT)].into(),
                ..Default::default()
            },
            cx,
        );
    });
    let mut made = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        let view = cx.new(|cx| Workspace::new(saved::Saved::default(), window, cx));
        made = Some(view.clone());
        Root::new(view, window, cx)
    });
    let workspace = made.unwrap();
    cx.update(|_, cx| {
        workspace.update(cx, |this, cx| {
            let shell = Shell {
                projects: vec![
                    serde_json::from_value(json!({
                        "id": "project", "title": "Project", "workspaceRoot": FOLDER,
                        "createdAt": "2026-12-01T12:00:00Z",
                        "updatedAt": "2026-12-01T12:00:00Z"
                    }))
                    .unwrap(),
                ],
                threads: vec![thread("a"), thread("b")],
                synchronized: true,
                ..Default::default()
            };
            let (backend, _) = Backend::record_requests();
            let server = fake_server(backend, shell, cx);
            this.servers.insert(ServerKey(SERVER.into()), server);
        })
    });
    (workspace, cx)
}

/// Has the window follow [`SERVER`] again, with the threads it has, over a
/// channel whose end this gives. So what the test sends comes in as a real
/// server's events do, in batches.
pub(super) fn follow_channel(
    workspace: &Entity<Workspace>,
    cx: &mut VisualTestContext,
) -> UnboundedSender<Incoming> {
    let (to, events) = unbounded_channel();
    workspace.update(cx, |this, cx| {
        let key = ServerKey(SERVER.into());
        let shell = std::mem::take(&mut this.servers.get_mut(&key).unwrap().shell);
        let (backend, _) = Backend::record_requests();
        let started = Ok((backend, (to.clone(), events)));
        this.finish_start(key.clone(), "again".into(), started, cx);
        let server = this.servers.get_mut(&key).unwrap();
        server.shell = shell;
        server.status = ConnectionStatus::Connected;
    });
    to
}

/// How the tests name the device `id`.
pub(super) fn device(id: &str) -> DeviceKey {
    DeviceKey {
        host_id: "local".into(),
        device_id: id.into(),
    }
}

/// A server whose threads have devices open, as pairs of a thread and a
/// device, and which lists the devices in `listed` too. All are emulators, as
/// a simulator's panel reads its frame from Xcode, which a test does without.
pub(super) fn devices(open: &[(&str, &str)], listed: &[&str]) -> DeviceServiceState {
    let mut ids: Vec<&str> = open
        .iter()
        .map(|(_, id)| *id)
        .chain(listed.to_vec())
        .collect();
    ids.sort();
    ids.dedup();
    DeviceServiceState {
        host_status: HostStatus::Ready,
        onboarding_completed: true,
        devices: ids
            .into_iter()
            .map(|id| DeviceSummary {
                host_id: "local".into(),
                id: id.into(),
                platform: DevicePlatform::Android,
                name: id.into(),
                version: "16".into(),
                booted: open.iter().any(|(_, open)| *open == id),
                physical: false,
            })
            .collect(),
        sessions: open
            .iter()
            .map(|(thread, id)| DeviceSession {
                thread_id: ThreadId((*thread).into()),
                host_id: "local".into(),
                device_id: (*id).into(),
                platform: DevicePlatform::Android,
            })
            .collect(),
        ..DeviceServiceState::default()
    }
}

/// Has the server at [`SERVER`] say what its devices are, and lets what
/// follows happen.
pub(super) fn tell_devices(
    workspace: &Entity<Workspace>,
    state: DeviceServiceState,
    cx: &mut VisualTestContext,
) {
    workspace.update(cx, |this, cx| {
        let event = Incoming::Device(DeviceEvent::State(state));
        this.take_in(&ServerKey(SERVER.into()), event, cx)
    });
    cx.run_until_parked();
}

/// Has the server send the thread `id`, with an answer for each of `texts`.
pub(super) fn answer(
    this: &mut Workspace,
    id: &str,
    texts: &[String],
    cx: &mut Context<Workspace>,
) {
    let items: Vec<_> = texts
        .iter()
        .enumerate()
        .map(|(position, text)| {
            let answer = format!("{id}-answer-{position}");
            json!({
                "position": position, "visibility": "local",
                "sourceThreadId": id, "sourceItemId": answer,
                "item": {
                    "id": answer, "threadId": id, "ordinal": position,
                    "status": "completed", "type": "assistant_message",
                    "messageId": answer, "text": text
                }
            })
        })
        .collect();
    let snapshot = serde_json::from_value(json!({
        "kind": "snapshot", "snapshotSequence": 0,
        "projection": {
            "thread": { "id": id },
            "runs": [], "messages": [], "attempts": [],
            "runtimeRequests": [], "turnItems": [], "visibleTurnItems": items
        }
    }))
    .unwrap();
    let thread = Event::Thread(ThreadId(id.into()), snapshot);
    this.receive(&ServerKey(SERVER.into()), thread, cx);
}
