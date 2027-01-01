//! The providers feature's logic, GPUI-free: the models a user can start a
//! thread with, the options last chosen for each, the model picker's lists,
//! the AI services settings, the usage limits and the access to read them,
//! the Claude Code CLI's install and sign-in, the Claude accounts tern keeps,
//! adding an account to an agent, which Claude account tern switches to and
//! when, which picks change a thread's Google account or Codex home, the
//! skills and hooks the user writes in tern, the global skills each agent keeps
//! of its own, and how a command is typed in a server's terminal.

pub mod account_setup;
pub mod account_switch;
pub mod accounts;
pub mod claude_accounts;
pub mod claude_add;
pub mod claude_auto_switch;
pub mod claude_folders;
pub mod claude_homes;
pub mod claude_install;
#[cfg(not(target_family = "wasm"))]
pub mod claude_profiles;
pub mod claude_sdk;
pub mod claude_shown;
pub mod claude_sign_in;
pub mod claude_switch;
#[cfg(not(target_family = "wasm"))]
pub mod claude_switch_log;
pub mod claude_usage;
pub mod controls;
pub mod custom_hooks;
pub mod custom_skills;
#[cfg(debug_assertions)]
pub mod debug_limits;
pub mod global_skills;
pub mod google_accounts;
pub mod model_options;
pub mod model_picker;
pub mod models;
pub mod provider_settings;
pub mod setup;
pub mod shell;
#[cfg(feature = "testing")]
pub mod testing;
pub mod usage_access;
pub mod usage_comparison;
pub mod usage_limits;
