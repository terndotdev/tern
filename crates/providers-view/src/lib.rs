//! The providers views: the AI services settings with a card per service,
//! the Claude accounts and the switch between them, the thread panel's usage
//! items, and account emails masked until the cursor is over them.

#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

pub mod email;
pub mod host;
pub mod prefs;
pub mod provider_settings;
pub mod switch;
pub mod text;
pub mod usage;
pub mod usage_comparison;
