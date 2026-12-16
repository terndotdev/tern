//! The Docker tab: the containers of the Docker engine on this Mac, grouped
//! by compose project with the thread's own first, a container's log as it
//! streams, and the settings the tab reads.

#![warn(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

pub mod docker_panel;
pub mod prefs;
pub mod text;
