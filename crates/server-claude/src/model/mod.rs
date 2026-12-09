//! Claude's models: the catalog the adapter reads ([`catalog`]) and a selection compiled into
//! what Claude Code runs ([`selection`]).

pub mod catalog;
pub mod selection;

pub use catalog::ModelCatalog;
pub use selection::{CompiledSelection, SelectionSettings, compile};
