//! What the window says of how short the active server's computer runs, and the settings
//! page's section on it.

use tern_thread_panel::performance::weighing_on;

use super::*;

impl Workspace {
    /// Has the Performance section of the settings follow the server on screen.
    pub(super) fn follow_performance(&self, cx: &mut Context<Self>) {
        let Some(page) = self.stage.pages.settings() else {
            return;
        };
        let session = self.backend().and_then(Backend::session);
        let name = self
            .servers()
            .active_key()
            .and_then(|key| self.state.server_name(key));
        page.update(cx, |page, cx| {
            page.set_performance_server(session, name, cx)
        });
    }

    pub(super) fn pressure_banner(&self, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let warning = tern_sidebar_view::pressure::warning(self.state.pressure()?, cx)?;
        Some(warning.on_click(cx.listener(|this, _, window, cx| {
            this.open_settings(window, cx);
            if let Some(page) = this.stage.pages.settings() {
                page.update(cx, |page, cx| page.show_performance(window, cx));
            }
        })))
    }

    pub(super) fn thread_pressure(&self, id: &ThreadId) -> Option<SharedString> {
        weighing_on(self.state.pressure()?, id).map(Into::into)
    }
}
