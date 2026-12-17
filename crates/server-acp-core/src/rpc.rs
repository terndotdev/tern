//! The wire under an ACP session: the agent's process ([`process`]), the JSON-RPC connection on
//! its stdio ([`connection`]) and the errors both raise ([`error`]).

pub mod connection;
pub mod error;
pub mod process;

pub use connection::{Connection, Handler, LineFilter, request_identity};
pub use error::AcpError;
pub use process::{AgentProcess, Spawn};

#[cfg(test)]
mod tests;
