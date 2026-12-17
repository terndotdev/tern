//! tern-server's integration tests, in one binary so a change links the server once. A new file
//! here is a module below.

#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod allocator_setting;
mod bridge;
mod claude_pipe;
mod codex_app_server;
mod common;
mod common_socket;
mod delegation_recovery;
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
