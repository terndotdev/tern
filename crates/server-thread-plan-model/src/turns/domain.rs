//! The domain event a thread's commands and runs decide, before `tern-server-threads`' `write`
//! stores it.

use serde_json::{Map, Value};

/// One domain event (`OrchestrationV2DomainEvent`) and what its row records beside the payload.
#[derive(Debug, Clone, Default)]
pub struct Domain {
    pub kind: &'static str,
    pub thread_id: String,
    pub run_id: Option<String>,
    pub node_id: Option<String>,
    pub driver: Option<String>,
    pub provider_instance_id: Option<String>,
    pub occurred_at: String,
    pub payload: Map<String, Value>,
}
