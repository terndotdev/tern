//! The providers feature's logic, GPUI-free: the models a user can start a
//! thread with, the options last chosen for each, the model picker's lists,
//! the AI services settings, the usage limits, the Claude Code CLI's sign-in
//! and the Claude accounts tern keeps, adding an account to an agent, and
//! which Claude account tern switches to and when.

#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

pub mod account_setup;
pub mod accounts;
pub mod claude_accounts;
pub mod claude_add;
pub mod claude_folders;
pub mod claude_sign_in;
pub mod claude_switch;
pub mod claude_usage;
pub mod claude_warning;
pub mod google_accounts;
pub mod model_options;
pub mod model_picker;
pub mod models;
pub mod provider_settings;
#[cfg(feature = "testing")]
pub mod testing;
pub mod usage_comparison;
pub mod usage_limits;
