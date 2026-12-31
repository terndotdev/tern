//! Follow pressure events from the currently connected server.

use tern_backend::Session;
use tern_protocol::performance::{Mode, Pressure, SUBSCRIBE};
use tern_thread_panel::performance::weighing_on;

use super::*;

#[derive(Default)]
pub(super) struct HostPressure {
    session: Option<Session>,
    value: Pressure,
    _task: Option<Task<()>>,
}

impl Workspace {
    pub(super) fn follow_performance(&mut self, cx: &mut Context<Self>) {
        let target = self.backend().and_then(Backend::session);
        if let Some((page, _)) = &self.settings {
            let name = self
                .servers()
                .active_key()
                .and_then(|key| self.server_name(key));
            page.update(cx, |page, cx| {
                page.set_performance_server(target.clone(), name, cx)
            });
        }

        match (&self.host_pressure.session, &target) {
            (None, None) => return,
            (Some(old), Some(next)) if old.same_connection(next) => return,
            _ => {}
        }
        self.host_pressure = HostPressure::default();
        let Some(session) = target else { return };
        let mut updates = session.latest::<_, Pressure>(SUBSCRIBE, Mode::Pressure);
        let task = cx.spawn(async move |workspace, cx| {
            while updates.changed().await.is_ok() {
                let value = updates.borrow_and_update().clone().unwrap_or_default();
                if workspace
                    .update(cx, |workspace, cx| {
                        workspace.host_pressure.value = value;
                        cx.notify();
                    })
                    .is_err()
                {
                    return;
                }
            }
            let _ = workspace.update(cx, |workspace, cx| {
                workspace.host_pressure.value = Pressure::default();
                cx.notify();
            });
        });
        self.host_pressure = HostPressure {
            session: Some(session),
            value: Pressure::default(),
            _task: Some(task),
        };
    }

    pub(super) fn pressure_banner(&self, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let warning = tern_sidebar_view::pressure::warning(self.host_pressure.current()?, cx)?;
        Some(warning.on_click(cx.listener(|this, _, window, cx| {
            this.open_settings(window, cx);
            if let Some((page, _)) = &this.settings {
                page.update(cx, |page, cx| page.show_performance(window, cx));
            }
        })))
    }

    pub(super) fn thread_pressure(&self, id: &ThreadId) -> Option<SharedString> {
        weighing_on(self.host_pressure.current()?, id).map(Into::into)
    }
}

impl HostPressure {
    fn current(&self) -> Option<&Pressure> {
        self.session
            .as_ref()
            .filter(|session| session.is_connected())
            .map(|_| &self.value)
    }
}
