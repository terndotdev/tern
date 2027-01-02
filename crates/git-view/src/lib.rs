//! The Git views: the line under the composer where a new thread picks
//! its workspace and branch, the Changes tab, with what a thread's runs
//! changed or a stash holds, the thread's pull request and its mark beside
//! the thread's title, the Source Control tab with the stashes, the dialogs
//! of the Git actions and the stashes, checking a pull request out for a new
//! thread, the Source Control settings section, the card that stars tern on
//! GitHub (`github_star`), the Git CLI setting with the setting it reads
//! (`prefs`), and the thread panel's work space and Git sections.

pub mod branch_toolbar;
pub mod changes_panel;
pub mod checkout;
pub mod cli_setting;
pub mod fetch_setting;
pub mod git_actions;
pub mod github_star;
pub mod prefs;
pub mod pull_request_mark;
pub mod pull_request_panel;
pub mod source_control;
pub mod stash;
pub mod stash_list;
pub mod text;
pub mod thread_panel;
pub mod watch_setting;

gpui_kit::actions!(
    tern,
    [
        /// Copies the number of the thread's pull request.
        CopyPullRequestNumber,
    ]
);
