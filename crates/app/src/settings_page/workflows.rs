//! The settings page's way to the workflows' settings, which
//! `tern-scheduled-view` draws: the active server's, and changing them there.

use std::rc::Rc;

use gpui_kit::*;
use tern_connections::servers::ServerKey;
use tern_scheduled_view::workflows::setting::{self, WorkflowItem};

use super::given::{self, Given};

/// `item`'s row over the settings of the server on screen.
pub(super) fn row(item: WorkflowItem, given: &Given, cx: &App) -> AnyElement {
    let server = given.server();
    let settings = setting::Settings {
        server: server.map_or("", ServerKey::origin),
        shown: given.settings(),
        save: given.asks().update.clone(),
        ask: Rc::new({
            let (server, change) = (server.cloned(), given.asks().change.clone());
            move |patch, cx| given::change(&change, server.as_ref(), patch, cx)
        }),
    };
    setting::row(item, settings, cx)
}
