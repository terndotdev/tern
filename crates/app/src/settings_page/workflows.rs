//! The settings page's way to the workflows' settings, which
//! `tern-scheduled-view` draws: the active server's, and changing them there.

use std::rc::Rc;

use gpui_kit::*;
use tern_connections::servers::ServerKey;
use tern_protocol::server::ServerSettings;
use tern_scheduled_view::workflows::setting::{self, WorkflowItem};

use crate::workspace::{self, server_settings};

/// `item`'s row over the active server's `settings`.
pub(super) fn row(item: WorkflowItem, settings: Option<&ServerSettings>, cx: &App) -> AnyElement {
    let server = server_settings::active(cx);
    let settings = setting::Settings {
        server: server.as_ref().map_or("", ServerKey::origin),
        shown: settings,
        save: workspace::update_server_settings,
        ask: Rc::new({
            let server = server.clone();
            move |patch, cx| server_settings::ask(server.as_ref(), patch, cx)
        }),
    };
    setting::row(item, settings, cx)
}
