//! The Mac app tab's window for agents: this Mac's server hears of the
//! window the tab mirrors, and its requests go to the tab, which does them
//! and answers. Only this Mac's server gets the window, since its agents and
//! the window are on the same Mac.

use tern_devices::mac_app::agent;
use tern_devices::server::{self as device_server, MacAppEvent};
use tern_devices_view::mac_app_panel::ShareWindow;
use tern_protocol::mac_app::SharedWindow;

use super::*;

impl Workspace {
    /// This Mac's server, while tern follows it.
    fn local_backend(&self, cx: &App) -> Option<Backend> {
        let key = ServerKey(tern_connections_view::local::local_origin(cx));
        self.run(&key).map(|run| run.backend.clone())
    }

    /// Follows the tab's requests from `backend` when it is this Mac's
    /// server.
    pub(super) fn follow_mac_app(
        &self,
        key: &ServerKey,
        backend: &Backend,
        events: Sink<MacAppEvent>,
        cx: &App,
    ) {
        if key.origin() == tern_connections_view::local::local_origin(cx) {
            device_server::follow_mac_app_requests(backend, events);
        }
    }

    /// Tells this Mac's server what the tab shares when the tab says it
    /// changed.
    pub(super) fn watch_mac_app_share(
        &self,
        panel: &Entity<tern_devices_view::mac_app_panel::MacAppPanel>,
        cx: &mut Context<Self>,
    ) {
        cx.subscribe(panel, |this, _, ShareWindow(window), cx| {
            this.share_mac_app(window.clone(), cx);
        })
        .detach();
    }

    /// Tells this Mac's server the window the tab mirrors, or none.
    pub(super) fn share_mac_app(&self, window: Option<SharedWindow>, cx: &mut Context<Self>) {
        let Some(backend) = self.local_backend(cx) else {
            return;
        };
        let shared = device_server::share_mac_app(&backend, window);
        // A share the server did not take leaves agents told that no window is
        // shared, which is what they can act on; the next connection's ready
        // shares it again.
        cx.background_spawn(async move {
            let _ = shared.await;
        })
        .detach();
    }

    /// Applies what this Mac's server asked of the tab.
    pub(super) fn receive_mac_app(
        &mut self,
        from: &ServerKey,
        event: MacAppEvent,
        cx: &mut Context<Self>,
    ) {
        if from.origin() != tern_connections_view::local::local_origin(cx) {
            return;
        }
        match event {
            MacAppEvent::Ready => {
                let window = self
                    .stage
                    .devices
                    .mac_app
                    .as_ref()
                    .and_then(|panel| panel.read(cx).shared());
                self.share_mac_app(window, cx);
            }
            MacAppEvent::Request {
                request_id,
                window_id,
                action,
            } => {
                let Some(backend) = self.local_backend(cx) else {
                    return;
                };
                let done = match &self.stage.devices.mac_app {
                    Some(panel) => {
                        panel.update(cx, |panel, cx| panel.agent_request(window_id, action, cx))
                    }
                    None => Task::ready(Err(agent::TAB_CLOSED.to_owned())),
                };
                // An answer the server does not take, as after it gave up
                // waiting, has already been told to the agent as a failure.
                cx.spawn(async move |_, _| {
                    let outcome = done.await;
                    let _ = device_server::respond_mac_app(&backend, request_id, outcome).await;
                })
                .detach();
            }
        }
    }
}
