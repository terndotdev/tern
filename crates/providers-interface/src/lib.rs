//! What other features use of the providers: a model a user can pick, which
//! the scheduled tasks offer, the runtime and interaction modes it runs in,
//! which the composer and the scheduled tasks offer, and whether a provider
//! can run, which the composer checks before it starts a thread.

#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod model_choice;
pub mod modes;
pub mod provider_status;

pub use model_choice::ModelChoice;
