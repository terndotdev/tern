//! The Usage page, which shows over the whole window from the sidebar's
//! footer, the Go menu, the command palette and its shortcut.

use tern_protocol::usage::UsageAccessRequest;
use tern_usage_view::host::Host;
use tern_usage_view::page::UsagePage;

use super::*;

impl Workspace {
    /// Shows the Usage page over the window, or closes it when it shows.
    pub(super) fn toggle_usage(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.usage.is_some() {
            self.close_usage(window, cx);
            return;
        }
        self.focus_before_usage = window.focused(cx);
        let page = cx.new(|cx| UsagePage::new(window, cx));
        page.read(cx).focus_handle().clone().focus(window, cx);
        self.usage = Some(page);
        cx.notify();
    }

    /// Closes the Usage page, back to the view under it and its focus.
    pub(super) fn close_usage(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.usage.take().is_none() {
            return;
        }
        match self.focus_before_usage.take() {
            Some(before) => before.focus(window, cx),
            None => self.focus_handle.focus(window, cx),
        }
        cx.notify();
    }

    /// Reads the page again, as when the active server or its settings
    /// change under it.
    pub(super) fn refresh_usage(&self, cx: &mut App) {
        if let Some(page) = &self.usage {
            page.update(cx, |page, cx| page.refresh(cx));
        }
    }

    /// Asks before letting the server read a provider's usage files, with
    /// the instance's saved settings, as the thread panel's limits do.
    fn allow_usage_from_page(
        &self,
        request: UsageAccessRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let saved = self
            .servers
            .active()
            .and_then(|server| server.config.as_ref())
            .and_then(|config| config.settings.provider_instances.get(&request.instance_id))
            .cloned();
        let name = tern_usage::providers::label(&request.provider).to_owned();
        limits::allow_access_dialog(
            cx.weak_entity(),
            request.instance_id,
            request.driver,
            name,
            saved,
            window,
            cx,
        );
    }
}

fn workspace(cx: &App) -> Option<Entity<Workspace>> {
    cx.try_global::<Links>()
        .and_then(|Links(workspace)| workspace.upgrade())
}

/// Lets the Usage page reach the active server, the providers' marks and
/// the workspace.
pub fn install_usage(cx: &mut App) {
    cx.set_global(Host {
        backend: |cx| {
            let workspace = workspace(cx)?;
            let workspace = workspace.read(cx);
            if workspace.status() != Some(&ConnectionStatus::Connected) {
                return None;
            }
            workspace.backend().cloned()
        },
        mark: tern_providers_view::usage::provider_icon,
        allow_access: |request, window, cx| {
            if let Some(workspace) = workspace(cx) {
                workspace.update(cx, |workspace, cx| {
                    workspace.allow_usage_from_page(request, window, cx)
                });
            }
        },
        close: |window, cx| {
            if let Some(workspace) = workspace(cx) {
                workspace.update(cx, |workspace, cx| workspace.close_usage(window, cx));
            }
        },
        fake: false,
    });
}
