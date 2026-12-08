//! Only the wire methods used by the client and its first replay.

use serde::{Deserialize, Serialize};

pub trait Request {
    const METHOD: &'static str;
    type Params: Serialize + Send;
    type Result: for<'de> Deserialize<'de>;

    fn params(self) -> Self::Params;
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Initialize {
    pub client_info: ClientInfo,
    pub capabilities: Capabilities,
}

#[derive(Serialize)]
pub struct ClientInfo {
    pub name: String,
    pub title: String,
    pub version: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Capabilities {
    pub experimental_api: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub opt_out_notification_methods: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Initialized {
    pub user_agent: String,
    pub codex_home: String,
}

impl Request for Initialize {
    const METHOD: &'static str = "initialize";
    type Params = Self;
    type Result = Initialized;

    fn params(self) -> Self::Params {
        self
    }
}

#[derive(Serialize)]
pub struct ThreadStart {
    pub cwd: String,
}

#[derive(Debug, Deserialize)]
pub struct ThreadStarted {
    pub thread: Thread,
}

#[derive(Debug, Deserialize)]
pub struct Thread {
    pub id: String,
}

impl Request for ThreadStart {
    const METHOD: &'static str = "thread/start";
    type Params = Self;
    type Result = ThreadStarted;

    fn params(self) -> Self::Params {
        self
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadResume {
    pub thread_id: String,
    pub cwd: String,
    pub exclude_turns: bool,
}

impl Request for ThreadResume {
    const METHOD: &'static str = "thread/resume";
    type Params = Self;
    type Result = ThreadStarted;

    fn params(self) -> Self::Params {
        self
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ThreadId<'a> {
    pub thread_id: &'a str,
}

pub(crate) struct Unsubscribe<'a>(pub &'a str);

#[derive(Deserialize)]
pub(crate) struct Unsubscribed {
    pub status: UnsubscribeStatus,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum UnsubscribeStatus {
    NotLoaded,
    NotSubscribed,
    Unsubscribed,
}

impl<'a> Request for Unsubscribe<'a> {
    const METHOD: &'static str = "thread/unsubscribe";
    type Params = ThreadId<'a>;
    type Result = Unsubscribed;

    fn params(self) -> Self::Params {
        ThreadId { thread_id: self.0 }
    }
}
