use gpui_kit::TestAppContext;
use tern_backend::{Backend, ConnectionStatus, Event};
use tern_connections::servers::ServerKey;
use tern_core::Shell;
use tern_scheduled_view::host;

use super::install_scheduled;
use crate::workspace::Links;
use crate::workspace::test_support::{self, SERVER, fake_server, open_window, receive_workflows};

const OTHER: &str = "wss://other.invalid";

#[test]
fn a_dialogs_server_is_active_again_once_it_is_paired_anew() {
    test_support::run_in_scratch(&format!("{}::paired_anew_in_scratch", module_path!()));
}

#[gpui_kit::test]
#[ignore = "runs in the subprocess with a scratch home"]
fn paired_anew_in_scratch(cx: &mut TestAppContext) {
    let (workspace, cx) = open_window(cx);
    let (home, other) = (ServerKey(SERVER.into()), ServerKey(OTHER.into()));
    cx.update(|_, cx| {
        cx.set_global(Links(workspace.downgrade()));
        install_scheduled(cx);
        workspace.update(cx, |this, cx| {
            // It says which server it is.
            receive_workflows(this, &home, cx);
            let (backend, _) = Backend::record_requests();
            let server = fake_server(backend, Shell::default(), cx);
            this.servers.insert(other.clone(), server);
        });
        let asked = host::active_server(cx);
        let is_active = |cx: &_| host::is_active(asked.as_ref(), cx);
        assert!(is_active(cx));

        let lost = Event::Status(ConnectionStatus::Disconnected("The network went.".into()));
        workspace.update(cx, |this, cx| this.receive(&home, lost, cx));
        assert!(is_active(cx));

        // The next server takes over once this one rejects its session.
        let rejected = Event::Status(ConnectionStatus::Unauthorized);
        workspace.update(cx, |this, cx| this.receive(&home, rejected, cx));
        assert!(!is_active(cx));

        workspace.update(cx, |this, cx| {
            let (backend, _) = Backend::record_requests();
            let server = fake_server(backend, Shell::default(), cx);
            this.servers.insert(home.clone(), server);
            this.switch_to(&home, cx);
        });
        assert!(is_active(cx));
    });
}
