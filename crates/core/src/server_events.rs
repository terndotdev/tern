//! How the connection to a server stands, and what a server sends of its
//! workflows and of the threads its agents started, apart from the connection
//! they came over. `tern-backend`'s `Backend` follows them, and a browser, which
//! has a connection of its own, says them by the same words.

use tern_protocol::coordination::CoordinationItem;
use tern_protocol::ids::WorkflowRunId;
use tern_protocol::workflow::{
    WorkflowDefinitionsSnapshot, WorkflowRunDetail, WorkflowRunsSnapshot, WorkflowTriggersSnapshot,
};

use crate::RpcError;

#[derive(Debug, Clone, PartialEq)]
pub enum ConnectionStatus {
    Connecting,
    Connected,
    /// The connection is down, with the reason. The backend keeps retrying.
    Disconnected(String),
    /// The server refused the session token. Retrying would not help, so the
    /// backend stops.
    Unauthorized,
    /// The server is on another computer and its address is not encrypted, so
    /// tern does not dial it. Only another address would help.
    Unencrypted,
}

/// What a server that says it has them (`ServerConfig::supports_coordination`)
/// sends of the threads agents started. Another is not asked.
#[derive(Debug)]
pub enum CoordinationEvent {
    /// All of them first on each connection, then what changed.
    Item(CoordinationItem),
    /// The connection is up, but the server refused or ended the stream, or sent
    /// a change tern cannot read, so what came before is out of date.
    /// `Backend::follow_coordination` asks again.
    Failed(RpcError),
}

/// What a server that has workflows sends of them. One without any
/// (`ServerConfig::supports_workflows`) is not asked, so it sends nothing.
#[derive(Debug)]
pub enum WorkflowEvent {
    /// The runs and what they ask, whole: first on each connection, and again
    /// each time they change.
    Runs(Box<WorkflowRunsSnapshot>),
    /// The connection is up, but the server refused or ended the stream of
    /// the runs, or sent some tern cannot read, so the last ones are out of
    /// date. `Backend::follow_workflows` asks again.
    RunsFailed(RpcError),
    /// The open run, whole, as [`Self::Runs`]. A run left since can still be
    /// on its way, so check which it is.
    Run(Box<WorkflowRunDetail>),
    /// As [`Self::RunsFailed`], for the open run.
    /// `Backend::open_workflow_run` asks again.
    RunFailed(WorkflowRunId, RpcError),
    /// The definitions, whole, as [`Self::Runs`]. One without any
    /// (`ServerConfig::supports_workflow_definitions`) is not asked.
    Definitions(Box<WorkflowDefinitionsSnapshot>),
    /// As [`Self::RunsFailed`], for the definitions.
    /// `Backend::follow_workflow_definitions` asks again.
    DefinitionsFailed(RpcError),
    /// The schedules that start workflows, whole, as [`Self::Runs`]. They came
    /// before the definitions, so a server that has those has these.
    Triggers(Box<WorkflowTriggersSnapshot>),
    /// As [`Self::RunsFailed`], for the schedules.
    /// `Backend::follow_workflow_triggers` asks again.
    TriggersFailed(RpcError),
}
