//! What the window needs GPUI for, apart from what it knows
//! (docs/state.md, "Views and the window").

use tern_git::cli::Located;

mod chrome;
mod conversations;
mod devices;
mod modals;
mod pages;
mod panels;
mod pickers;
mod pictures;
mod terminals;

pub(super) use chrome::{Chrome, Sidebar};
pub(super) use conversations::Conversations;
pub(super) use devices::{Devices, ShownDevice};
pub(super) use modals::{Files, Modals};
pub(super) use pages::{Before, PageView, Pages};
pub(super) use panels::{PanelViews, Panels};
pub(super) use pickers::Pickers;
pub(super) use pictures::Pictures;
pub(super) use terminals::Terminals;

pub(super) struct Stage {
    pub(super) chrome: Chrome,
    pub(super) conversations: Conversations,
    pub(super) pages: Pages,
    pub(super) pickers: Pickers,
    pub(super) panels: Panels,
    pub(super) devices: Devices,
    pub(super) terminals: Terminals,
    /// The `git` CLI of this computer. It is looked for on the disk as it is first
    /// needed, which the state does not do.
    pub(super) git_cli: Located,
    pub(super) modals: Modals,
}
