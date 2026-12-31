//! The servers views: the connect form and what it says about the server on
//! this Mac, `tern-server`, which tern runs as that server, the folder browser
//! that adds a project from a server's folders, the Node setting under Local
//! server (`node_setting`), the dialogs that change a project's folder
//! (`folder_change`), the start screen while tern has no Node
//! (`node_lock`), and the window's presence the backends report to
//! their servers.

pub mod connect;
pub mod folder_browser;
pub mod folder_change;
pub mod front;
pub mod host;
pub mod local;
pub mod node_lock;
pub mod node_setting;
pub mod prefs;
pub mod presence;
pub mod text;
