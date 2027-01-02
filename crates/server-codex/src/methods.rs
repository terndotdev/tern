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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config: Option<serde_json::Map<String, serde_json::Value>>,
}

#[derive(Debug, Deserialize)]
pub struct ThreadStarted {
    pub thread: Thread,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Thread {
    pub id: String,
    pub created_at: Option<i64>,
    pub updated_at: Option<i64>,
}

impl Request for ThreadStart {
    const METHOD: &'static str = "thread/start";
    type Params = Self;
    type Result = ThreadStarted;

    fn params(self) -> Self::Params {
        self
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadResume {
    pub thread_id: String,
    pub cwd: String,
    pub exclude_turns: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config: Option<serde_json::Map<String, serde_json::Value>>,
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
pub(crate) struct Unsubscribe {
    pub thread_id: String,
}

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

impl Request for Unsubscribe {
    const METHOD: &'static str = "thread/unsubscribe";
    type Params = Self;
    type Result = Unsubscribed;

    fn params(self) -> Self::Params {
        self
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnStart {
    pub thread_id: String,
    pub input: Vec<UserInput>,
    pub cwd: String,
    pub model: String,
    pub approval_policy: serde_json::Value,
    pub sandbox_policy: serde_json::Value,
    pub approvals_reviewer: String,
    pub summary: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub collaboration_mode: Option<CollaborationMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub additional_context: Option<serde_json::Map<String, serde_json::Value>>,
}

#[derive(Serialize)]
pub struct CollaborationMode {
    pub mode: InteractionMode,
    pub settings: CollaborationSettings,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub enum InteractionMode {
    Default,
    Plan,
}

#[derive(Serialize)]
pub struct CollaborationSettings {
    pub model: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum UserInput {
    Text { text: String },
    Image { url: String },
}

#[derive(Debug, Deserialize)]
pub struct TurnStarted {
    pub turn: NativeTurn,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeTurn {
    pub id: String,
    pub status: String,
    pub started_at: Option<i64>,
    pub completed_at: Option<i64>,
    pub error: Option<serde_json::Value>,
}

impl Request for TurnStart {
    const METHOD: &'static str = "turn/start";
    type Params = Self;
    type Result = TurnStarted;

    fn params(self) -> Self::Params {
        self
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TurnSteer {
    pub thread_id: String,
    pub expected_turn_id: String,
    pub input: Vec<UserInput>,
}

impl Request for TurnSteer {
    const METHOD: &'static str = "turn/steer";
    type Params = Self;
    type Result = serde_json::Value;

    fn params(self) -> Self::Params {
        self
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TurnInterrupt {
    pub thread_id: String,
    pub turn_id: String,
}

impl Request for TurnInterrupt {
    const METHOD: &'static str = "turn/interrupt";
    type Params = Self;
    type Result = serde_json::Value;

    fn params(self) -> Self::Params {
        self
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CompactStart {
    pub thread_id: String,
}

impl Request for CompactStart {
    const METHOD: &'static str = "thread/compact/start";
    type Params = Self;
    type Result = serde_json::Value;

    fn params(self) -> Self::Params {
        self
    }
}
