//! Why there is no Node to run tern's server with, apart from looking for one
//! (`node`).

use std::path::PathBuf;

use tern_core::CheckError;

/// Why there is no Node to run tern's server with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoNode {
    /// The user chose none, and there is none where tern looks.
    NotFound,
    /// The one at this path does not do.
    Unfit(PathBuf, NodeError),
}

/// Why a Node cannot run the bridge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NodeError {
    Check(CheckError),
    /// It runs, but its version is too old for the bridge.
    TooOld(String),
}
