//! The commands and skills the `/` and `$` menu offers.

use tern_protocol::server::{ProviderSkill, ProviderSlashCommand};

/// The commands and skills of the provider the composer sends to.
#[derive(Default)]
pub struct CommandCatalog {
    pub commands: Vec<ProviderSlashCommand>,
    pub skills: Vec<ProviderSkill>,
}
