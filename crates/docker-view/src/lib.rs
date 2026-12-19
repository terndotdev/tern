//! The Docker tab: the containers of the Docker engine on this Mac, grouped
//! by compose project with the thread's own first, a container's log as it
//! streams, the settings the tab reads, and the Docker CLI setting
//! (`cli_setting`).

pub mod cli_setting;
pub mod docker_panel;
pub mod prefs;
pub mod text;
