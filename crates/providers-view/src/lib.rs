//! The providers views: the composer's model picker, a thread's mode controls,
//! the notice when its provider cannot run and the question before it changes
//! accounts, the AI services settings with a card per
//! service, the Claude accounts and the switch between them, the thread
//! panel's usage items and usage limits section, the settings page's New
//! threads, Usage limits, Skills and Hooks sections, and account emails masked
//! until the cursor is over them.

pub mod account_switch;
mod agent_row;
pub mod content;
pub mod custom_hooks;
pub mod custom_skills;
pub mod effort;
pub mod email;
pub mod host;
pub mod limit_settings;
pub mod limits;
pub mod minutes_setting;
pub mod model_picker;
pub mod modes;
pub mod new_thread_defaults;
pub mod prefs;
pub mod provider_notice;
pub mod provider_settings;
pub mod switch;
pub mod text;
pub mod usage;
pub mod usage_comparison;
