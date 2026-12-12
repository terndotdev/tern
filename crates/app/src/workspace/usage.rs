//! The Usage page, which shows over the whole window from the sidebar's
//! footer, the Go menu, the command palette and its shortcut, with the
//! agents' usage limits under its "한도" tab.

use std::collections::BTreeSet;

use tern_protocol::usage::{
    PROVIDER_ANTIGRAVITY, PROVIDER_CLAUDE, PROVIDER_CODEX, UsageAccessRequest,
};
use tern_providers::provider_settings::Service;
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

/// The limits tab: the comparison of every saved Claude account and agent
/// instance that Settings showed, without the agents the page hides.
fn render_limits(hidden: &BTreeSet<String>, cx: &App) -> AnyElement {
    let shown = |service: Service| {
        let provider = match service {
            Service::Claude => PROVIDER_CLAUDE,
            Service::Codex => PROVIDER_CODEX,
            Service::Google => PROVIDER_ANTIGRAVITY,
        };
        !hidden.contains(provider)
    };
    let mut sources = workspace(cx).map_or_else(Vec::new, |workspace| {
        workspace.read(cx).usage_comparison(cx)
    });
    sources.retain(|source| shown(source.service));
    tern_providers_view::usage_comparison::render(&sources, cx)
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
        server_label: |cx| {
            let workspace = workspace(cx)?;
            let workspace = workspace.read(cx);
            let active = workspace.servers.active_key()?;
            workspace
                .server_names()
                .into_iter()
                .find_map(|(key, name)| (&key == active).then_some(name))
        },
        mark: tern_providers_view::usage::provider_icon,
        limits: render_limits,
        refresh_limits: |cx| {
            if let Some(workspace) = workspace(cx) {
                workspace.update(cx, |workspace, cx| workspace.refresh_limits(cx));
            }
        },
        limits_refreshing: |cx| {
            workspace(cx)
                .and_then(|workspace| {
                    let workspace = workspace.read(cx);
                    let server = workspace.servers.active()?;
                    Some(server.limits_refresh.is_shown())
                })
                .unwrap_or(false)
        },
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
