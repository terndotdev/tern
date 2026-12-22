//! tern-server's integration tests, in one binary so a change links the server once. A new file
//! here is a module below.

mod allocator_setting;
mod antigravity_switch;
mod bridge;
mod claude_pipe;
// A fake Codex behind a shell script; Codex on Windows comes with #1219.
#[cfg(unix)]
mod codex_app_server;
mod codex_shadow_switch;
mod common;
mod common_socket;
mod delegation_recovery;
// Signals, process groups and a shell stand in for the app.
#[cfg(unix)]
mod exit;
mod local_google;
mod managed_codex_token;
mod own;
mod own_access;
mod own_agent_tools;
mod own_claude_accounts;
mod own_delegation;
mod own_device_hub;
mod own_documents;
mod own_git_actions;
mod own_legacy_import;
mod own_mac_app;
mod own_pages;
#[cfg(target_os = "linux")]
mod own_thread_resources;
// The projects' fixture links a folder, which Windows makes only with Developer Mode.
#[cfg(unix)]
mod own_projects;
mod own_scopes;
mod own_scratch;
mod own_shell_reads;
mod own_source_control;
mod own_stop;
mod own_thread_reads;
mod own_threads;
mod own_turn_failure;
mod own_vcs;
mod project_thread_defaults;
mod sessions;
mod terminals;
mod usage_model_prices;
mod usage_refresh;
mod workspace;
