//! The MCP servers settings section, which `tern-conversation-view` draws,
//! over the active server's settings, the sign-ins agents asked for and the
//! hidden notices as the workspace and the prefs keep them.

use std::collections::BTreeMap;
use std::rc::Rc;

use gpui_kit::{App, AppContext as _, Context, Entity, Subscription, Window};
use tern_conversation::mcp::{Asked, MutedNotices, NoticeState};
use tern_conversation_view::mcp_servers::{Answer, Host, McpServersView};
use tern_protocol::mcp::McpServerConfig;
use tern_protocol::server::SettingsPatch;
use tern_protocol::thread::McpStartupFailure;

use super::given::{Given, Way};
use crate::prefs::{self, Prefs};
use crate::workspace::McpSignIns;

pub(super) use tern_conversation_view::mcp_servers::text;

/// The section on the active server.
pub(super) fn view(given: &Entity<Given>, cx: &mut App) -> Entity<McpServersView> {
    let way = Rc::new(Way(given.clone()));
    cx.new(|cx| McpServersView::new(way, cx))
}

impl Host for Way {
    fn servers(&self, cx: &App) -> Option<BTreeMap<String, McpServerConfig>> {
        Some(self.given(cx).settings()?.mcp_servers.clone())
    }

    fn connected(&self, cx: &App) -> bool {
        self.given(cx).on_screen().is_some()
    }

    fn server(&self, cx: &App) -> Option<String> {
        self.on_screen(cx)
    }

    fn send(
        &self,
        server: &str,
        patch: BTreeMap<String, Option<McpServerConfig>>,
        cx: &App,
    ) -> Option<Answer> {
        let patch = SettingsPatch {
            mcp_servers: Some(patch),
            ..SettingsPatch::default()
        };
        self.send_settings(server, patch, cx)
    }

    fn sign_in_request(&self, server: &str, cx: &App) -> Option<(Asked, NoticeState)> {
        self.given(cx).sign_in(server).cloned()
    }

    fn sign_in(&self, request: Asked, _: &mut Window, cx: &mut App) {
        let sign_in = self.given(cx).asks().sign_in.clone();
        sign_in.send(request, cx);
    }

    fn muted_notices(&self, cx: &App) -> MutedNotices {
        prefs::get(cx).muted_mcp_notices
    }

    fn show_notices(&self, server: &str, failure: McpStartupFailure, cx: &mut App) {
        prefs::set_mcp_notice_muted(server, failure, false, cx);
    }

    fn observe(&self, cx: &mut Context<McpServersView>) -> Vec<Subscription> {
        vec![
            self.draws(cx),
            cx.observe_global::<McpSignIns>(|_, cx| cx.notify()),
            cx.observe_global::<Prefs>(|_, cx| cx.notify()),
        ]
    }
}
