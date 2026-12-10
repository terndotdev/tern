//! The local servers a preview can open: the web servers listening on the
//! server's machine, as its port discovery finds them, and stopping one.
//!
//! Ported from `upstream/packages/contracts/src/preview.ts`. Only the fields
//! tern reads or sends are here; the server side is `tern-server-terminals`.

use serde::{Deserialize, Serialize};

use crate::ids::ThreadId;

/// The local servers listening now, as a stream of
/// [`DiscoveredLocalServerList`]s that starts with the current list. Takes
/// a [`DiscoverInput`]. The server scans while a stream is open.
pub const SUBSCRIBE_DISCOVERED_LOCAL_SERVERS: &str = "subscribeDiscoveredLocalServers";
/// Stops a discovered server's process group. Takes a [`StopLocalServerInput`]
/// and fails with a [`StopLocalServerError`].
pub const PREVIEW_STOP_LOCAL_SERVER: &str = "preview.stopLocalServer";

/// The longest URL the server takes, as upstream's `PREVIEW_URL_MAX_LENGTH`.
pub const PREVIEW_URL_MAX_LENGTH: usize = 2_048;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoverInput {
    /// URLs the project names for its dev servers, probed as well as scanned.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub configured_urls: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveredLocalServerList {
    pub servers: Vec<DiscoveredLocalServer>,
    pub scanned_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveredLocalServer {
    pub host: String,
    pub port: u16,
    /// Where it answers, such as `http://localhost:5173/`.
    pub url: String,
    pub process_name: Option<String>,
    pub pid: Option<u32>,
    /// The thread terminal that started it, if one did.
    pub terminal: Option<TerminalOwner>,
    /// The thread whose agent started it. Older servers leave it out.
    #[serde(default)]
    pub agent: Option<AgentOwner>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalOwner {
    pub thread_id: ThreadId,
    pub terminal_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentOwner {
    pub thread_id: ThreadId,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct StopLocalServerInput {
    pub pid: u32,
    pub port: u16,
}

/// Why a server could not be stopped: the `reason` of upstream's
/// `PreviewStopLocalServerError`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum StopLocalServerError {
    /// It stopped already.
    NotFound,
    /// Its process group holds the server, an agent or a terminal's shell.
    SharedGroup,
    /// The server's platform cannot stop one.
    Unsupported,
    /// Signalling its processes failed.
    SignalFailed,
}

impl StopLocalServerError {
    /// The reason in a failed call's error, if it is this error.
    pub fn from_error(error: &serde_json::Value) -> Option<Self> {
        if error.get("_tag")?.as_str()? != "PreviewStopLocalServerError" {
            return None;
        }
        serde_json::from_value(error.get("reason")?.clone()).ok()
    }
}
