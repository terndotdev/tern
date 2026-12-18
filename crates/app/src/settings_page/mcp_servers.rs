//! The MCP servers settings section, which `tern-conversation-view` draws,
//! over the active server's settings, the sign-ins agents asked for and the
//! hidden notices as the workspace and the prefs keep them.

use std::collections::BTreeMap;
use std::rc::Rc;

use gpui_kit::{App, AppContext as _, Context, Entity, Subscription, Window};
use tern_conversation::mcp::{Asked, MutedNotices, NoticeState};
use tern_conversation_view::mcp_servers::{Answer, Host, McpServersView};
use tern_protocol::mcp::McpServerConfig;
use tern_protocol::server::{SettingsPatch, UPDATE_SETTINGS, UpdateSettingsInput};
use tern_protocol::thread::McpStartupFailure;

use crate::prefs::{self, Prefs};
use crate::workspace::{self, McpSignIns, ServerSettingsShown, source_control_backend};

pub(super) use tern_conversation_view::mcp_servers::text;

/// The section on the active server.
pub(super) fn view(cx: &mut App) -> Entity<McpServersView> {
    cx.new(|cx| McpServersView::new(Rc::new(WorkspaceHost), cx))
}

/// The section's way to the workspace's active server and the prefs.
struct WorkspaceHost;

impl Host for WorkspaceHost {
    fn servers(&self, cx: &App) -> Option<BTreeMap<String, McpServerConfig>> {
        cx.try_global::<ServerSettingsShown>()?
            .0
            .as_ref()
            .map(|settings| settings.mcp_servers.clone())
    }

    fn connected(&self, cx: &App) -> bool {
        source_control_backend(cx).is_some()
    }

    fn send(&self, patch: BTreeMap<String, Option<McpServerConfig>>, cx: &App) -> Option<Answer> {
        let (_, backend) = source_control_backend(cx)?;
        let input = UpdateSettingsInput::patch(SettingsPatch {
            mcp_servers: Some(patch),
            ..SettingsPatch::default()
        });
        Some(backend.call(UPDATE_SETTINGS, input))
    }

    fn sign_in_request(&self, server: &str, cx: &App) -> Option<(Asked, NoticeState)> {
        workspace::mcp_sign_in_request(server, cx)
    }

    fn sign_in(&self, request: Asked, window: &mut Window, cx: &mut App) {
        workspace::sign_in_from_settings(request, window, cx);
    }

    fn muted_notices(&self, cx: &App) -> MutedNotices {
        prefs::get(cx).muted_mcp_notices
    }

    fn show_notices(&self, server: &str, failure: McpStartupFailure, cx: &mut App) {
        prefs::set_mcp_notice_muted(server, failure, false, cx);
    }

    fn observe(&self, cx: &mut Context<McpServersView>) -> Vec<Subscription> {
        vec![
            cx.observe_global::<ServerSettingsShown>(|_, cx| cx.notify()),
            cx.observe_global::<McpSignIns>(|_, cx| cx.notify()),
            cx.observe_global::<Prefs>(|_, cx| cx.notify()),
        ]
    }
}
