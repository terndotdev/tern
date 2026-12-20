use serde::Deserialize;

use crate::ids::{NodeId, RunId, ThreadId};

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Subagent {
    pub id: NodeId,
    pub thread_id: ThreadId,
    pub child_thread_id: Option<ThreadId>,
    pub run_id: Option<RunId>,
    pub origin: SubagentOrigin,
    /// Who started it: `user` for one the user started from the panel,
    /// else its agent. A record from a server that does not say is an
    /// agent's.
    #[serde(default)]
    pub created_by: Option<String>,
    pub driver: String,
    /// The provider instance that runs it, which names its logo before
    /// `driver` does.
    #[serde(default)]
    pub provider_instance_id: Option<String>,
    pub native_task_ref: Option<NativeTaskRef>,
    pub title: Option<String>,
    pub model: Option<String>,
    pub status: SubagentStatus,
    pub started_at: Option<String>,
    pub completed_at: Option<String>,
    pub updated_at: String,
    pub progress: Option<String>,
    pub result: Option<String>,
    #[serde(default)]
    pub result_omitted: bool,
}

impl Subagent {
    /// Whether the user started it, rather than an agent.
    pub fn started_by_user(&self) -> bool {
        self.created_by.as_deref() == Some("user")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeTaskRef {
    pub native_id: Option<String>,
    pub strength: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubagentOrigin {
    AppOwned,
    ProviderNative,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubagentStatus {
    Idle,
    Pending,
    Running,
    Waiting,
    Completed,
    #[serde(alias = "error")]
    Failed,
    Cancelled,
    #[serde(alias = "rolled_back")]
    Interrupted,
    #[serde(other)]
    Unknown,
}

impl SubagentStatus {
    pub fn is_active(self) -> bool {
        matches!(self, Self::Pending | Self::Running | Self::Waiting)
    }
}
