//! Claude's driver (`claudeAgent`, `provider/Drivers/ClaudeDriver.ts`), first what it reads:
//! `claude --version`, the capabilities probe through the Claude agent SDK's pipe, the models
//! the manifest, the CLI and the instance offer, the usage limits, and the snapshot made of
//! them.

pub mod models;
pub mod probe;
pub mod status;
pub mod usage;
pub mod version;

pub use tern_server_claude::adapter::instance::DRIVER;

fn now() -> String {
    tern_server_wire::time::format_iso(jiff::Timestamp::now())
}

#[cfg(test)]
mod tests;
