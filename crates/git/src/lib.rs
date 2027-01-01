//! Git, GPUI-free: where a new thread works and on which branch (`draft` keeps
//! what is chosen for the one on screen), what a thread's runs changed, Git
//! patches, committing, pushing and opening a pull request, a thread's pull
//! request, the stashes of its folder, the Git status reads of the thread on
//! screen and the checkouts shown (`status_reads`), whether the user starred
//! tern on GitHub (`github_star`), and the local `git` CLI that runs the stash
//! commands.

pub mod branches;
pub mod changes;
#[cfg(not(target_family = "wasm"))]
pub mod cli;
pub mod diff;
pub mod draft;
pub mod git_actions;
pub mod github_star;
pub mod pull_request;
pub mod stash;
pub mod status_reads;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
