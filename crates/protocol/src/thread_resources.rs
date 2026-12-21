//! Live process usage for one thread, a tern-only subscription.

use serde::{Deserialize, Serialize};

use crate::ids::ThreadId;

/// Takes a [`SubscribeInput`] and streams [`Sample`] for the selected thread.
pub const SUBSCRIBE: &str = "tern.threadResources.subscribe";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscribeInput {
    pub thread_id: ThreadId,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Usage {
    pub resident_bytes: u64,
    /// Percentage of one core. Absent until the process has a CPU baseline.
    pub cpu_percent: Option<f32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SharedUsage {
    pub usage: Usage,
    pub thread_count: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Sample {
    pub dedicated: Option<Usage>,
    pub shared: Vec<SharedUsage>,
}
