//! What the tools in the panel on screen go by that draw something of the thread or of its
//! server: the text search, the pull request, the list of devices and the mirrored Mac app.

use tern_core::Unique;
use tern_core::panel::PanelTab;
use tern_protocol::ids::{ProjectId, ThreadId};
use tern_protocol::pull_request::ThreadPullRequestLink;

use super::{Server, ServerId, Slot, State};

/// What those tools are given, whether their tabs are open or not. One that opens is given it
/// as it is made, and each again as its part is another or as another panel comes on screen.
#[derive(Debug, Clone, PartialEq)]
pub struct ShownTools {
    /// The panel, which has tools of its own.
    pub panel: Slot,
    /// The server that they ask.
    pub server: Option<ServerId>,
    pub thread: Option<ThreadId>,
    /// The folder that is searched.
    pub folder: Option<String>,
    /// The pull request that the thread is about, with its project.
    pub pull_request: Option<(ProjectId, ThreadPullRequestLink)>,
    /// As of when the devices of the server are, once it said which it has.
    pub devices: Option<Unique>,
    /// The folder of the thread, if it has one, while the tab of the mirrored Mac app is in
    /// front. An Xcode project is looked for there, which reads the disk.
    pub mac_app: Option<Option<String>>,
}

impl State {
    pub(super) fn shown_tools(&self) -> ShownTools {
        let server = self.servers.active();
        let thread = self.selected_thread();
        let pull_request = thread.and_then(|thread| {
            let link = tern_git::pull_request::current(&thread.pull_requests)?;
            Some((thread.project_id.clone(), link.clone()))
        });
        let panel = self.panel();
        let has_mac_app = panel.tabs().is_active(&PanelTab::MacApp);
        ShownTools {
            panel: panel.slot(),
            server: server.map(Server::id),
            thread: self.selected().cloned(),
            folder: self.composer_folder().map(str::to_owned),
            pull_request,
            devices: server.and_then(Server::devices_as_of),
            mac_app: has_mac_app.then(|| self.selected_folder().map(str::to_owned)),
        }
    }
}
