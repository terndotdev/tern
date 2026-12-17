//! The application events the shell stream follows, as `OrchestrationEventStore`
//! (`persistence/OrchestrationEventStore.ts`) reads them, keeping only what the stream looks at.
//! `tern-server-projection` reads them from `orchestration_events`.

/// What the shell stream reads of one application event (`toShellApplicationEvent`, plus the
/// fields `shouldPublishShellApplicationEvent` checks).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    pub sequence: i64,
    pub aggregate: Aggregate,
    pub event_type: String,
    /// `payload.lineage.relationshipToParent` of a `thread.created`.
    pub relationship: Option<String>,
    /// `payload.type` of a `turn-item.updated`.
    pub item_type: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Aggregate {
    Project(String),
    Thread(String),
}
