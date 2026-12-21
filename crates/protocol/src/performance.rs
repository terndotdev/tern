//! Live process usage and pressure for the connected tern server.

use serde::{Deserialize, Serialize};

use crate::{ids::ThreadId, thread_resources::Usage};

/// Takes a [`Mode`] and streams [`Sample`] for usage or [`Pressure`] for pressure changes.
pub const SUBSCRIBE: &str = "tern.performance.subscribe";

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Mode {
    Usage,
    Pressure,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Level {
    #[default]
    None,
    Elevated,
    Severe,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Pressure {
    pub memory: Level,
    pub cpu: Level,
    pub heaviest: Vec<HeavyAgent>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HeavyAgent {
    pub thread_id: ThreadId,
    pub provider: String,
    pub usage: Usage,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderUsage {
    pub provider: String,
    pub usage: Usage,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Sample {
    pub server: Option<Usage>,
    pub agents: Vec<ProviderUsage>,
    pub terminals: Usage,
    pub memory_used: u64,
    pub memory_total: u64,
    pub cpu_percent: Option<f32>,
    pub pressure_supported: bool,
}
