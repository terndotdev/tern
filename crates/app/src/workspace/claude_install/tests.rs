//! Installing Claude Code from its card, by what the card shows of it.

use gpui_kit::{Entity, TestAppContext, VisualTestContext};
use serde_json::json;
use tern_backend::{Backend, Event};
use tern_connections::servers::ServerKey;
use tern_core::Shell;
use tern_protocol::ids::ThreadId;
use tern_protocol::terminal::AttachEvent;
use tern_providers::claude_add::TERMINAL_THREAD;
use tern_providers::claude_install::Phase;
use tern_providers_interface::provider_status::CLAUDE_CLI_MISSING;
use tern_providers_view::host::{InstallAsk, ServerAsk};

use crate::workspace::{Workspace, test_support};

const OTHER: &str = "ws://127.0.0.1:3775";

#[test]
fn the_card_follows_the_install_until_the_server_finds_claude() {
    test_support::run_in_scratch(&format!("{}::install_in_scratch", module_path!()));
}

/// The config of a server that looked for Claude Code, and found it or not.
fn config(found: bool) -> Event {
    let config = json!({ "providers": [{
        "instanceId": "claudeAgent", "driver": "claudeAgent", "enabled": true,
        "installed": found, "status": if found { "ready" } else { "error" },
        "message": (!found).then_some(CLAUDE_CLI_MISSING), "models": [],
    }] });
    Event::Config(serde_json::from_value(config).unwrap())
}

fn phase(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) -> Option<Phase> {
    cx.run_until_parked();
    workspace.read_with(cx, |this, cx| {
        let shown = this.stage.pages.providers.read(cx).installing()?;
        assert!(shown.terminal.is_some());
        Some(shown.phase)
    })
}

/// The name of the installer's terminal.
fn terminal(workspace: &Workspace) -> String {
    let [id] = workspace.state.open().setup_terminals[..] else {
        panic!("only the installer runs");
    };
    workspace.state.setup_terminal(id).unwrap().name.clone()
}

/// Has the shell of the installer's terminal end.
fn end_shell(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) {
    let key = ServerKey(test_support::SERVER.into());
    let thread = ThreadId(TERMINAL_THREAD.to_owned());
    let exited = AttachEvent::Exited { exit_code: Some(0) };
    workspace.update(cx, |this, cx| {
        let terminal = terminal(this);
        this.receive_terminal(&key, thread, terminal, exited, cx);
    });
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn install_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = test_support::open_window(cx);
    let here = ServerKey(test_support::SERVER.into());
    let other = ServerKey(OTHER.into());
    let ask = |ask, cx: &mut VisualTestContext| {
        let content = workspace.read_with(cx, |this, _| this.stage.pages.providers.clone());
        cx.update(|_, cx| {
            let asks = content.read(cx).providers().unwrap().asks.clone();
            asks.send(ServerAsk::InstallClaude(ask), cx);
        });
    };
    let receive = |found: bool, cx: &mut VisualTestContext| {
        workspace.update(cx, |this, cx| this.receive(&here, config(found), cx));
    };
    workspace.update(cx, |this, cx| {
        let (backend, _) = Backend::record_requests();
        this.add_server(&other, backend, Shell::default(), cx);
    });
    receive(false, cx);
    assert_eq!(phase(&workspace, cx), None);

    ask(InstallAsk::Start, cx);
    assert_eq!(phase(&workspace, cx), Some(Phase::Running));
    let first = workspace.read_with(cx, |this, _| terminal(this));
    ask(InstallAsk::Start, cx);
    assert_eq!(phase(&workspace, cx), Some(Phase::Running));
    assert_eq!(workspace.read_with(cx, |this, _| terminal(this)), first);
    // The server looks as the shell ends. The fake one drops the question, as a connection
    // that ends does, and lists none still.
    end_shell(&workspace, cx);
    assert_eq!(phase(&workspace, cx), Some(Phase::NotFound));

    // The card is the server's that it runs on.
    workspace.update(cx, |this, cx| this.switch_to(&other, cx));
    assert_eq!(phase(&workspace, cx), None);
    workspace.update(cx, |this, cx| this.switch_to(&here, cx));
    assert_eq!(phase(&workspace, cx), Some(Phase::NotFound));

    // It starts over in another terminal, and ends however Claude Code got there.
    ask(InstallAsk::Start, cx);
    assert_eq!(phase(&workspace, cx), Some(Phase::Running));
    ask(InstallAsk::LookAgain, cx);
    assert_eq!(phase(&workspace, cx), Some(Phase::NotFound));
    receive(true, cx);
    assert_eq!(phase(&workspace, cx), None);

    receive(false, cx);
    ask(InstallAsk::Start, cx);
    assert_eq!(phase(&workspace, cx), Some(Phase::Running));
    ask(InstallAsk::Stop, cx);
    assert_eq!(phase(&workspace, cx), None);
    assert!(workspace.read_with(cx, |this, _| this.state.failure().is_none()));
}
