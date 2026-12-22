//! What other features use of the providers: a model a user can pick, which
//! the scheduled tasks offer, the runtime and interaction modes it runs in,
//! which the composer and the scheduled tasks offer, whether a provider can
//! run, which the composer checks before it starts a thread, and which one runs
//! a thread, which the sidebar and the thread panel name and mark.

pub mod instances;
mod model_choice;
pub mod modes;
pub mod provider_status;

pub use model_choice::ModelChoice;
