//! The glue that hands the servers views the workspace: the connect form,
//! this Mac's server, and the servers it follows.

use tern_connections_view::host::Host;

use super::*;

impl Host for Workspace {
    fn connect_form(&self) -> &Form {
        self.state.connect_form()
    }

    fn step_form(&mut self, step: Step, cx: &mut Context<Self>) {
        self.take(Input::ConnectForm(step), cx);
    }

    fn connect_fields(&self) -> &Fields {
        &self.stage.chrome.connect_fields
    }

    fn following_any(&self) -> bool {
        !self.servers().is_empty()
    }

    fn follows(&self, key: &ServerKey) -> bool {
        self.servers().contains(key)
    }

    fn show_notice(&mut self, notice: SharedString, cx: &mut Context<Self>) {
        self.say(notice.as_str(), cx);
    }

    fn withdraw_notice(&mut self, notice: &SharedString, cx: &mut Context<Self>) {
        self.unsay(notice, cx);
    }

    fn follow_node_lock(&mut self, cx: &mut Context<Self>) -> bool {
        Workspace::follow_node_lock(self, cx)
    }

    fn open_node_setting(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // While tern is locked, the settings open on it.
        self.open_settings(window, cx);
    }

    fn connect(&mut self, endpoint: Endpoint, cx: &mut Context<Self>) {
        Workspace::connect(self, endpoint, cx);
    }

    fn follow(&mut self, endpoint: Endpoint, cx: &mut Context<Self>) {
        Workspace::follow(self, endpoint, cx);
    }

    fn drop_server(&mut self, key: &ServerKey, cx: &mut Context<Self>) {
        Workspace::drop_server(self, key, cx);
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::component::Root;
    use gpui_kit::{AppContext as _, TestAppContext, VisualTestContext};

    use crate::state::Link;

    use super::{
        Backend, ConnectionStatus, Event, Incoming, ServerKey, Workspace, local_server, prefs,
        saved, test_support,
    };

    #[test]
    fn failed_start_leaves_the_active_server_alone() {
        test_support::run_in_scratch(&format!("{}::startup_in_scratch", module_path!()));
    }

    #[gpui_kit::test]
    #[ignore = "runs in the subprocess with a scratch home"]
    fn startup_in_scratch(cx: &mut TestAppContext) {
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
                let key = ServerKey("wss://fake.invalid".into());
                let failure = || Err(std::io::Error::other("private detail"));
                assert!(
                    this.finish_start(key.clone(), "new".into(), failure(), cx)
                        .is_none()
                );
                assert!(this.servers().is_empty());
                let message = this.state.connect_form().error().unwrap().to_owned();
                assert!(message.contains("restart tern"));
                assert!(!message.contains("private detail"));
                let backend = Backend::unconnected();
                let started = Ok((backend.clone(), tokio::sync::mpsc::unbounded_channel()));
                assert_eq!(
                    this.finish_start(key.clone(), "old".into(), started, cx),
                    Some(key.clone())
                );
                this.switch_to(&key, cx);
                assert!(
                    this.finish_start(key.clone(), "new".into(), failure(), cx)
                        .is_none()
                );
                assert!(this.servers().is_active(&key));
                let current = this.servers().active().unwrap();
                assert!(this.backend().unwrap().same_backend(&backend));
                assert_eq!(current.token(), "old");
                assert_eq!(this.state.notice(), Some(&message.as_str().into()));
            })
        });
    }

    #[test]
    fn a_server_paired_again_hears_nothing_of_the_connection_before() {
        test_support::run_in_scratch(&format!("{}::paired_again_in_scratch", module_path!()));
    }

    #[gpui_kit::test]
    #[ignore = "runs in the subprocess with a scratch home"]
    fn paired_again_in_scratch(cx: &mut TestAppContext) {
        let (workspace, cx) = test_support::open_window(cx);
        let key = ServerKey(test_support::SERVER.into());
        let status = |status| Incoming::Backend(Box::new(Event::Status(status)));
        let before = test_support::follow_channel(&workspace, cx);
        let late = workspace.update(cx, |this, _| this.id_of(&key));
        // It waits in the channel as the server is paired again.
        let sent = before.send(status(ConnectionStatus::Disconnected("late".into())));
        assert!(sent.is_ok(), "the window follows the server");
        let after = test_support::follow_channel(&workspace, cx);
        cx.run_until_parked();
        let link = |cx: &mut VisualTestContext| {
            workspace.read_with(cx, |this, _| {
                this.servers().get(&key).unwrap().link().clone()
            })
        };
        assert_eq!(link(cx), Link::Connected);
        assert!(before.is_closed(), "the connection before ended");
        // Also when it was taken from the channel before.
        workspace.update(cx, |this, cx| {
            this.take_in(late, status(ConnectionStatus::Connecting), cx);
            assert!(this.run(&key).is_some());
        });
        assert_eq!(link(cx), Link::Connected);
        assert!(after.send(status(ConnectionStatus::Connecting)).is_ok());
        cx.run_until_parked();
        assert_eq!(link(cx), Link::Connecting);
        // Removed, the server takes its connection along.
        workspace.update(cx, |this, cx| this.drop_server(&key, cx));
        cx.run_until_parked();
        assert!(after.is_closed());
    }

    #[test]
    fn servers_with_an_unencrypted_address_stay_and_a_notice_names_each() {
        test_support::run_in_scratch(&format!("{}::unencrypted_in_scratch", module_path!()));
    }

    #[gpui_kit::test]
    #[ignore = "runs in the subprocess with a scratch home"]
    fn unencrypted_in_scratch(cx: &mut TestAppContext) {
        let (workspace, cx) = test_support::open_window(cx);
        cx.update(|_, cx| {
            workspace.update(cx, |this, cx| {
                let keys = ["ws://192.168.0.2:3773", "ws://studio.example:3773"]
                    .map(|origin| ServerKey(origin.into()));
                for key in &keys {
                    let channel = tokio::sync::mpsc::unbounded_channel();
                    let started = Ok((Backend::unconnected(), channel));
                    this.finish_start(key.clone(), "token".into(), started, cx);
                }
                for key in &keys {
                    this.receive(key, Event::Status(ConnectionStatus::Unencrypted), cx);
                }
                let notice = this.state.notice().unwrap().says.clone();
                for key in &keys {
                    let server = this.servers().get(key).unwrap();
                    assert_eq!(server.link(), &Link::Unencrypted);
                    assert!(notice.contains(key.label()), "{notice}");
                }
                assert!(notice.contains("wss://"), "{notice}");
            })
        });
    }
}
