//! What is wrong with a tool on this computer, apart from trying it (`cli`).

/// Why a chosen CLI cannot run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckError {
    Missing,
    NotExecutable,
    /// What running it said.
    Failed(String),
}
